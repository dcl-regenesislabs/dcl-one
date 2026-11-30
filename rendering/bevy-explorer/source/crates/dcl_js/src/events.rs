use std::{cell::RefCell, collections::HashMap, rc::Rc};

use bevy::log::{debug, error, warn};
use common::rpc::{RpcCall, RpcEventSender};
use serde::Serialize;

use super::{
    runtime::player_language,
    subscription::{self, Admission, Subscription},
    State,
};

const MAX_NETWORK_MESSAGE_QUEUE: usize = 1024;

#[derive(Default)]
struct EventSubscriptions(HashMap<&'static str, Subscription<String>>);

trait EventType {
    fn label() -> &'static str;
}

macro_rules! impl_event {
    ($name: ident, $label: expr) => {
        #[derive(Debug)]
        struct $name;
        impl EventType for $name {
            fn label() -> &'static str {
                $label
            }
        }
    };
}

impl_event!(PlayerConnected, "playerConnected");
impl_event!(PlayerDisconnected, "playerDisconnected");
impl_event!(PlayerEnteredScene, "onEnterScene");
impl_event!(PlayerLeftScene, "onLeaveScene");
impl_event!(SceneReady, "sceneStart");
impl_event!(PlayerExpression, "playerExpression");
impl_event!(ProfileChanged, "profileChanged");
impl_event!(RealmChanged, "onRealmChanged");
impl_event!(PlayerClicked, "playerClicked");
impl_event!(MessageBus, "comms");

// `localeChanged` needs nothing from the engine: the language arrives in the scene's own
// EXPLORER_CONFIGURATION. Present while subscribed, holding the language last reported.
struct LastLocale(Option<String>);

#[derive(Serialize)]
struct LocaleChangedBody {
    locale: String,
}

pub fn op_subscribe(state: &mut impl State, id: &str) -> Result<(), anyhow::Error> {
    subscribe(state, id).map(|_| ())
}

pub async fn op_subscribe_checked(
    state: Rc<RefCell<impl State>>,
    id: String,
) -> anyhow::Result<()> {
    let admission = subscribe(&mut *state.borrow_mut(), &id)?;
    let Some(admission) = admission else {
        return Ok(());
    };
    let result = admission.wait().await;
    let mut state = state.borrow_mut();
    let events = &mut state.borrow_mut::<EventSubscriptions>().0;
    if let Some(event) = events.get_mut(id.as_str()) {
        if event.is_pending(&admission) {
            if result.is_ok() {
                event.admission = None;
            } else {
                events.remove(id.as_str());
            }
        }
    }
    result
}

fn subscribe(state: &mut impl State, id: &str) -> anyhow::Result<Option<Rc<Admission>>> {
    macro_rules! register {
        ($id:expr, $state:expr, $marker:ty, $call:expr) => {{
            if $id == <$marker as EventType>::label() {
                return register_event(
                    $state,
                    <$marker as EventType>::label(),
                    RpcEventSender::channel,
                    $call,
                );
            }
        }};
    }

    register!(id, state, PlayerConnected, |sender| {
        RpcCall::SubscribePlayerConnected { sender }
    });
    register!(id, state, PlayerDisconnected, |sender| {
        RpcCall::SubscribePlayerDisconnected { sender }
    });
    register!(id, state, PlayerEnteredScene, |sender| {
        RpcCall::SubscribePlayerEnteredScene { sender }
    });
    register!(id, state, PlayerLeftScene, |sender| {
        RpcCall::SubscribePlayerLeftScene { sender }
    });
    register!(id, state, SceneReady, |sender| {
        RpcCall::SubscribeSceneReady { sender }
    });
    register!(id, state, PlayerExpression, |sender| {
        RpcCall::SubscribePlayerExpression { sender }
    });
    register!(id, state, ProfileChanged, |sender| {
        RpcCall::SubscribeProfileChanged { sender }
    });
    register!(id, state, RealmChanged, |sender| {
        RpcCall::SubscribeRealmChanged { sender }
    });
    register!(id, state, PlayerClicked, |sender| {
        RpcCall::SubscribePlayerClicked { sender }
    });

    // MessageBus carries untrusted peer traffic, so use a tighter bound than the default event channel.
    if id == <MessageBus as EventType>::label() {
        return register_event(
            state,
            <MessageBus as EventType>::label(),
            || RpcEventSender::channel_with_capacity(MAX_NETWORK_MESSAGE_QUEUE),
            |sender| RpcCall::SubscribeMessageBus { sender },
        );
    }

    if id == "localeChanged" {
        if !state.has::<LastLocale>() {
            // the current language is the baseline, not a change
            let current = player_language(&*state);
            state.put(LastLocale(current));
        }
        return Ok(None);
    }

    warn!("subscribe to unrecognised event {id}");
    Ok(None)
}

