//! The call state machine, off the ECS: every input (a HUD command, an RPC reply, a social update,
//! a room or participant change) is applied to [`CallState`] and answered with the effects the
//! engine must perform.

use alloy_core::primitives::Address;
use serde::Deserialize;
use social::voice::{
    CommunityVoiceStatus, CommunityVoiceUpdate, PrivateVoiceStatus, PrivateVoiceUpdate,
    VoiceRefusal,
};

pub use system_bridge::{VoiceChatKind as Kind, VoiceChatRole as Role, VoiceChatStatus as Status};

const UNMUTE_GRACE_SECS: f64 = 2.0;

/// How the call's room went away, as the user reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallEnding {
    /// The other side hung up, or the stream was closed.
    Ended,
    /// A moderator removed the local user.
    Removed,
    /// The local user joined from another client.
    OtherDevice,
    /// The connection dropped and did not come back.
    ConnectionLost,
    /// The room refused every dial.
    Refused,
}

impl CallEnding {
    pub fn message(self, kind: Kind) -> &'static str {
        match (self, kind) {
            (CallEnding::Ended, Kind::Community) => "The stream ended.",
            (CallEnding::Ended, _) => "The call ended.",
            (CallEnding::Removed, Kind::Community) => "You were removed from the stream.",
            (CallEnding::Removed, _) => "You were removed from the call.",
            (CallEnding::OtherDevice, _) => "You joined from another device.",
            (CallEnding::ConnectionLost, _) => "The call's connection was lost.",
            (CallEnding::Refused, _) => "Couldn't connect to the call.",
        }
    }

    pub fn is_notice(self) -> bool {
        matches!(
            self,
            CallEnding::Ended | CallEnding::Removed | CallEnding::OtherDevice
        )
    }
}

/// The participant metadata the gatekeeper stamps on a community room token and patches as
/// moderation happens (`services/catalyst/comms/src/gatekeeper/voice/mod.rs`); a private room
/// carries none.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct Metadata {
    pub name: String,
    pub profile_picture_url: String,
    pub has_claimed_name: bool,
    pub is_requesting_to_speak: bool,
    pub is_speaker: bool,
    pub muted: bool,
    pub role: String,
}

impl Metadata {
    /// Missing or malformed metadata is the default (a listener with no role).
    pub fn parse(json: &str) -> Self {
        serde_json::from_str(json).unwrap_or_default()
    }
}

/// A procedure the engine must run against the social service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rpc {
    /// `attempt` numbers the start so its reply can be matched to it.
    StartPrivate {
        callee: Address,
        attempt: u64,
    },
    AcceptPrivate {
        call_id: String,
    },
    RejectPrivate {
        call_id: String,
    },
    EndPrivate {
        call_id: String,
    },
    /// `attempt` numbers the start / join so its reply can be matched to it.
    StartCommunity {
        community_id: String,
        attempt: u64,
    },
    JoinCommunity {
        community_id: String,
        attempt: u64,
    },
    EndCommunity {
        community_id: String,
    },
    RequestToSpeak {
        community_id: String,
        raise: bool,
    },
    PromoteSpeaker {
        community_id: String,
        address: Address,
    },
    DemoteSpeaker {
        community_id: String,
        address: Address,
    },
    KickPlayer {
        community_id: String,
        address: Address,
    },
    RejectSpeakRequest {
        community_id: String,
        address: Address,
    },
    MuteSpeaker {
        community_id: String,
        address: Address,
        muted: bool,
    },
}

/// The call sounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    /// Start the ring tune loop.
    RingStart,
    RingStop,
    Join,
    Leave,
    RaiseHand,
    StartStream,
    EndStream,
}

/// What the engine does after an input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Rpc(Rpc),
    /// Join the LiveKit room at this connection url.
    SpawnRoom(String),
    DespawnRoom,
    Sound(Sound),
    /// Publish (or stop publishing) the call microphone.
    SetCallMic(bool),
}

/// The reply of a procedure the state waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// With the attempt of the start it answers: a start given up on (the social link dropped,
    /// sign-out, another call since) must not name the current call, and its call is ended.
    StartPrivate(u64, Result<String, VoiceRefusal>),
    /// With the call it accepts: a late reply for a call hung up since must not join (or fail)
    /// the call being accepted now.
    AcceptPrivate(String, Result<String, VoiceRefusal>),
    RejectPrivate(Result<(), VoiceRefusal>),
    /// With the call it ends: a hang-up returns at once, so an older call's end can answer
    /// while a newer call is ending.
    EndPrivate(String, Result<(), VoiceRefusal>),
    /// With the community and the attempt of the request it answers: a reply to an abandoned
    /// start / join must not move the state into that room.
    StartCommunity(String, u64, Result<String, VoiceRefusal>),
    JoinCommunity(String, u64, Result<String, VoiceRefusal>),
    /// With the community it ends: ending an abandoned start must not drop the current stream.
    EndCommunity(String, Result<(), VoiceRefusal>),
    /// Raise hand, promote, demote, kick, reject, mute: fire and forget, the result only shown as
    /// the last error.
    Moderation(Result<(), VoiceRefusal>),
}

/// Everything that moves the state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    // the HUD or the console
    StartPrivate(Address),
    Accept,
    Reject,
    /// Hang up a private call, or leave a community stream.
    EndCall,
    StartCommunity(String),
    JoinCommunity(String),
    EndCommunity,
    RequestToSpeak(bool),
    PromoteSpeaker(Address),
    DemoteSpeaker(Address),
    KickPlayer(Address),
    /// A moderator marks a speaker muted or not.
    MuteSpeaker(Address, bool),
    RejectSpeakRequest(Address),
    SetMic(bool),
    /// Clear a busy / error status.
    DismissError,
    // the social service
    Reply(Reply),
    PrivateUpdate(PrivateVoiceUpdate),
    CommunityUpdate(CommunityVoiceUpdate),
    SocialConnected,
    SocialDisconnected,
    /// Logout, or another wallet.
    SignedOut,
    // the LiveKit room
    RoomConnected,
    /// The room dropped; `terminal` when it will not come back (kicked, deleted, duplicate
    /// identity, …) or the reconnection budget is spent.
    RoomDisconnected {
        terminal: bool,
        ending: CallEnding,
    },
    /// A participant joined or its metadata changed; `raised_hand` when it changed to
    /// requesting to speak.
    ParticipantMetadata {
        address: Address,
        metadata: Metadata,
        raised_hand: bool,
    },
    /// The call microphone publishes (or stopped); mirrors the mic plugin.
    CallMicChanged(bool),
}

/// A community start / join while in another call
/// hangs up first and starts this long after.
pub const HANG_UP_BEFORE_NEW_CALL_SECS: f64 = 1.0;

/// Who is not allowed in.
pub const GUEST_REFUSAL: &str = "Voice chat is not available for guest accounts.";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Deferred {
    StartCommunity(String),
    JoinCommunity(String),
}

#[derive(Clone, Debug, Default)]
pub struct CallState {
    pub status: Status,
    pub kind: Kind,
    pub call_id: Option<String>,
    pub community_id: Option<String>,
    /// The other party of a private call.
    pub peer: Option<Address>,
    pub connection_url: Option<String>,
    /// The LiveKit room is connected.
    pub room_connected: bool,
    pub mic_enabled: bool,
    /// The local user may publish: always in a private call, as a community speaker.
    pub local_speaker: bool,
    pub local_role: Role,
    pub local_requesting_to_speak: bool,
    /// The local participant's metadata says muted: by the user's own toggle or a moderator.
    local_muted: bool,
    /// Why the last action failed or the call could not happen; cleared by the next call or
    /// stream. Set through [`Self::set_error`].
    pub error: Option<String>,
    /// `error` tells how the call ended, not a failure.
    pub error_is_notice: bool,
    /// Bumped on every error (never reset), so the HUD tells a repeated message from a stale one.
    error_seq: u32,
    /// Whether the user wants the call mic up: set on the first connect of a call (a private call
    /// or a speaker), then by the user, a room mute or a demotion, so a re-dial restores it.
    mic_wanted: bool,
    /// The room has connected once in this call; later connects are re-dials.
    connected_once: bool,
    /// A late mute echo can arrive before the room acknowledges the speaker's unmute.
    unmute_deadline: Option<f64>,
    deferred: Option<(Deferred, f64)>,
    /// Ends a private call the server still has open after the social link dropped while it
    /// rang; sent when the link is back.
    pending_end: Option<Rpc>,
    /// The call rejected on reconnect: the reconnect reports it ringing before the reject goes
    /// out, and the server never tells the callee it ended, so it must not ring.
    rejected_on_reconnect: Option<String>,
    /// Numbers the community starts / joins (never reset) to match their replies.
    attempt: u64,
    me: Option<Address>,
}

impl CallState {
    pub fn new(me: Option<Address>) -> Self {
        Self {
            me,
            ..Default::default()
        }
    }

    pub fn set_me(&mut self, me: Option<Address>) {
        self.me = me;
    }

    pub fn me(&self) -> Option<Address> {
        self.me
    }

    pub fn is_in_call(&self) -> bool {
        self.status == Status::InCall
    }

    /// A call is being set up, rings, or runs: the HUD shows a panel.
    pub fn is_active(&self) -> bool {
        !self.status.is_not_connected()
    }

    /// Back to no call; the last error, a deferred start and a pending end survive it.
    fn reset(&mut self) {
        let me = self.me;
        let error = self.error.take();
        let error_is_notice = self.error_is_notice;
        let deferred = self.deferred.take();
        let pending_end = self.pending_end.take();
        let rejected_on_reconnect = self.rejected_on_reconnect.take();
        let attempt = self.attempt;
        let error_seq = self.error_seq;
        *self = Self::new(me);
        self.error = error;
        self.error_is_notice = error_is_notice;
        self.deferred = deferred;
        self.pending_end = pending_end;
        self.rejected_on_reconnect = rejected_on_reconnect;
        self.attempt = attempt;
        self.error_seq = error_seq;
    }

    /// Records a failure; the same message again still counts as a new one.
    pub fn set_error(&mut self, message: impl Into<String>) {
        self.error = Some(message.into());
        self.error_is_notice = false;
        self.error_seq = self.error_seq.wrapping_add(1);
    }

    fn set_notice(&mut self, message: impl Into<String>) {
        self.set_error(message);
        self.error_is_notice = true;
    }

