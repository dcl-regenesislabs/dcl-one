//! The local player's situational reactions, as the avatar crate reports them
//! ([`PlayerReacted`]): `react_situation` with the emoji's index on the wire. And the "Chat
//! Reactions" setting, which has them shown on screen too: `reaction_visualization` as it
//! changes.

use bevy::prelude::*;
use common::structs::{AppConfig, ChatBubbleVisibility, PlayerReacted};
use comms::chat_reaction::{picked_emoji_tile, ChatReactionEvent, ReactionOrigin};

use crate::{
    data_definition::{
        SegmentEvent, SegmentEventReactSituation, SegmentEventReactionVisualization,
    },
    segment_system::{SegmentConfig, SegmentMetricsEvents},
};

pub(crate) struct ReactionReportsPlugin;

impl Plugin for ReactionReportsPlugin {
    fn build(&self, app: &mut App) {
        app.add_event::<ChatReactionEvent>().add_systems(
            Update,
            (
                report_reactions,
                report_chat_reactions,
                // only on a frame some setting was written
                report_reaction_visualization.run_if(resource_exists_and_changed::<AppConfig>),
                report_chat_bubble_visibility.run_if(resource_exists_and_changed::<AppConfig>),
            ),
        );
    }
}

fn report_reactions(
    mut reactions: EventReader<PlayerReacted>,
    config: Res<SegmentConfig>,
    mut metrics: ResMut<SegmentMetricsEvents>,
) {
    for reaction in reactions.read() {
        metrics.add_event(
            SegmentEvent::ReactSituation(SegmentEventReactSituation {
                reaction_id: reaction.emoji_index,
            }),
            config.common(),
        );
    }
}

/// Count an accepted player addition once. Incoming echoes and removals share the UI event.
fn report_chat_reactions(
    mut reactions: EventReader<ChatReactionEvent>,
    mut metrics: ResMut<SegmentMetricsEvents>,
    config: Res<SegmentConfig>,
) {
    for reaction in reactions.read() {
        let ReactionOrigin::Local { participated } = reaction.origin else {
            continue;
        };
        if !reaction.remove {
            if let Some(emoji_id) = picked_emoji_tile(&reaction.emoji) {
                metrics.add_event(
                    SegmentEvent::ReactChatMessage {
                        emoji_id,
                        participated,
                    },
                    config.common(),
                );
            }
        }
    }
}

/// Each change of the setting, whoever made it. The value a session starts with is no change.
fn report_reaction_visualization(
    app_config: Res<AppConfig>,
    mut last: Local<Option<bool>>,
    config: Res<SegmentConfig>,
    mut metrics: ResMut<SegmentMetricsEvents>,
) {
    let state = app_config.chat_reactions;
    if !last.replace(state).is_some_and(|last| last != state) {
        return;
    }
    metrics.add_event(
        SegmentEvent::ReactionVisualization(SegmentEventReactionVisualization { state }),
        config.common(),
    );
}

fn report_chat_bubble_visibility(
    app_config: Res<AppConfig>,
    mut last: Local<Option<ChatBubbleVisibility>>,
    config: Res<SegmentConfig>,
    mut metrics: ResMut<SegmentMetricsEvents>,
) {
    let state = app_config.chat_bubble_visibility;
    if !last.replace(state).is_some_and(|last| last != state) {
        return;
    }
    let visibility = match state {
        ChatBubbleVisibility::All => "all",
        ChatBubbleVisibility::NearbyOnly => "nearby",
        ChatBubbleVisibility::None => "none",
    };
    metrics.add_event(
        SegmentEvent::ChatBubbleVisibilityChanged(visibility),
        config.common(),
    );
}

#[cfg(test)]
mod tests {
    use common::rpc::{RpcStreamReceiver, RpcStreamSender};
    use system_bridge::AnalyticsEvent;

    use super::*;

    fn app() -> App {
        let mut app = App::new();
        app.add_event::<PlayerReacted>()
            .init_resource::<AppConfig>()
            .add_plugins(ReactionReportsPlugin);
        app
    }