fn register_event(
    state: &mut impl State,
    id: &'static str,
    channel: impl FnOnce() -> (RpcEventSender, common::rpc::RpcStreamReceiver<String>),
    call: impl FnOnce(RpcEventSender) -> RpcCall,
) -> anyhow::Result<Option<Rc<Admission>>> {
    if let Some(event) = state
        .try_borrow::<EventSubscriptions>()
        .and_then(|events| events.0.get(id))
    {
        return Ok(event.admission.clone());
    }
    let (sender, receiver) = channel();
    let event = subscription::register(state, sender, receiver, call)?;
    let admission = event.admission.clone();
    if !state.has::<EventSubscriptions>() {
        state.put(EventSubscriptions::default());
    }
    state.borrow_mut::<EventSubscriptions>().0.insert(id, event);
    debug!("subscribed to {id}");
    Ok(admission)
}

pub fn op_unsubscribe(state: &mut impl State, id: &str) {
    debug!("op_unsubscribe {id}");

    macro_rules! unregister {
        ($id: expr, $state: expr, $marker: ty) => {{
            if id == <$marker as EventType>::label() {
                // removing the receiver will cause the sender to error so it can be cleaned up at the sender side
                if let Some(events) = $state.try_borrow_mut::<EventSubscriptions>() {
                    events.0.remove($id);
                }
                return;
            }
        }};
    }

    unregister!(id, state, PlayerConnected);
    unregister!(id, state, PlayerDisconnected);
    unregister!(id, state, PlayerEnteredScene);
    unregister!(id, state, PlayerLeftScene);
    unregister!(id, state, SceneReady);
    unregister!(id, state, PlayerExpression);
    unregister!(id, state, ProfileChanged);
    unregister!(id, state, RealmChanged);
    unregister!(id, state, PlayerClicked);
    unregister!(id, state, MessageBus);

    if id == "localeChanged" {
        state.try_take::<LastLocale>();
        return;
    }

    warn!("unsubscribe for unrecognised event {id}");
}

#[derive(Serialize)]
pub struct Event {
    generic: EventGeneric,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EventGeneric {
    event_id: String,
    event_data: String,
}

pub fn op_send_batch(state: &mut impl State) -> Vec<Event> {
    debug!("op_send_batch");
    let mut results = Vec::default();

    macro_rules! poll {
        ($state: expr, $marker: ty, $id: expr) => {{
            if let Some(event) = $state
                .try_borrow_mut::<EventSubscriptions>()
                .and_then(|events| events.0.get_mut(<$marker as EventType>::label()))
                .filter(|event| event.admission.is_none())
            {
                while let Ok(event_data) = event.receiver.try_recv() {
                    debug!(
                        "received {} event [{}]",
                        <$marker as EventType>::label(),
                        event_data
                    );
                    results.push(Event {
                        generic: EventGeneric {
                            event_id: $id.to_owned(),
                            event_data,
                        },
                    });
                }
            }
        }};
    }

    poll!(state, PlayerConnected, "playerConnected");
    poll!(state, PlayerDisconnected, "playerDisconnected");
    poll!(state, PlayerEnteredScene, "onEnterScene");
    poll!(state, PlayerLeftScene, "onLeaveScene");
    poll!(state, SceneReady, "sceneStart");
    poll!(state, PlayerExpression, "playerExpression");
    poll!(state, ProfileChanged, "profileChanged");
    poll!(state, RealmChanged, "onRealmChanged");
    poll!(state, PlayerClicked, "playerClicked");
    poll!(state, MessageBus, "comms");

    if let Some(last) = state.try_borrow::<LastLocale>().map(|last| last.0.clone()) {
        let current = player_language(&*state);
        if current != last {
            if let Some(locale) = current.clone() {
                match serde_json::to_string(&LocaleChangedBody { locale }) {
                    Ok(event_data) => results.push(Event {
                        generic: EventGeneric {
                            event_id: "localeChanged".to_owned(),
                            event_data,
                        },
                    }),
                    Err(e) => error!("dropping localeChanged event: {e}"),
                }
            }
            state.put(LastLocale(current));
        }
    }

    results
}