    pub fn error_seq(&self) -> u32 {
        self.error_seq
    }

    fn set_call_mic(&mut self, enabled: bool, effects: &mut Vec<Effect>) {
        if !enabled {
            self.unmute_deadline = None;
        }
        self.mic_wanted = enabled;
        effects.push(Effect::SetCallMic(enabled));
    }

    fn fail(&mut self, status: Status, message: impl Into<String>) {
        self.reset();
        self.status = status;
        self.set_error(message);
    }

    /// Ends whatever is active without a server call: the room goes, the ring stops.
    fn drop_call(&mut self, effects: &mut Vec<Effect>) {
        let ringing = matches!(self.status, Status::StartedCall | Status::ReceivedCall);
        let in_room = self.connection_url.is_some();
        if ringing {
            effects.push(Effect::Sound(Sound::RingStop));
        }
        if in_room {
            effects.push(Effect::DespawnRoom);
            effects.push(Effect::Sound(Sound::Leave));
        }
        if self.mic_enabled {
            effects.push(Effect::SetCallMic(false));
        }
        self.reset();
    }

    /// Applies one input; the effects are the engine's to run, in order.
    pub fn apply(&mut self, input: Input, now: f64) -> Vec<Effect> {
        let mut effects = Vec::new();
        match input {
            Input::StartPrivate(callee) => {
                // a repeated click while this call is being set up or rings
                if self.kind == Kind::Private
                    && self.peer == Some(callee)
                    && matches!(self.status, Status::StartingCall | Status::StartedCall)
                {
                    return effects;
                }
                if !self.status.is_not_connected() {
                    self.set_error("already in a call");
                    return effects;
                }
                self.deferred = None;
                self.reset();
                self.error = None;
                self.status = Status::StartingCall;
                self.kind = Kind::Private;
                self.peer = Some(callee);
                self.attempt += 1;
                effects.push(Effect::Rpc(Rpc::StartPrivate {
                    callee,
                    attempt: self.attempt,
                }));
            }
            Input::Accept => {
                if self.status != Status::ReceivedCall {
                    return effects;
                }
                let Some(call_id) = self.call_id.clone() else {
                    return effects;
                };
                // the tune stops the moment the callee answers; a refused accept then fails without a second stop
                self.status = Status::StartingCall;
                effects.push(Effect::Sound(Sound::RingStop));
                effects.push(Effect::Rpc(Rpc::AcceptPrivate { call_id }));
            }
            Input::Reject => {
                if self.status != Status::ReceivedCall {
                    return effects;
                }
                let Some(call_id) = self.call_id.clone() else {
                    return effects;
                };
                self.status = Status::RejectingCall;
                effects.push(Effect::Sound(Sound::RingStop));
                effects.push(Effect::Rpc(Rpc::RejectPrivate { call_id }));
            }
            Input::EndCall => match self.kind {
                Kind::Private => {
                    if !matches!(
                        self.status,
                        Status::StartingCall | Status::StartedCall | Status::InCall
                    ) {
                        return effects;
                    }
                    let call_id = self.call_id.clone();
                    self.drop_call(&mut effects);
                    match call_id {
                        // over at once: the end may wait for the social link to come back
                        Some(call_id) => {
                            effects.push(Effect::Rpc(Rpc::EndPrivate { call_id }));
                        }
                        // hung up before the start reply named the call: nothing to end yet;
                        // the reply ends it (see `Reply::StartPrivate`)
                        None => {
                            self.status = Status::EndingCall;
                            self.kind = Kind::Private;
                        }
                    }
                }
                Kind::Community => {
                    if self.status.is_not_connected() {
                        return effects;
                    }
                    // no server call, the room is just left
                    self.drop_call(&mut effects);
                }
                Kind::None => {}
            },
            Input::StartCommunity(community_id) => {
                if self.repeats_community(&community_id) {
                    return effects;
                }
                self.error = None;
                if !self.status.is_not_connected() {
                    self.defer(Deferred::StartCommunity(community_id), now, &mut effects);
                    return effects;
                }
                self.deferred = None;
                self.start_community(community_id, &mut effects);
            }
            Input::JoinCommunity(community_id) => {
                if self.repeats_community(&community_id) {
                    return effects;
                }
                self.error = None;
                if !self.status.is_not_connected() {
                    self.defer(Deferred::JoinCommunity(community_id), now, &mut effects);
                    return effects;
                }
                self.deferred = None;
                self.join_community(community_id, &mut effects);
            }
            Input::EndCommunity => {
                if let (Kind::Community, Some(community_id)) =
                    (self.kind, self.community_id.clone())
                {
                    if self.status == Status::InCall {
                        effects.push(Effect::Rpc(Rpc::EndCommunity { community_id }));
                    }
                }
            }
            Input::RequestToSpeak(raise) => {
                // the sound plays when the raised hand comes back in the metadata, as for
                // everyone else in the stream
                if let Some(community_id) = self.in_community() {
                    effects.push(Effect::Rpc(Rpc::RequestToSpeak {
                        community_id,
                        raise,
                    }));
                }
            }
            Input::PromoteSpeaker(address) => {
                if let Some(community_id) = self.in_community() {
                    effects.push(Effect::Rpc(Rpc::PromoteSpeaker {
                        community_id,
                        address,
                    }));
                }
            }
            Input::DemoteSpeaker(address) => {
                if let Some(community_id) = self.in_community() {
                    effects.push(Effect::Rpc(Rpc::DemoteSpeaker {
                        community_id,
                        address,
                    }));
                }
            }
            Input::KickPlayer(address) => {
                if let Some(community_id) = self.in_community() {
                    effects.push(Effect::Rpc(Rpc::KickPlayer {
                        community_id,
                        address,
                    }));
                }
            }
            Input::MuteSpeaker(address, muted) => {
                if let Some(community_id) = self.in_community() {
                    if muted && self.me == Some(address) && self.local_speaker {
                        self.set_call_mic(false, &mut effects);
                    }
                    effects.push(Effect::Rpc(Rpc::MuteSpeaker {
                        community_id,
                        address,
                        muted,
                    }));
                }
            }
            Input::RejectSpeakRequest(address) => {
                if let Some(community_id) = self.in_community() {
                    effects.push(Effect::Rpc(Rpc::RejectSpeakRequest {
                        community_id,
                        address,
                    }));
                }
            }
            Input::SetMic(enabled) => {
                if self.status != Status::InCall || !self.room_connected {
                    return effects;
                }
                match self.kind {
                    Kind::Private => self.set_call_mic(enabled, &mut effects),
                    Kind::Community => {
                        if !self.local_speaker {
                            return effects;
                        }
                        if enabled && !self.mic_wanted {
                            self.unmute_deadline = Some(now + UNMUTE_GRACE_SECS);
                        }
                        self.set_call_mic(enabled, &mut effects);
                        // tell the server, so the others see the speaker muted or not
                        if let (Some(community_id), Some(me)) = (self.community_id.clone(), self.me)
                        {
                            effects.push(Effect::Rpc(Rpc::MuteSpeaker {
                                community_id,
                                address: me,
                                muted: !enabled,
                            }));
                        }
                    }
                    Kind::None => {}
                }
            }
            Input::DismissError => {
                if matches!(self.status, Status::Busy | Status::GenericError) {
                    self.reset();
                    self.error = None;
                }
            }
            Input::Reply(reply) => self.reply(reply, &mut effects),
            Input::PrivateUpdate(update) => self.private_update(update, &mut effects),
            Input::CommunityUpdate(update) => {
                if update.status == CommunityVoiceStatus::Ended
                    && self.kind == Kind::Community
                    && self.community_id.as_deref() == Some(update.community_id.as_str())
                    && !self.status.is_not_connected()
                {
                    self.drop_call(&mut effects);
                    effects.push(Effect::Sound(Sound::EndStream));
                }
            }
            Input::SocialConnected => {
                if let Some(rpc) = self.pending_end.take() {
                    if let Rpc::RejectPrivate { call_id } = &rpc {
                        self.rejected_on_reconnect = Some(call_id.clone());
                    }
                    effects.push(Effect::Rpc(rpc));
                }
                if self.status == Status::GenericError {
                    self.reset();
                }
            }
            Input::SocialDisconnected => {
                // the transport closed while not in a call is an error
                if !self.status.is_not_connected() && self.status != Status::InCall {
                    // the server keeps a ringing call open until told
                    self.pending_end = match (self.kind, self.status, self.call_id.clone()) {
                        (Kind::Private, Status::ReceivedCall, Some(call_id)) => {
                            Some(Rpc::RejectPrivate { call_id })
                        }
                        (
                            Kind::Private,
                            Status::StartingCall | Status::StartedCall,
                            Some(call_id),
                        ) => Some(Rpc::EndPrivate { call_id }),
                        _ => None,
                    };
                    self.drop_call(&mut effects);
                    self.status = Status::GenericError;
                    self.set_error("the social service disconnected");
                }
            }
            Input::SignedOut => {
                self.deferred = None;
                self.pending_end = None;
                self.rejected_on_reconnect = None;
                // best effort: the old account's social link goes away with it
                match (self.kind, self.status, self.call_id.clone()) {
                    (Kind::Private, Status::ReceivedCall, Some(call_id)) => {
                        effects.push(Effect::Rpc(Rpc::RejectPrivate { call_id }));
                    }
                    (
                        Kind::Private,
                        Status::StartingCall | Status::StartedCall | Status::InCall,
                        Some(call_id),
                    ) => {
                        effects.push(Effect::Rpc(Rpc::EndPrivate { call_id }));
                    }
                    _ => {}
                }
                self.drop_call(&mut effects);
                self.error = None;
            }
            Input::RoomConnected => {
                if self.status != Status::InCall {
                    return effects;
                }
                self.room_connected = true;
                effects.push(Effect::Sound(Sound::Join));
                // A re-dial preserves the mic intent established on the first connection.
                let may_speak = self.kind == Kind::Private || self.local_speaker;
                if !self.connected_once {
                    self.connected_once = true;
                    self.mic_wanted =
                        may_speak && (self.kind == Kind::Private || !self.local_muted);
                }
                if may_speak && self.mic_wanted {
                    effects.push(Effect::SetCallMic(true));
                }
            }
            Input::RoomDisconnected { terminal, ending } => {
                self.room_connected = false;
                if terminal && self.status == Status::InCall {
                    let message = ending.message(self.kind);
                    self.drop_call(&mut effects);
                    if ending.is_notice() {
                        self.set_notice(message);
                    } else {
                        self.set_error(message);
                    }
                }
            }
            Input::ParticipantMetadata {
                address,
                metadata,
                raised_hand,
            } => {
                // everyone in the stream hears a hand go up, the raiser included
                if raised_hand {
                    effects.push(Effect::Sound(Sound::RaiseHand));
                }
                self.sync_local(address, &metadata, now, &mut effects);
            }
            Input::CallMicChanged(enabled) => {
                self.mic_enabled = enabled;
            }
        }
        effects
    }