    fn listen(app: &mut App) -> RpcStreamReceiver<AnalyticsEvent> {
        let (sender, receiver) = RpcStreamSender::channel();
        let mut metrics = SegmentMetricsEvents::default();
        metrics.add_listener(sender);
        app.insert_resource(metrics)
            .insert_resource(SegmentConfig::new(
                "user".into(),
                "session".into(),
                "1.0".into(),
                None,
                false,
            ));
        receiver
    }

    fn sent(receiver: &mut RpcStreamReceiver<AnalyticsEvent>) -> Vec<(String, serde_json::Value)> {
        std::iter::from_fn(|| receiver.try_recv().ok())
            .map(|got| (got.event, got.properties))
            .collect()
    }

    #[test]
    fn each_reaction_is_reported_with_its_wire_index() {
        let mut app = app();
        let mut receiver = listen(&mut app);
        for emoji_index in [7, 7, 1024] {
            app.world_mut().send_event(PlayerReacted { emoji_index });
        }
        app.update();
        let sent = sent(&mut receiver);
        assert_eq!(sent.len(), 3);
        for ((event, properties), index) in sent.into_iter().zip([7, 7, 1024]) {
            assert_eq!(event, "react_situation");
            assert_eq!(properties["reaction_id"], index);
        }
        // each once
        app.update();
        assert!(self::sent(&mut receiver).is_empty());
    }

    #[test]
    fn only_a_local_chat_addition_reports_a_reaction() {
        let mut app = app();
        let mut receiver = listen(&mut app);
        let local = ReactionOrigin::Local {
            participated: Some(false),
        };
        let emoji = "👍";
        for (origin, remove) in [
            (local, false),
            (ReactionOrigin::Received, false),
            (local, true),
        ] {
            app.world_mut().send_event(ChatReactionEvent {
                origin,
                remove,
                emoji: emoji.into(),
                from: Default::default(),
                channel: "Nearby".into(),
                message_id: "message".into(),
            });
        }
        app.update();
        assert_eq!(
            sent(&mut receiver),
            [(
                "react_chat_message".into(),
                serde_json::json!({"emoji_id":picked_emoji_tile(emoji).unwrap(),"source":"generated"})
            )]
        );
    }

    #[test]
    fn the_setting_is_reported_as_it_changes_and_nothing_else_is() {
        let mut app = app();
        let mut receiver = listen(&mut app);
        // the value the session starts with is not a change
        app.update();
        assert!(sent(&mut receiver).is_empty());

        // another setting saved
        app.world_mut().resource_mut::<AppConfig>().max_avatars += 1;
        app.update();
        assert!(sent(&mut receiver).is_empty());

        for state in [true, false] {
            app.world_mut().resource_mut::<AppConfig>().chat_reactions = state;
            app.update();
            assert_eq!(
                sent(&mut receiver),
                [(
                    "reaction_visualization".to_owned(),
                    serde_json::json!({ "state": state })
                )]
            );
        }
    }

    #[test]
    fn bubble_visibility_reports_only_an_actual_change() {
        let mut app = app();
        let mut receiver = listen(&mut app);
        app.world_mut()
            .resource_mut::<AppConfig>()
            .chat_bubble_visibility = ChatBubbleVisibility::All;
        app.update();
        assert!(sent(&mut receiver).is_empty());

        for (setting, wire) in [
            (ChatBubbleVisibility::NearbyOnly, "nearby"),
            (ChatBubbleVisibility::None, "none"),
            (ChatBubbleVisibility::All, "all"),
        ] {
            app.world_mut()
                .resource_mut::<AppConfig>()
                .chat_bubble_visibility = setting;
            app.update();
            assert_eq!(
                sent(&mut receiver),
                [(
                    "chat-bubbles-visibility-changed".to_owned(),
                    serde_json::json!({ "visibility": wire }),
                )]
            );
            app.update();
            assert!(sent(&mut receiver).is_empty());
        }
    }
}