    /// Enforces the room mute after an unmute and starts deferred community calls.
    pub fn tick(&mut self, now: f64) -> Vec<Effect> {
        let mut effects = Vec::new();
        if self.unmute_deadline.is_some_and(|deadline| now >= deadline) {
            self.unmute_deadline = None;
            if self.local_muted && self.mic_wanted {
                self.set_call_mic(false, &mut effects);
            }
        }
        if let Some((deferred, due)) = self.deferred.clone() {
            if now >= due && self.status.is_not_connected() {
                self.deferred = None;
                match deferred {
                    Deferred::StartCommunity(id) => self.start_community(id, &mut effects),
                    Deferred::JoinCommunity(id) => self.join_community(id, &mut effects),
                }
            }
        }
        effects
    }

    fn defer(&mut self, deferred: Deferred, now: f64, effects: &mut Vec<Effect>) {
        // hang up, wait, then start the new call; a call ringing for the user cannot be hung
        // up, so it is refused
        self.deferred = Some((deferred, now + HANG_UP_BEFORE_NEW_CALL_SECS));
        let hang_up = if self.status == Status::ReceivedCall {
            Input::Reject
        } else {
            Input::EndCall
        };
        effects.extend(self.apply(hang_up, now));
    }

    /// A repeated click for the stream already being joined, already joined, or waiting for the
    /// hang-up before it: nothing to do (another would hang up and start over).
    fn repeats_community(&self, community_id: &str) -> bool {
        let waiting = matches!(
            &self.deferred,
            Some((Deferred::StartCommunity(id) | Deferred::JoinCommunity(id), _)) if id == community_id
        );
        let in_it = self.kind == Kind::Community
            && matches!(self.status, Status::StartingCall | Status::InCall)
            && self.community_id.as_deref() == Some(community_id);
        waiting || in_it
    }

    fn in_community(&self) -> Option<String> {
        (self.kind == Kind::Community && self.status == Status::InCall)
            .then(|| self.community_id.clone())
            .flatten()
    }

    fn start_community(&mut self, community_id: String, effects: &mut Vec<Effect>) {
        self.reset();
        self.error = None;
        self.status = Status::StartingCall;
        self.kind = Kind::Community;
        self.community_id = Some(community_id.clone());
        self.attempt += 1;
        effects.push(Effect::Sound(Sound::StartStream));
        effects.push(Effect::Rpc(Rpc::StartCommunity {
            community_id,
            attempt: self.attempt,
        }));
    }

    fn join_community(&mut self, community_id: String, effects: &mut Vec<Effect>) {
        self.reset();
        self.error = None;
        self.status = Status::StartingCall;
        self.kind = Kind::Community;
        self.community_id = Some(community_id.clone());
        self.attempt += 1;
        effects.push(Effect::Rpc(Rpc::JoinCommunity {
            community_id,
            attempt: self.attempt,
        }));
    }

    /// The local participant's own metadata names the role and whether the mic may go up.
    fn sync_local(
        &mut self,
        address: Address,
        metadata: &Metadata,
        now: f64,
        effects: &mut Vec<Effect>,
    ) {
        if self.me != Some(address) {
            return;
        }
        let was_speaker = self.local_speaker;
        self.local_role = Role::parse(&metadata.role);
        self.local_requesting_to_speak = metadata.is_requesting_to_speak;
        self.local_speaker = self.kind == Kind::Private || metadata.is_speaker;
        self.local_muted = metadata.muted;
        let demoted = was_speaker && !self.local_speaker;
        let muted = self.kind == Kind::Community
            && self.local_muted
            && self.unmute_deadline.is_none_or(|deadline| now >= deadline);
        if (demoted || muted) && (self.mic_enabled || self.mic_wanted) {
            self.set_call_mic(false, effects);
        }
        // the server keeps the join's `muted`; others must see the promoted speaker's mic state
        let muted = !self.mic_enabled;
        if !was_speaker
            && self.local_speaker
            && self.kind == Kind::Community
            && self.connected_once
            && metadata.muted != muted
        {
            if let Some(community_id) = self.community_id.clone() {
                effects.push(Effect::Rpc(Rpc::MuteSpeaker {
                    community_id,
                    address,
                    muted,
                }));
            }
        }
    }

    fn reply(&mut self, reply: Reply, effects: &mut Vec<Effect>) {
        match reply {
            Reply::StartPrivate(attempt, result) => {
                let awaited = self.kind == Kind::Private
                    && self.attempt == attempt
                    && matches!(self.status, Status::StartingCall | Status::EndingCall);
                if !awaited {
                    // given up while in flight (or replayed after the social link came back):
                    // the server just made a call nobody is in, ringing the callee
                    if let Ok(call_id) = result {
                        effects.push(Effect::Rpc(Rpc::EndPrivate { call_id }));
                    }
                    return;
                }
                match (self.status, result) {
                    (Status::StartingCall, Ok(call_id)) => {
                        self.call_id = Some(call_id);
                        self.status = Status::StartedCall;
                        effects.push(Effect::Sound(Sound::RingStart));
                    }
                    // hung up while the start was in flight: end the call the server just made
                    (Status::EndingCall, Ok(call_id)) => {
                        self.call_id = Some(call_id.clone());
                        effects.push(Effect::Rpc(Rpc::EndPrivate { call_id }));
                    }
                    (Status::EndingCall, Err(_)) => {
                        self.reset();
                    }
                    (Status::StartingCall, Err(e)) => self.refused(e),
                    _ => {}
                }
            }
            Reply::AcceptPrivate(call_id, result) => {
                if self.kind != Kind::Private
                    || self.status != Status::StartingCall
                    || self.call_id.as_deref() != Some(call_id.as_str())
                {
                    return;
                }
                match result {
                    Ok(url) => self.enter_room(url, effects),
                    Err(e) => self.fail(Status::GenericError, e.message().to_owned()),
                }
            }
            Reply::RejectPrivate(result) => {
                if self.rejected_on_reconnect.take().is_some()
                    && self.status != Status::RejectingCall
                {
                    return;
                }
                if self.status == Status::RejectingCall {
                    if let Err(e) = result {
                        self.set_error(e.message());
                    }
                    self.reset();
                }
            }
            Reply::EndPrivate(call_id, result) => {
                // a call ended at once (its id known) leaves no state to answer; only the call
                // hung up before its start reply waits here
                if self.status == Status::EndingCall
                    && self.call_id.as_deref() == Some(call_id.as_str())
                {
                    if let Err(e) = result {
                        self.set_error(e.message());
                    }
                    self.reset();
                }
            }
            Reply::StartCommunity(community_id, attempt, result) => {
                if !self.awaits_community(attempt) {
                    // left (or moved on) while the start was in flight: the server just made a
                    // stream nobody is in; end it unless the user is in that stream again
                    let in_it = self.kind == Kind::Community
                        && !self.status.is_not_connected()
                        && self.community_id.as_deref() == Some(community_id.as_str());
                    if result.is_ok() && !in_it {
                        effects.push(Effect::Rpc(Rpc::EndCommunity { community_id }));
                    }
                    return;
                }
                match result {
                    Ok(url) => {
                        // the creator is a speaker from the start (the token grants publish)
                        self.local_speaker = true;
                        self.enter_room(url, effects);
                    }
                    Err(e) => self.refused(e),
                }
            }
            Reply::JoinCommunity(_, attempt, result) => {
                if !self.awaits_community(attempt) {
                    return;
                }
                match result {
                    Ok(url) => self.enter_room(url, effects),
                    Err(e) => self.fail(Status::GenericError, e.message().to_owned()),
                }
            }
            Reply::EndCommunity(community_id, result) => {
                if self.kind != Kind::Community
                    || self.status.is_not_connected()
                    || self.community_id.as_deref() != Some(community_id.as_str())
                {
                    return;
                }
                match result {
                    Ok(()) => {
                        self.drop_call(effects);
                        effects.push(Effect::Sound(Sound::EndStream));
                    }
                    Err(e) => self.set_error(e.message()),
                }
            }
            Reply::Moderation(result) => {
                if let Err(e) = result {
                    self.set_error(e.message());
                }
            }
        }
    }

    fn awaits_community(&self, attempt: u64) -> bool {
        self.kind == Kind::Community
            && self.status == Status::StartingCall
            && self.attempt == attempt
    }

    /// `InvalidRequest` and `ConflictingError` are "busy", anything else an error.
    fn refused(&mut self, refusal: VoiceRefusal) {
        let status = match refusal {
            VoiceRefusal::Invalid(_) | VoiceRefusal::Conflict(_) => Status::Busy,
            _ => Status::GenericError,
        };
        self.fail(status, refusal.message().to_owned());
    }

    fn enter_room(&mut self, url: String, effects: &mut Vec<Effect>) {
        if matches!(self.status, Status::StartedCall | Status::ReceivedCall) {
            effects.push(Effect::Sound(Sound::RingStop));
        }
        self.status = Status::InCall;
        self.connection_url = Some(url.clone());
        effects.push(Effect::SpawnRoom(url));
    }

    fn private_update(&mut self, update: PrivateVoiceUpdate, effects: &mut Vec<Effect>) {
        // private updates are ignored during a community call
        if self.kind == Kind::Community && !self.status.is_not_connected() {
            return;
        }
        match update.status {
            PrivateVoiceStatus::Requested => {
                if !self.status.is_not_connected() {
                    return;
                }
                if self.rejected_on_reconnect.as_deref() == Some(update.call_id.as_str()) {
                    return;
                }
                let Some(caller) = update.caller.as_deref().and_then(parse_address) else {
                    return;
                };
                self.deferred = None;
                self.reset();
                self.error = None;
                self.status = Status::ReceivedCall;
                self.kind = Kind::Private;
                self.call_id = Some(update.call_id);
                self.peer = Some(caller);
                effects.push(Effect::Sound(Sound::RingStart));
            }
            PrivateVoiceStatus::Accepted => {
                if self.kind != Kind::Private
                    || self.status != Status::StartedCall
                    || self.call_id.as_deref() != Some(update.call_id.as_str())
                {
                    return;
                }
                match update.connection_url {
                    Some(url) => self.enter_room(url, effects),
                    None => {
                        effects.push(Effect::Sound(Sound::RingStop));
                        self.fail(Status::GenericError, "accepted without credentials");
                    }
                }
            }
            PrivateVoiceStatus::Rejected
            | PrivateVoiceStatus::Ended
            | PrivateVoiceStatus::Expired => {
                if self.kind != Kind::Private
                    || self.call_id.as_deref() != Some(update.call_id.as_str())
                {
                    return;
                }
                let message = match update.status {
                    PrivateVoiceStatus::Rejected => Some("the call was declined"),
                    PrivateVoiceStatus::Expired => Some("no answer"),
                    _ => None,
                };
                self.drop_call(effects);
                self.error = message.map(str::to_owned);
            }
        }
    }
}

pub fn parse_address(address: &str) -> Option<Address> {
    address.parse::<Address>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(last: u8) -> Address {
        Address::from([last; 20])
    }

    fn me() -> Address {
        addr(1)
    }

    fn state() -> CallState {
        CallState::new(Some(me()))
    }

    fn update(call_id: &str, status: PrivateVoiceStatus) -> PrivateVoiceUpdate {
        PrivateVoiceUpdate {
            call_id: call_id.to_owned(),
            status,
            caller: None,
            callee: None,
            connection_url: None,
        }
    }

    fn ring(state: &mut CallState) -> Vec<Effect> {
        let mut effects = state.apply(Input::StartPrivate(addr(2)), 0.0);
        effects.extend(state.apply(
            Input::Reply(Reply::StartPrivate(state.attempt, Ok("call-1".to_owned()))),
            0.0,
        ));
        effects
    }

    #[test]
    fn a_private_call_rings_connects_and_hangs_up() {
        let mut s = state();
        let effects = s.apply(Input::StartPrivate(addr(2)), 0.0);
        assert_eq!(s.status, Status::StartingCall);
        assert_eq!(s.kind, Kind::Private);
        assert_eq!(
            effects,
            vec![Effect::Rpc(Rpc::StartPrivate {
                callee: addr(2),
                attempt: 1
            })]
        );

        let effects = s.apply(
            Input::Reply(Reply::StartPrivate(s.attempt, Ok("call-1".to_owned()))),
            0.0,
        );
        assert_eq!(s.status, Status::StartedCall);
        assert_eq!(s.call_id.as_deref(), Some("call-1"));
        assert_eq!(effects, vec![Effect::Sound(Sound::RingStart)]);

        let mut accepted = update("call-1", PrivateVoiceStatus::Accepted);
        accepted.connection_url = Some("livekit:wss://x?access_token=t".to_owned());
        let effects = s.apply(Input::PrivateUpdate(accepted), 0.0);
        assert_eq!(s.status, Status::InCall);
        assert_eq!(
            effects,
            vec![
                Effect::Sound(Sound::RingStop),
                Effect::SpawnRoom("livekit:wss://x?access_token=t".to_owned())
            ]
        );

        let effects = s.apply(Input::RoomConnected, 0.0);
        assert!(s.room_connected);
        assert_eq!(
            effects,
            vec![Effect::Sound(Sound::Join), Effect::SetCallMic(true)]
        );
        s.apply(Input::CallMicChanged(true), 0.0);

        let effects = s.apply(Input::EndCall, 0.0);
        assert_eq!(s.status, Status::Disconnected);
        assert_eq!(
            effects,
            vec![
                Effect::DespawnRoom,
                Effect::Sound(Sound::Leave),
                Effect::SetCallMic(false),
                Effect::Rpc(Rpc::EndPrivate {
                    call_id: "call-1".to_owned()
                })
            ]
        );
        s.apply(
            Input::Reply(Reply::EndPrivate("call-1".to_owned(), Ok(()))),
            0.0,
        );
        assert_eq!(s.status, Status::Disconnected);
        assert_eq!(s.kind, Kind::None);
    }

    #[test]
    fn a_busy_callee_is_busy_and_an_internal_error_is_an_error() {
        let mut s = state();
        s.apply(Input::StartPrivate(addr(2)), 0.0);
        s.apply(
            Input::Reply(Reply::StartPrivate(
                s.attempt,
                Err(VoiceRefusal::Conflict(
                    "One of the users is busy calling someone else".to_owned(),
                )),
            )),
            0.0,
        );
        assert_eq!(s.status, Status::Busy);
        assert!(s.error.as_deref().unwrap().contains("busy"));
        assert!(s.status.is_not_connected());

        s.apply(Input::DismissError, 0.0);
        assert_eq!(s.status, Status::Disconnected);
        assert_eq!(s.error, None);

        s.apply(Input::StartPrivate(addr(2)), 0.0);
        s.apply(
            Input::Reply(Reply::StartPrivate(
                s.attempt,
                Err(VoiceRefusal::Internal("boom".to_owned())),
            )),
            0.0,
        );
        assert_eq!(s.status, Status::GenericError);
    }

    #[test]
    fn an_incoming_call_is_accepted_with_the_reply_credentials() {
        let mut s = state();
        let mut requested = update("call-2", PrivateVoiceStatus::Requested);
        requested.caller = Some(format!("{:#x}", addr(3)));
        let effects = s.apply(Input::PrivateUpdate(requested), 0.0);
        assert_eq!(s.status, Status::ReceivedCall);
        assert_eq!(s.peer, Some(addr(3)));
        assert_eq!(effects, vec![Effect::Sound(Sound::RingStart)]);

        let effects = s.apply(Input::Accept, 0.0);
        assert_eq!(s.status, Status::StartingCall);
        assert_eq!(
            effects,
            vec![
                Effect::Sound(Sound::RingStop),
                Effect::Rpc(Rpc::AcceptPrivate {
                    call_id: "call-2".to_owned()
                })
            ]
        );
        let effects = s.apply(
            Input::Reply(Reply::AcceptPrivate(
                "call-2".to_owned(),
                Ok("livekit:u".to_owned()),
            )),
            0.0,
        );
        assert_eq!(s.status, Status::InCall);
        assert_eq!(effects, vec![Effect::SpawnRoom("livekit:u".to_owned())]);
    }

    #[test]
    fn an_incoming_call_is_rejected() {
        let mut s = state();
        let mut requested = update("call-2", PrivateVoiceStatus::Requested);
        requested.caller = Some(format!("{:#x}", addr(3)));
        s.apply(Input::PrivateUpdate(requested), 0.0);
        let effects = s.apply(Input::Reject, 0.0);
        assert_eq!(s.status, Status::RejectingCall);
        assert_eq!(
            effects,
            vec![
                Effect::Sound(Sound::RingStop),
                Effect::Rpc(Rpc::RejectPrivate {
                    call_id: "call-2".to_owned()
                })
            ]
        );
        s.apply(Input::Reply(Reply::RejectPrivate(Ok(()))), 0.0);
        assert_eq!(s.status, Status::Disconnected);
    }

    #[test]
    fn a_ringing_call_expires_is_declined_or_ended_by_the_other_side() {
        for (status, message) in [
            (PrivateVoiceStatus::Expired, Some("no answer")),
            (PrivateVoiceStatus::Rejected, Some("the call was declined")),
            (PrivateVoiceStatus::Ended, None),
        ] {
            let mut s = state();
            ring(&mut s);
            let effects = s.apply(Input::PrivateUpdate(update("call-1", status)), 0.0);
            assert_eq!(s.status, Status::Disconnected, "{status:?}");
            assert_eq!(effects, vec![Effect::Sound(Sound::RingStop)]);
            assert_eq!(s.error.as_deref(), message);
        }
    }

    #[test]
    fn an_update_for_another_call_is_ignored() {
        let mut s = state();
        ring(&mut s);
        let effects = s.apply(
            Input::PrivateUpdate(update("call-9", PrivateVoiceStatus::Ended)),
            0.0,
        );
        assert_eq!(s.status, Status::StartedCall);
        assert!(effects.is_empty());
    }

    #[test]
    fn hanging_up_during_the_start_ends_the_call_the_reply_names() {
        let mut s = state();
        s.apply(Input::StartPrivate(addr(2)), 0.0);
        let effects = s.apply(Input::EndCall, 0.0);
        assert_eq!(s.status, Status::EndingCall);
        assert!(effects.is_empty());
        let effects = s.apply(
            Input::Reply(Reply::StartPrivate(s.attempt, Ok("late".to_owned()))),
            0.0,
        );
        assert_eq!(
            effects,
            vec![Effect::Rpc(Rpc::EndPrivate {
                call_id: "late".to_owned()
            })]
        );
        s.apply(
            Input::Reply(Reply::EndPrivate("late".to_owned(), Ok(()))),
            0.0,
        );
        assert_eq!(s.status, Status::Disconnected);
    }

    #[test]
    fn the_same_refusal_twice_is_two_errors() {
        let mut s = state();
        let refused = || {
            Input::Reply(Reply::Moderation(Err(VoiceRefusal::Forbidden(
                "not a moderator".to_owned(),
            ))))
        };
        s.apply(refused(), 0.0);
        let first = s.error_seq();
        s.apply(refused(), 0.0);
        assert_eq!(s.error.as_deref(), Some("not a moderator"));
        assert_ne!(s.error_seq(), first);
    }

    #[test]
    fn an_older_calls_end_leaves_the_call_being_ended() {
        let mut s = state();
        ring(&mut s);
        s.apply(Input::EndCall, 0.0);
        s.apply(Input::StartPrivate(addr(3)), 0.0);
        s.apply(Input::EndCall, 0.0);
        assert_eq!(s.status, Status::EndingCall);

        // call-1's end answers while the second call waits for its start reply
        s.apply(
            Input::Reply(Reply::EndPrivate("call-1".to_owned(), Ok(()))),
            0.0,
        );
        assert_eq!(s.status, Status::EndingCall);
        assert_eq!(s.kind, Kind::Private);

        let effects = s.apply(
            Input::Reply(Reply::StartPrivate(s.attempt, Ok("call-2".to_owned()))),
            0.0,
        );
        assert_eq!(
            effects,
            vec![Effect::Rpc(Rpc::EndPrivate {
                call_id: "call-2".to_owned()
            })]
        );
        s.apply(
            Input::Reply(Reply::EndPrivate("call-2".to_owned(), Ok(()))),
            0.0,
        );
        assert_eq!(s.status, Status::Disconnected);
    }

    #[test]
    fn a_second_ring_while_in_a_community_call_is_ignored() {
        let mut s = state();
        s.apply(Input::JoinCommunity("c1".to_owned()), 0.0);
        s.apply(
            Input::Reply(Reply::JoinCommunity(
                "c1".to_owned(),
                s.attempt,
                Ok("livekit:c".to_owned()),
            )),
            0.0,
        );
        assert_eq!(s.status, Status::InCall);
        let mut requested = update("call-2", PrivateVoiceStatus::Requested);
        requested.caller = Some(format!("{:#x}", addr(3)));
        let effects = s.apply(Input::PrivateUpdate(requested), 0.0);
        assert!(effects.is_empty());
        assert_eq!(s.kind, Kind::Community);
        assert_eq!(s.status, Status::InCall);
    }

    #[test]
    fn a_community_stream_is_started_by_a_moderator_and_left_without_a_call() {
        let mut s = state();
        let effects = s.apply(Input::StartCommunity("c1".to_owned()), 0.0);
        assert_eq!(s.status, Status::StartingCall);
        assert_eq!(
            effects,
            vec![
                Effect::Sound(Sound::StartStream),
                Effect::Rpc(Rpc::StartCommunity {
                    community_id: "c1".to_owned(),
                    attempt: 1
                })
            ]
        );
        s.apply(
            Input::Reply(Reply::StartCommunity(
                "c1".to_owned(),
                s.attempt,
                Ok("livekit:c".to_owned()),
            )),
            0.0,
        );
        assert_eq!(s.status, Status::InCall);
        assert!(s.local_speaker);
        let effects = s.apply(Input::RoomConnected, 0.0);
        assert_eq!(
            effects,
            vec![Effect::Sound(Sound::Join), Effect::SetCallMic(true)]
        );
        s.apply(Input::CallMicChanged(true), 0.0);
        let effects = s.apply(Input::EndCall, 0.0);
        assert_eq!(
            effects,
            vec![
                Effect::DespawnRoom,
                Effect::Sound(Sound::Leave),
                Effect::SetCallMic(false)
            ]
        );
        assert_eq!(s.status, Status::Disconnected);
    }

    #[test]
    fn a_listener_is_promoted_then_demoted_and_the_mic_follows() {
        let mut s = state();
        s.apply(Input::JoinCommunity("c1".to_owned()), 0.0);
        s.apply(
            Input::Reply(Reply::JoinCommunity(
                "c1".to_owned(),
                s.attempt,
                Ok("livekit:c".to_owned()),
            )),
            0.0,
        );
        let listener = Metadata {
            role: "member".to_owned(),
            ..Default::default()
        };
        s.apply(
            Input::ParticipantMetadata {
                address: me(),
                metadata: listener,
                raised_hand: false,
            },
            0.0,
        );
        let effects = s.apply(Input::RoomConnected, 0.0);
        assert_eq!(effects, vec![Effect::Sound(Sound::Join)]);
        assert!(!s.local_speaker);
        assert_eq!(s.local_role, Role::User);
        // a listener's mic never goes up
        assert!(s.apply(Input::SetMic(true), 0.0).is_empty());

        let speaker = Metadata {
            role: "member".to_owned(),
            is_speaker: true,
            ..Default::default()
        };
        let effects = s.apply(
            Input::ParticipantMetadata {
                address: me(),
                metadata: speaker,
                raised_hand: false,
            },
            0.0,
        );
        assert!(s.local_speaker);
        // promoted: the mic stays down until toggled, and the others are told so
        assert_eq!(
            effects,
            vec![Effect::Rpc(Rpc::MuteSpeaker {
                community_id: "c1".to_owned(),
                address: me(),
                muted: true
            })]
        );
        let effects = s.apply(Input::SetMic(true), 0.0);
        assert_eq!(
            effects,
            vec![
                Effect::SetCallMic(true),
                Effect::Rpc(Rpc::MuteSpeaker {
                    community_id: "c1".to_owned(),
                    address: me(),
                    muted: false
                })
            ]
        );
        s.apply(Input::CallMicChanged(true), 0.0);

        let demoted = Metadata {
            role: "member".to_owned(),
            ..Default::default()
        };
        let effects = s.apply(
            Input::ParticipantMetadata {
                address: me(),
                metadata: demoted,
                raised_hand: false,
            },
            0.0,
        );
        assert!(!s.local_speaker);
        assert_eq!(effects, vec![Effect::SetCallMic(false)]);
    }

    #[test]
    fn a_raised_hand_is_heard_by_a_moderator() {
        let mut s = state();
        s.apply(Input::StartCommunity("c1".to_owned()), 0.0);
        s.apply(
            Input::Reply(Reply::StartCommunity(
                "c1".to_owned(),
                s.attempt,
                Ok("livekit:c".to_owned()),
            )),
            0.0,
        );
        s.apply(
            Input::ParticipantMetadata {
                address: me(),
                metadata: Metadata {
                    role: "owner".to_owned(),
                    is_speaker: true,
                    ..Default::default()
                },
                raised_hand: false,
            },
            0.0,
        );
        assert_eq!(s.local_role, Role::Owner);
        s.apply(
            Input::ParticipantMetadata {
                address: addr(5),
                metadata: Metadata::default(),
                raised_hand: false,
            },
            0.0,
        );
        let effects = s.apply(
            Input::ParticipantMetadata {
                address: addr(5),
                metadata: Metadata {
                    is_requesting_to_speak: true,
                    ..Default::default()
                },
                raised_hand: true,
            },
            0.0,
        );
        assert_eq!(effects, vec![Effect::Sound(Sound::RaiseHand)]);
        let effects = s.apply(Input::PromoteSpeaker(addr(5)), 0.0);
        assert_eq!(
            effects,
            vec![Effect::Rpc(Rpc::PromoteSpeaker {
                community_id: "c1".to_owned(),
                address: addr(5)
            })]
        );
    }

    #[test]
    fn a_moderator_marks_a_speaker_muted_through_the_social_service() {
        let mut s = state();
        // outside a community stream there is no one to mute
        assert!(s.apply(Input::MuteSpeaker(addr(5), true), 0.0).is_empty());
        s.apply(Input::StartCommunity("c1".to_owned()), 0.0);
        s.apply(
            Input::Reply(Reply::StartCommunity(
                "c1".to_owned(),
                s.attempt,
                Ok("livekit:c".to_owned()),
            )),
            0.0,
        );
        for muted in [true, false] {
            assert_eq!(
                s.apply(Input::MuteSpeaker(addr(5), muted), 0.0),
                vec![Effect::Rpc(Rpc::MuteSpeaker {
                    community_id: "c1".to_owned(),
                    address: addr(5),
                    muted,
                })]
            );
        }
    }

    #[test]
    fn a_raised_hand_is_heard_by_a_listener_and_by_the_raiser() {
        let mut s = state();
        s.apply(Input::JoinCommunity("c1".to_owned()), 0.0);
        s.apply(
            Input::Reply(Reply::JoinCommunity(
                "c1".to_owned(),
                s.attempt,
                Ok("livekit:c".to_owned()),
            )),
            0.0,
        );
        s.apply(
            Input::ParticipantMetadata {
                address: me(),
                metadata: Metadata::default(),
                raised_hand: false,
            },
            0.0,
        );
        assert!(!s.local_role.is_moderator());

        // another listener's hand
        let effects = s.apply(
            Input::ParticipantMetadata {
                address: addr(5),
                metadata: Metadata {
                    is_requesting_to_speak: true,
                    ..Default::default()
                },
                raised_hand: true,
            },
            0.0,
        );
        assert_eq!(effects, vec![Effect::Sound(Sound::RaiseHand)]);

        // the user's own: the request alone plays nothing, its metadata plays the sound
        let effects = s.apply(Input::RequestToSpeak(true), 0.0);
        assert_eq!(
            effects,
            vec![Effect::Rpc(Rpc::RequestToSpeak {
                community_id: "c1".to_owned(),
                raise: true,
            })]
        );
        let effects = s.apply(
            Input::ParticipantMetadata {
                address: me(),
                metadata: Metadata {
                    is_requesting_to_speak: true,
                    ..Default::default()
                },
                raised_hand: true,
            },
            0.0,
        );
        assert_eq!(effects, vec![Effect::Sound(Sound::RaiseHand)]);
    }

    #[test]
    fn a_kick_ends_the_call_and_a_blip_does_not() {
        let mut s = state();
        s.apply(Input::JoinCommunity("c1".to_owned()), 0.0);
        s.apply(
            Input::Reply(Reply::JoinCommunity(
                "c1".to_owned(),
                s.attempt,
                Ok("livekit:c".to_owned()),
            )),
            0.0,
        );
        s.apply(Input::RoomConnected, 0.0);
        let effects = s.apply(
            Input::RoomDisconnected {
                terminal: false,
                ending: CallEnding::ConnectionLost,
            },
            0.0,
        );
        assert!(effects.is_empty());
        assert_eq!(s.status, Status::InCall);
        assert!(!s.room_connected);
        let effects = s.apply(
            Input::RoomDisconnected {
                terminal: true,
                ending: CallEnding::Removed,
            },
            0.0,
        );
        assert_eq!(
            effects,
            vec![Effect::DespawnRoom, Effect::Sound(Sound::Leave)]
        );
        assert_eq!(s.status, Status::Disconnected);
        assert_eq!(
            s.error.as_deref(),
            Some("You were removed from the stream.")
        );
        assert!(s.error_is_notice);
    }

    #[test]
    fn a_lost_connection_is_an_error_and_a_closed_room_a_notice() {
        let join = |s: &mut CallState| {
            s.apply(Input::JoinCommunity("c1".to_owned()), 0.0);
            s.apply(
                Input::Reply(Reply::JoinCommunity(
                    "c1".to_owned(),
                    s.attempt,
                    Ok("livekit:c".to_owned()),
                )),
                0.0,
            );
            s.apply(Input::RoomConnected, 0.0);
        };
        let mut s = state();
        join(&mut s);
        s.apply(
            Input::RoomDisconnected {
                terminal: true,
                ending: CallEnding::ConnectionLost,
            },
            0.0,
        );
        assert_eq!(s.error.as_deref(), Some("The call's connection was lost."));
        assert!(!s.error_is_notice);

        join(&mut s);
        s.apply(
            Input::RoomDisconnected {
                terminal: true,
                ending: CallEnding::Ended,
            },
            0.0,
        );
        assert_eq!(s.error.as_deref(), Some("The stream ended."));
        assert!(s.error_is_notice);
    }

    #[test]
    fn the_stream_ending_drops_everyone() {
        let mut s = state();
        s.apply(Input::JoinCommunity("c1".to_owned()), 0.0);
        s.apply(
            Input::Reply(Reply::JoinCommunity(
                "c1".to_owned(),
                s.attempt,
                Ok("livekit:c".to_owned()),
            )),
            0.0,
        );
        let effects = s.apply(
            Input::CommunityUpdate(CommunityVoiceUpdate {
                community_id: "c1".to_owned(),
                status: CommunityVoiceStatus::Ended,
                created_at: 0,
                ended_at: Some(1),
                positions: vec![],
                worlds: vec![],
                is_member: true,
                community_name: "c".to_owned(),
                community_image: None,
            }),
            0.0,
        );
        assert_eq!(
            effects,
            vec![
                Effect::DespawnRoom,
                Effect::Sound(Sound::Leave),
                Effect::Sound(Sound::EndStream)
            ]
        );
        assert_eq!(s.status, Status::Disconnected);
    }

    #[test]
    fn joining_a_stream_from_a_call_hangs_up_and_joins_a_second_later() {
        let mut s = state();
        ring(&mut s);
        let effects = s.apply(Input::JoinCommunity("c1".to_owned()), 10.0);
        assert_eq!(s.status, Status::Disconnected);
        assert!(effects.contains(&Effect::Rpc(Rpc::EndPrivate {
            call_id: "call-1".to_owned()
        })));
        s.apply(
            Input::Reply(Reply::EndPrivate("call-1".to_owned(), Ok(()))),
            10.1,
        );
        assert!(s.tick(10.5).is_empty());
        let effects = s.tick(11.0);
        assert_eq!(s.status, Status::StartingCall);
        assert_eq!(
            effects,
            vec![Effect::Rpc(Rpc::JoinCommunity {
                community_id: "c1".to_owned(),
                attempt: 2
            })]
        );
    }

    #[test]
    fn the_social_link_dropping_while_ringing_is_an_error_and_reconnecting_clears_it() {
        let mut s = state();
        ring(&mut s);
        let effects = s.apply(Input::SocialDisconnected, 0.0);
        assert_eq!(s.status, Status::GenericError);
        assert_eq!(effects, vec![Effect::Sound(Sound::RingStop)]);
        s.apply(Input::SocialConnected, 0.0);
        assert_eq!(s.status, Status::Disconnected);

        let mut s = state();
        s.apply(Input::JoinCommunity("c1".to_owned()), 0.0);
        s.apply(
            Input::Reply(Reply::JoinCommunity(
                "c1".to_owned(),
                s.attempt,
                Ok("livekit:c".to_owned()),
            )),
            0.0,
        );
        assert!(s.apply(Input::SocialDisconnected, 0.0).is_empty());
        assert_eq!(s.status, Status::InCall);
    }

    fn ringing_for_me(state: &mut CallState) {
        let mut requested = update("call-9", PrivateVoiceStatus::Requested);
        requested.caller = Some(format!("{:#x}", addr(3)));
        state.apply(Input::PrivateUpdate(requested), 0.0);
        assert_eq!(state.status, Status::ReceivedCall);
    }

    #[test]
    fn joining_a_stream_while_a_call_rings_refuses_it_then_joins() {
        let mut s = state();
        ringing_for_me(&mut s);
        let effects = s.apply(Input::JoinCommunity("c1".to_owned()), 10.0);
        assert_eq!(s.status, Status::RejectingCall);
        assert!(effects.contains(&Effect::Rpc(Rpc::RejectPrivate {
            call_id: "call-9".to_owned()
        })));
        s.apply(Input::Reply(Reply::RejectPrivate(Ok(()))), 10.1);
        let effects = s.tick(11.0);
        assert_eq!(s.status, Status::StartingCall);
        assert_eq!(s.community_id.as_deref(), Some("c1"));
        assert!(effects.contains(&Effect::Rpc(Rpc::JoinCommunity {
            community_id: "c1".to_owned(),
            attempt: 1
        })));
    }

    #[test]
    fn a_new_call_cancels_a_deferred_join() {
        let mut s = state();
        ring(&mut s);
        s.apply(Input::JoinCommunity("c1".to_owned()), 10.0);
        s.apply(
            Input::Reply(Reply::EndPrivate("call-1".to_owned(), Ok(()))),
            10.1,
        );
        s.apply(Input::StartPrivate(addr(4)), 10.2);
        s.apply(
            Input::Reply(Reply::StartPrivate(
                s.attempt,
                Err(VoiceRefusal::Conflict("busy".to_owned())),
            )),
            10.3,
        );
        assert!(s.tick(20.0).is_empty());
        assert_eq!(s.status, Status::Busy);

        let mut s = state();
        ring(&mut s);
        s.apply(Input::JoinCommunity("c1".to_owned()), 10.0);
        s.apply(
            Input::Reply(Reply::EndPrivate("call-1".to_owned(), Ok(()))),
            10.1,
        );
        ringing_for_me(&mut s);
        s.apply(Input::Reject, 10.3);
        s.apply(Input::Reply(Reply::RejectPrivate(Ok(()))), 10.4);
        assert!(s.tick(20.0).is_empty());
        assert_eq!(s.status, Status::Disconnected);
    }

    #[test]
    fn a_reply_to_an_abandoned_join_is_ignored() {
        let mut s = state();
        s.apply(Input::JoinCommunity("c1".to_owned()), 0.0);
        let c1 = s.attempt;
        s.apply(Input::EndCall, 0.0);
        s.apply(Input::JoinCommunity("c2".to_owned()), 0.0);
        let effects = s.apply(
            Input::Reply(Reply::JoinCommunity(
                "c1".to_owned(),
                c1,
                Ok("livekit:c1".to_owned()),
            )),
            0.0,
        );
        assert!(effects.is_empty());
        assert_eq!(s.status, Status::StartingCall);
        assert_eq!(s.community_id.as_deref(), Some("c2"));
        let effects = s.apply(
            Input::Reply(Reply::JoinCommunity(
                "c2".to_owned(),
                s.attempt,
                Ok("livekit:c2".to_owned()),
            )),
            0.0,
        );
        assert_eq!(effects, vec![Effect::SpawnRoom("livekit:c2".to_owned())]);
    }

    #[test]
    fn a_stream_started_after_its_creator_left_is_ended() {
        let mut s = state();
        s.apply(Input::StartCommunity("c1".to_owned()), 0.0);
        let first = s.attempt;
        s.apply(Input::EndCall, 0.0);
        let effects = s.apply(
            Input::Reply(Reply::StartCommunity(
                "c1".to_owned(),
                first,
                Ok("livekit:c1".to_owned()),
            )),
            0.0,
        );
        assert_eq!(
            effects,
            vec![Effect::Rpc(Rpc::EndCommunity {
                community_id: "c1".to_owned()
            })]
        );
        assert_eq!(s.status, Status::Disconnected);

        // started again before the first reply: the stream the user is in again stays
        let mut s = state();
        s.apply(Input::StartCommunity("c1".to_owned()), 0.0);
        let first = s.attempt;
        s.apply(Input::EndCall, 0.0);
        s.apply(Input::StartCommunity("c1".to_owned()), 0.0);
        let effects = s.apply(
            Input::Reply(Reply::StartCommunity(
                "c1".to_owned(),
                first,
                Ok("livekit:c1".to_owned()),
            )),
            0.0,
        );
        assert!(effects.is_empty());
        assert_eq!(s.status, Status::StartingCall);
    }

    #[test]
    fn ending_an_abandoned_stream_leaves_the_one_the_user_moved_to() {
        let mut s = state();
        s.apply(Input::StartCommunity("c1".to_owned()), 0.0);
        let first = s.attempt;
        s.apply(Input::EndCall, 0.0);
        s.apply(Input::JoinCommunity("c2".to_owned()), 0.0);
        let second = s.attempt;
        let effects = s.apply(
            Input::Reply(Reply::StartCommunity(
                "c1".to_owned(),
                first,
                Ok("livekit:c1".to_owned()),
            )),
            0.0,
        );
        assert_eq!(
            effects,
            vec![Effect::Rpc(Rpc::EndCommunity {
                community_id: "c1".to_owned()
            })]
        );
        s.apply(
            Input::Reply(Reply::JoinCommunity(
                "c2".to_owned(),
                second,
                Ok("livekit:c2".to_owned()),
            )),
            0.0,
        );
        assert_eq!(s.status, Status::InCall);

        let effects = s.apply(
            Input::Reply(Reply::EndCommunity("c1".to_owned(), Ok(()))),
            0.0,
        );
        assert!(effects.is_empty());
        assert_eq!(s.status, Status::InCall);
        assert_eq!(s.community_id.as_deref(), Some("c2"));

        let effects = s.apply(
            Input::Reply(Reply::EndCommunity("c2".to_owned(), Ok(()))),
            0.0,
        );
        assert!(effects.contains(&Effect::Sound(Sound::EndStream)));
        assert_eq!(s.status, Status::Disconnected);
    }

    #[test]
    fn a_redial_keeps_the_mic_the_user_chose() {
        let mut s = state();
        ring(&mut s);
        let mut accepted = update("call-1", PrivateVoiceStatus::Accepted);
        accepted.connection_url = Some("livekit:p".to_owned());
        s.apply(Input::PrivateUpdate(accepted), 0.0);
        let effects = s.apply(Input::RoomConnected, 0.0);
        assert!(effects.contains(&Effect::SetCallMic(true)));
        s.apply(Input::CallMicChanged(true), 0.0);
        assert_eq!(
            s.apply(Input::SetMic(false), 0.0),
            vec![Effect::SetCallMic(false)]
        );
        s.apply(Input::CallMicChanged(false), 0.0);
        let blip = Input::RoomDisconnected {
            terminal: false,
            ending: CallEnding::ConnectionLost,
        };
        s.apply(blip.clone(), 0.0);
        assert_eq!(
            s.apply(Input::RoomConnected, 0.0),
            vec![Effect::Sound(Sound::Join)]
        );

        s.apply(Input::SetMic(true), 0.0);
        s.apply(blip, 0.0);
        assert!(s
            .apply(Input::RoomConnected, 0.0)
            .contains(&Effect::SetCallMic(true)));
    }

    #[test]
    fn a_promoted_listener_stays_muted_across_a_redial() {
        let mut s = state();
        s.apply(Input::JoinCommunity("c1".to_owned()), 0.0);
        s.apply(
            Input::Reply(Reply::JoinCommunity(
                "c1".to_owned(),
                s.attempt,
                Ok("livekit:c".to_owned()),
            )),
            0.0,
        );
        s.apply(Input::RoomConnected, 0.0);
        s.apply(
            Input::ParticipantMetadata {
                address: me(),
                metadata: Metadata {
                    is_speaker: true,
                    ..Default::default()
                },
                raised_hand: false,
            },
            0.0,
        );
        assert!(s.local_speaker);
        s.apply(
            Input::RoomDisconnected {
                terminal: false,
                ending: CallEnding::ConnectionLost,
            },
            0.0,
        );
        assert_eq!(
            s.apply(Input::RoomConnected, 0.0),
            vec![Effect::Sound(Sound::Join)]
        );
    }

    /// A community speaker in the room with the mic up.
    fn speaking(s: &mut CallState) {
        s.apply(Input::JoinCommunity("c1".to_owned()), 0.0);
        s.apply(
            Input::Reply(Reply::JoinCommunity(
                "c1".to_owned(),
                s.attempt,
                Ok("livekit:c".to_owned()),
            )),
            0.0,
        );
        s.apply(own_metadata(true, false), 0.0);
        s.apply(Input::RoomConnected, 0.0);
        s.apply(Input::CallMicChanged(true), 0.0);
        assert!(s.local_speaker && s.mic_enabled);
    }

    fn own_metadata(is_speaker: bool, muted: bool) -> Input {
        Input::ParticipantMetadata {
            address: me(),
            metadata: Metadata {
                role: "member".to_owned(),
                is_speaker,
                muted,
                ..Default::default()
            },
            raised_hand: false,
        }
    }

    #[test]
    fn a_moderator_mute_takes_the_speakers_mic_down_until_raised_again() {
        let mut s = state();
        speaking(&mut s);
        let effects = s.apply(own_metadata(true, true), 0.0);
        assert_eq!(effects, vec![Effect::SetCallMic(false)]);
        assert!(s.local_muted && s.local_speaker);
        s.apply(Input::CallMicChanged(false), 0.0);
        // a re-dial keeps it down
        s.apply(
            Input::RoomDisconnected {
                terminal: false,
                ending: CallEnding::ConnectionLost,
            },
            0.0,
        );
        assert_eq!(
            s.apply(Input::RoomConnected, 0.0),
            vec![Effect::Sound(Sound::Join)]
        );
        // the speaker may raise it again, and tells the room
        assert_eq!(
            s.apply(Input::SetMic(true), 0.0),
            vec![
                Effect::SetCallMic(true),
                Effect::Rpc(Rpc::MuteSpeaker {
                    community_id: "c1".to_owned(),
                    address: me(),
                    muted: false
                })
            ]
        );
        s.apply(Input::CallMicChanged(true), 0.0);
        assert!(s.apply(own_metadata(true, false), 0.0).is_empty());
        assert!(!s.local_muted);
    }

    #[test]
    fn first_connect_respects_a_community_speaker_already_muted_in_room_metadata() {
        let mut s = state();
        s.apply(Input::JoinCommunity("c1".to_owned()), 0.0);
        s.apply(
            Input::Reply(Reply::JoinCommunity(
                "c1".to_owned(),
                s.attempt,
                Ok("livekit:c".to_owned()),
            )),
            0.0,
        );
        s.apply(own_metadata(true, true), 0.0);
        assert!(!s
            .apply(Input::RoomConnected, 0.0)
            .contains(&Effect::SetCallMic(true)));
    }

    #[test]
    fn a_late_mute_echo_can_clear_before_the_unmute_deadline() {
        let mut s = state();
        speaking(&mut s);
        s.apply(Input::SetMic(false), 0.0);
        s.apply(Input::SetMic(true), 1.0);
        assert!(s.apply(own_metadata(true, true), 1.1).is_empty());
        assert!(s.tick(2.99).is_empty());
        assert!(s.apply(own_metadata(true, false), 2.99).is_empty());
        assert!(s.tick(3.0).is_empty());
        assert!(s.mic_wanted);
        assert_eq!(
            s.apply(own_metadata(true, true), 3.1),
            vec![Effect::SetCallMic(false)]
        );
    }

    #[test]
    fn a_persistent_mute_lowers_the_mic_even_if_the_unmute_never_echoes() {
        let mut s = state();
        speaking(&mut s);
        s.apply(own_metadata(true, true), 0.0);
        s.apply(Input::CallMicChanged(false), 0.0);
        s.apply(Input::SetMic(true), 1.0);
        // A duplicate raise cannot extend the window, even before the audio system runs.
        s.apply(Input::SetMic(true), 2.9);
        assert!(s.tick(2.99).is_empty());
        assert_eq!(s.tick(3.0), vec![Effect::SetCallMic(false)]);
        assert!(!s.mic_wanted);
        assert!(s.tick(4.0).is_empty());
    }

    #[test]
    fn a_moderator_mute_after_the_deadline_lowers_a_queued_raise_without_a_tick() {
        let mut s = state();
        speaking(&mut s);
        s.apply(Input::SetMic(false), 0.0);
        s.apply(Input::CallMicChanged(false), 0.0);
        s.apply(Input::SetMic(true), 1.0);
        assert_eq!(
            s.apply(own_metadata(true, true), 3.0),
            vec![Effect::SetCallMic(false)]
        );
        assert!(!s.mic_wanted);
    }

    #[test]
    fn a_mute_during_the_window_survives_a_redial() {
        let mut s = state();
        speaking(&mut s);
        s.apply(Input::SetMic(false), 0.0);
        s.apply(Input::SetMic(true), 1.0);
        assert!(s.apply(own_metadata(true, true), 1.5).is_empty());
        s.apply(
            Input::RoomDisconnected {
                terminal: false,
                ending: CallEnding::ConnectionLost,
            },
            2.0,
        );
        assert_eq!(s.tick(3.0), vec![Effect::SetCallMic(false)]);
        assert!(!s
            .apply(Input::RoomConnected, 4.0)
            .contains(&Effect::SetCallMic(true)));
    }

    #[test]
    fn a_demotion_during_the_window_lowers_the_mic_immediately() {
        let mut s = state();
        speaking(&mut s);
        s.apply(Input::SetMic(false), 0.0);
        s.apply(Input::SetMic(true), 1.0);
        assert_eq!(
            s.apply(own_metadata(false, true), 1.5),
            vec![Effect::SetCallMic(false)]
        );
        assert!(s.tick(3.0).is_empty());
        assert!(!s.mic_wanted);
    }

    /// Two changes of one frame arrive one after the other with the metadata each set.
    #[test]
    fn a_moderator_mute_and_the_unmute_after_it_are_both_seen() {
        let mut s = state();
        speaking(&mut s);
        assert_eq!(
            s.apply(own_metadata(true, true), 0.0),
            vec![Effect::SetCallMic(false)]
        );
        assert!(s.apply(own_metadata(true, false), 0.0).is_empty());
        assert!(!s.local_muted && !s.mic_wanted);
    }

    /// Muting oneself through the moderator's action is the mic toggle.
    #[test]
    fn a_moderator_muting_itself_takes_its_own_mic_down() {
        let mut s = state();
        speaking(&mut s);
        let effects = s.apply(Input::MuteSpeaker(me(), true), 0.0);
        assert_eq!(effects.first(), Some(&Effect::SetCallMic(false)));
        s.apply(Input::CallMicChanged(false), 0.0);
        assert!(s.apply(own_metadata(true, true), 0.0).is_empty());
        assert!(!s.mic_wanted);
    }

    #[test]
    fn a_muted_flag_does_not_touch_a_private_call() {
        let mut s = state();
        ring(&mut s);
        let mut accepted = update("call-1", PrivateVoiceStatus::Accepted);
        accepted.connection_url = Some("livekit:p".to_owned());
        s.apply(Input::PrivateUpdate(accepted), 0.0);
        s.apply(Input::RoomConnected, 0.0);
        s.apply(Input::CallMicChanged(true), 0.0);
        assert!(s.apply(own_metadata(false, true), 0.0).is_empty());
    }

    #[test]
    fn a_promotion_tells_the_server_the_mic_is_down_once() {
        let mut s = state();
        s.apply(Input::JoinCommunity("c1".to_owned()), 0.0);
        s.apply(
            Input::Reply(Reply::JoinCommunity(
                "c1".to_owned(),
                s.attempt,
                Ok("livekit:c".to_owned()),
            )),
            0.0,
        );
        s.apply(Input::RoomConnected, 0.0);
        let metadata = |is_speaker, muted| Input::ParticipantMetadata {
            address: me(),
            metadata: Metadata {
                is_speaker,
                muted,
                ..Default::default()
            },
            raised_hand: false,
        };
        let muted = |muted| {
            Effect::Rpc(Rpc::MuteSpeaker {
                community_id: "c1".to_owned(),
                address: me(),
                muted,
            })
        };
        // the join stamped `muted: false`
        assert!(s.apply(metadata(false, false), 0.0).is_empty());
        assert_eq!(s.apply(metadata(true, false), 0.0), vec![muted(true)]);
        // the server's patch, a later update and a re-dial send nothing more
        assert!(s.apply(metadata(true, true), 0.0).is_empty());
        assert!(s.apply(metadata(true, false), 0.0).is_empty());
        s.apply(
            Input::RoomDisconnected {
                terminal: false,
                ending: CallEnding::ConnectionLost,
            },
            0.0,
        );
        assert_eq!(
            s.apply(Input::RoomConnected, 0.0),
            vec![Effect::Sound(Sound::Join)]
        );
        assert!(s.apply(metadata(true, true), 0.0).is_empty());
        // toggles still report as today
        assert_eq!(
            s.apply(Input::SetMic(true), 0.0),
            vec![Effect::SetCallMic(true), muted(false)]
        );
        s.apply(Input::CallMicChanged(true), 0.0);
        // demotion only drops the mic
        assert_eq!(
            s.apply(metadata(false, false), 0.0),
            vec![Effect::SetCallMic(false)]
        );
        s.apply(Input::CallMicChanged(false), 0.0);
        // a speaker already shown muted is not told again
        assert!(s.apply(metadata(true, true), 0.0).is_empty());
    }

    #[test]
    fn signing_out_ends_the_call() {
        let mut s = state();
        ring(&mut s);
        let mut accepted = update("call-1", PrivateVoiceStatus::Accepted);
        accepted.connection_url = Some("livekit:p".to_owned());
        s.apply(Input::PrivateUpdate(accepted), 0.0);
        s.apply(Input::RoomConnected, 0.0);
        s.apply(Input::CallMicChanged(true), 0.0);
        let effects = s.apply(Input::SignedOut, 0.0);
        assert_eq!(
            effects,
            vec![
                Effect::Rpc(Rpc::EndPrivate {
                    call_id: "call-1".to_owned()
                }),
                Effect::DespawnRoom,
                Effect::Sound(Sound::Leave),
                Effect::SetCallMic(false)
            ]
        );
        assert_eq!(s.status, Status::Disconnected);

        let mut s = state();
        s.apply(Input::JoinCommunity("c1".to_owned()), 0.0);
        s.apply(
            Input::Reply(Reply::JoinCommunity(
                "c1".to_owned(),
                s.attempt,
                Ok("livekit:c".to_owned()),
            )),
            0.0,
        );
        let effects = s.apply(Input::SignedOut, 0.0);
        assert_eq!(
            effects,
            vec![Effect::DespawnRoom, Effect::Sound(Sound::Leave)]
        );
        assert_eq!(s.status, Status::Disconnected);
    }

    #[test]
    fn a_call_left_ringing_when_the_link_dropped_is_ended_on_reconnect() {
        let mut s = state();
        ring(&mut s);
        s.apply(Input::SocialDisconnected, 0.0);
        assert_eq!(s.status, Status::GenericError);
        let effects = s.apply(Input::SocialConnected, 0.0);
        assert_eq!(
            effects,
            vec![Effect::Rpc(Rpc::EndPrivate {
                call_id: "call-1".to_owned()
            })]
        );
        assert_eq!(s.status, Status::Disconnected);
        assert!(s.apply(Input::SocialConnected, 0.0).is_empty());

        let mut s = state();
        ringing_for_me(&mut s);
        s.apply(Input::SocialDisconnected, 0.0);
        assert_eq!(
            s.apply(Input::SocialConnected, 0.0),
            vec![Effect::Rpc(Rpc::RejectPrivate {
                call_id: "call-9".to_owned()
            })]
        );
        let mut requested = update("call-9", PrivateVoiceStatus::Requested);
        requested.caller = Some(format!("{:#x}", addr(3)));
        assert!(s.apply(Input::PrivateUpdate(requested), 0.0).is_empty());
        assert_eq!(s.status, Status::Disconnected);
        assert!(s
            .apply(Input::Reply(Reply::RejectPrivate(Ok(()))), 0.0)
            .is_empty());
        assert_eq!(s.status, Status::Disconnected);
        ringing_for_me(&mut s);
    }

    #[test]
    fn hanging_up_while_the_social_link_is_down_ends_the_call_here_at_once() {
        let mut s = state();
        ring(&mut s);
        s.apply(
            Input::PrivateUpdate(PrivateVoiceUpdate {
                connection_url: Some("livekit:wss://x".to_owned()),
                ..update("call-1", PrivateVoiceStatus::Accepted)
            }),
            0.0,
        );
        assert_eq!(s.status, Status::InCall);
        s.apply(Input::SocialDisconnected, 0.0);
        assert_eq!(s.status, Status::InCall);
        let effects = s.apply(Input::EndCall, 0.0);
        assert!(effects.contains(&Effect::Rpc(Rpc::EndPrivate {
            call_id: "call-1".to_owned()
        })));
        assert_eq!(s.status, Status::Disconnected);
        let effects = s.apply(Input::StartPrivate(addr(4)), 0.0);
        assert_eq!(
            effects,
            vec![Effect::Rpc(Rpc::StartPrivate {
                callee: addr(4),
                attempt: 2
            })]
        );
    }

    #[test]
    fn a_start_given_up_on_is_ended_when_its_reply_comes() {
        let mut s = state();
        s.apply(Input::StartPrivate(addr(2)), 0.0);
        let attempt = s.attempt;
        s.apply(Input::SocialDisconnected, 0.0);
        assert_eq!(s.status, Status::GenericError);
        // the start went out again on reconnect: its call rings the callee with nobody in it
        let effects = s.apply(
            Input::Reply(Reply::StartPrivate(attempt, Ok("lost".to_owned()))),
            0.0,
        );
        assert_eq!(
            effects,
            vec![Effect::Rpc(Rpc::EndPrivate {
                call_id: "lost".to_owned()
            })]
        );
        assert_eq!(s.status, Status::GenericError);
        assert_eq!(s.call_id, None);

        // an older start's reply never names the call being started now
        s.apply(Input::StartPrivate(addr(3)), 0.0);
        let effects = s.apply(
            Input::Reply(Reply::StartPrivate(attempt, Ok("older".to_owned()))),
            0.0,
        );
        assert_eq!(
            effects,
            vec![Effect::Rpc(Rpc::EndPrivate {
                call_id: "older".to_owned()
            })]
        );
        assert_eq!(s.status, Status::StartingCall);
        assert_eq!(s.call_id, None);
    }

    #[test]
    fn a_late_accept_for_a_call_hung_up_since_is_ignored() {
        let mut s = state();
        let incoming = |call_id: &str| {
            let mut requested = update(call_id, PrivateVoiceStatus::Requested);
            requested.caller = Some(format!("{:#x}", addr(3)));
            Input::PrivateUpdate(requested)
        };
        s.apply(incoming("call-a"), 0.0);
        s.apply(Input::Accept, 0.0);
        s.apply(Input::EndCall, 0.0);
        assert_eq!(s.status, Status::Disconnected);
        s.apply(incoming("call-b"), 0.0);
        s.apply(Input::Accept, 0.0);

        let effects = s.apply(
            Input::Reply(Reply::AcceptPrivate(
                "call-a".to_owned(),
                Err(VoiceRefusal::Internal("gone".to_owned())),
            )),
            0.0,
        );
        assert!(effects.is_empty());
        let effects = s.apply(
            Input::Reply(Reply::AcceptPrivate(
                "call-a".to_owned(),
                Ok("livekit:a".to_owned()),
            )),
            0.0,
        );
        assert!(effects.is_empty());
        assert_eq!(s.status, Status::StartingCall);

        let effects = s.apply(
            Input::Reply(Reply::AcceptPrivate(
                "call-b".to_owned(),
                Ok("livekit:b".to_owned()),
            )),
            0.0,
        );
        assert_eq!(s.status, Status::InCall);
        assert_eq!(effects, vec![Effect::SpawnRoom("livekit:b".to_owned())]);
    }

    #[test]
    fn a_repeated_click_does_not_start_over() {
        let mut s = state();
        s.apply(Input::StartPrivate(addr(2)), 0.0);
        assert!(s.apply(Input::StartPrivate(addr(2)), 0.0).is_empty());
        assert_eq!(s.status, Status::StartingCall);
        assert_eq!(s.error, None);
        s.apply(
            Input::Reply(Reply::StartPrivate(s.attempt, Ok("call-1".to_owned()))),
            0.0,
        );
        assert!(s.apply(Input::StartPrivate(addr(2)), 0.0).is_empty());
        assert_eq!(s.status, Status::StartedCall);
        assert_eq!(s.error, None);

        let mut s = state();
        s.apply(Input::JoinCommunity("c1".to_owned()), 0.0);
        let attempt = s.attempt;
        assert!(s
            .apply(Input::JoinCommunity("c1".to_owned()), 0.0)
            .is_empty());
        assert_eq!(s.attempt, attempt);
        s.apply(
            Input::Reply(Reply::JoinCommunity(
                "c1".to_owned(),
                attempt,
                Ok("livekit:c1".to_owned()),
            )),
            0.0,
        );
        assert!(s
            .apply(Input::JoinCommunity("c1".to_owned()), 0.0)
            .is_empty());
        assert!(s
            .apply(Input::StartCommunity("c1".to_owned()), 0.0)
            .is_empty());
        assert_eq!(s.status, Status::InCall);

        // a second click while the hang-up before the join runs keeps that join's delay
        let mut s = state();
        ring(&mut s);
        s.apply(Input::JoinCommunity("c1".to_owned()), 10.0);
        assert!(s
            .apply(Input::JoinCommunity("c1".to_owned()), 10.2)
            .is_empty());
        assert_eq!(s.status, Status::Disconnected);
        assert!(s.tick(10.5).is_empty());
        assert!(!s.tick(11.1).is_empty());
        assert_eq!(s.status, Status::StartingCall);
        assert_eq!(s.community_id.as_deref(), Some("c1"));
    }

    #[test]
    fn metadata_parses_the_gatekeeper_shape_and_tolerates_gaps() {
        let md = Metadata::parse(
            r#"{"role":"Moderator","isSpeaker":true,"muted":false,"name":"Foo","hasClaimedName":true,"profilePictureUrl":"p","isRequestingToSpeak":true}"#,
        );
        assert_eq!(Role::parse(&md.role), Role::Moderator);
        assert!(md.is_speaker && md.is_requesting_to_speak && md.has_claimed_name);
        assert_eq!(md.name, "Foo");
        let md = Metadata::parse(r#"{"role":"none"}"#);
        assert_eq!(
            md,
            Metadata {
                role: "none".to_owned(),
                ..Default::default()
            }
        );
        assert_eq!(Metadata::parse("not json"), Metadata::default());
        assert_eq!(Metadata::parse(""), Metadata::default());
    }
}
