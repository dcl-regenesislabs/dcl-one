function log(...args) {
    console.log("[livekit]", ...args)
}
function warn(...args) {
    console.warn("[livekit]", ...args)
}
function error(...args) {
    console.error("[livekit]", ...args)
}

var audioContext = null;
var microphonePermission = "denied";
var reportMicrophoneDevices = () => {};
// numbers each listing, so one that resolves after a newer one is dropped
var microphoneListing = 0;
// a listing has shown the inputs' ids, which the browser hides without permission
var microphoneIdsShown = false;
var reportTrackInput = () => {};
// local audio tracks the engine stopped: never switched, so never captured from again
const stoppedTracks = new WeakSet();
const roomPlayback = new WeakMap();
// Stream and transmitter audio elements whose play() the browser refused, with their room.
const refusedStreams = new Map();
const warnedRooms = new WeakSet();
var gestureListenerArmed = false;

// The events that can carry user activation: a touch or pen grants it on release, a mouse on
// press, a key on press (Escape excepted).
const GESTURE_EVENTS = ["pointerdown", "pointerup", "touchend", "keydown", "click"];

/**
 * Plays a stream's audio element (`TrackSubscribed`). A refusal by the autoplay policy is
 * retried on every later gesture until it plays, as the media host does for scene media
 * (`crates/media/src/html/host.rs`). The voice rigs' elements stay muted and are not played
 * here: their sound goes through the panner and gain graph.
 * @param {livekit.Room} room
 * @param {livekit.RemoteAudioTrack} track
 */
function play_stream_audio(room, track) {
    const element = track.audioElement;
    if (!element || !roomPlayback.get(room)?.has(track)) return;
    Promise.resolve()
        .then(() => element.play())
        .then(
            () => {
                if (refusedStreams.delete(track)) {
                    log(`Stream audio ${track.sid} started.`);
                    update_gesture_listener();
                }
            },
            (err) => {
                // a room dropped or a track rebuilt meanwhile is not retried
                const current = roomPlayback.get(room)?.has(track) && track.audioElement === element;
                if (current && err?.name === "NotAllowedError") {
                    if (!warnedRooms.has(room)) {
                        warnedRooms.add(room);
                        warn(`Audio playback blocked in room ${room.name}; retrying on the next user gesture.`);
                    }
                    refusedStreams.set(track, room);
                } else {
                    refusedStreams.delete(track);
                }
                update_gesture_listener();
            },
        );
}

function forget_refused_stream(track) {
    if (refusedStreams.delete(track)) update_gesture_listener();
}

/**
 * The AudioContext of the nearby voice rigs. While it is not running (created before a user
 * gesture, or suspended by the browser later) every gesture tries to resume it.
 */
function shared_audio_context() {
    if (!audioContext) {
        audioContext = new (window.AudioContext || window.webkitAudioContext)();
        audioContext.addEventListener?.("statechange", update_gesture_listener);
    }
    update_gesture_listener();
    return audioContext;
}

function audio_context_waiting() {
    return !!audioContext && audioContext.state !== "running" && audioContext.state !== "closed";
}

function on_gesture() {
    for (const [track, room] of refusedStreams) {
        if (roomPlayback.get(room)?.has(track)) {
            play_stream_audio(room, track);
        } else {
            refusedStreams.delete(track);
        }
    }
    if (audio_context_waiting()) {
        audioContext.resume().then(update_gesture_listener, (err) => warn("Could not resume the audio context:", err));
    }
    update_gesture_listener();
}

/** Keeps one page gesture listener registered while any audio waits for user activation. */
function update_gesture_listener() {
    if (typeof document === "undefined") return;
    const wanted = refusedStreams.size > 0 || audio_context_waiting();
    if (wanted === gestureListenerArmed) return;
    gestureListenerArmed = wanted;
    for (const event of GESTURE_EVENTS) {
        if (wanted) {
            document.addEventListener(event, on_gesture, true);
        } else {
            document.removeEventListener(event, on_gesture, true);
        }
    }
}

/**
 * @param {function} on_change called with the permission state now and whenever it changes
 */
export function setupMicrophonePermission(on_change) {
    navigator.permissions.query({ name: "microphone" }).then((permissionState) => {
        microphonePermission = permissionState.state;
        on_change(microphonePermission);
        // the watch may have skipped an empty list before the state was known
        reportMicrophoneDevices();

        permissionState.onchange = () => {
            microphonePermission = permissionState.state;
            on_change(microphonePermission);
            // a grant reveals the devices' ids and labels
            reportMicrophoneDevices();
        };
    }).catch((err) => warn("querying the microphone permission failed", err));
}

/**
 * Tests if the browser can accept requests for microphone streams
 * @returns boolean
 */
export function is_microphone_available() {
    return !!(navigator.mediaDevices && navigator.mediaDevices.getUserMedia);
}

/**
 * Requests current microphone permission state
 * @returns "granted" | "prompt" | "denied"
 */
export function microphonePermissionState() {
    return microphonePermission;
}

/**
 * Prompts for microphone permission and stops the stream it opens, so the prompt leaves no
 * capture running
 */
export function promptMicrophonePermission() {
    if (navigator.mediaDevices && navigator.mediaDevices.getUserMedia) {
        Promise.resolve()
            .then(() => navigator.mediaDevices.getUserMedia({ audio: true }))
            .then(
                (stream) => {
                    stream.getTracks().forEach((track) => track.stop());
                    reportMicrophoneDevices();
                },
                (err) => warn("microphone permission prompt failed", err),
            );
    }
}

/**
 * Reports the audio inputs now and whenever they change. The browser's "default" and
 * "communications" entries are aliases of real inputs and are left out. Without microphone
 * permission the browser hides the inputs' ids, and nothing is reported.
 * @param {function} on_change called with an array of { id, label }
 */
export function watchMicrophoneDevices(on_change) {
    if (!(navigator.mediaDevices && navigator.mediaDevices.enumerateDevices)) {
        return;
    }
    reportMicrophoneDevices = () => {
        const listing = ++microphoneListing;
        navigator.mediaDevices
            .enumerateDevices()
            .then((devices) => {
                if (listing !== microphoneListing) {
                    return;
                }
                const audio = devices.filter((device) => device.kind === "audioinput");
                // hidden ids, or a list that may be empty only for want of permission
                if (audio.some((device) => !device.deviceId)) {
                    return;
                }
                if (audio.length > 0) {
                    microphoneIdsShown = true;
                } else if (microphonePermission !== "granted" && !microphoneIdsShown) {
                    return;
                }
                const inputs = audio.filter(
                    (device) =>
                        device.deviceId !== "default" &&
                        device.deviceId !== "communications"
                );
                on_change(inputs.map((device) => ({ id: device.deviceId, label: device.label })));
            })
            .catch((err) => warn("listing microphones failed", err));
    };
    navigator.mediaDevices.addEventListener("devicechange", reportMicrophoneDevices);
    reportMicrophoneDevices();
}

/**
 * 
 * @param {string} url
 * @param {string} token
 * @param {livekit.RoomOptions} room_options 
 * @param {livekit.RoomConnectOptions} room_connect_options 
 * @param {function} handler 
 * @returns livekit.Room
 */
export async function room_connect(url, token, room_options, room_connect_options, handler) {
    // The page supplies the only audio graph. SDK Web Audio mixing would bypass its gain.
    const room = new LivekitClient.Room({ ...room_options, webAudioMix: false });
    const tracks = new Set();
    roomPlayback.set(room, tracks);
    set_room_event_handler(room, handler, tracks);

    try {
        await room.connect(url, token, room_connect_options);
    } catch (err) {
        release_room_playback(room);
        throw err;
    }

    return room;
}

/**
 * 
 * @param {livekit.Room} room
 */
export async function room_close(room) {
    await room.disconnect();
}

/**
 * Releases a room the engine dropped: its event handler is gone.
 * @param {livekit.Room} room
 */
export function room_drop(room) {
    // A connect may finish after its engine owner has gone. No later Close command
    // is guaranteed, so releasing the page handle must also close the SDK session.
    if (release_room_playback(room)) {
        void room.disconnect().catch(() => {});
    }
}

function release_room_playback(room) {
    const tracks = roomPlayback.get(room);
    if (tracks === null) return false;
    roomPlayback.set(room, null);
    // Disconnect may emit unsubscribe events after the Rust event closure is gone.
    room.removeAllListeners();
    tracks?.forEach(drop_track_playback);
    tracks?.clear();
    return true;
}

/**
 * 
 * @param {livekit.Room} room
 * @returns string
 */
export function room_name(room) {
    return room.name
}

/**
 *
 * @param {livekit.Room} room
 * @returns string
 */
export function room_metadata(room) {
    return room.metadata ?? ''
}

/**
 * 
 * @param {livekit.Room} room
 * @returns livekit.LocalParticipant
 */
export function room_local_participant(room) {
    return room.localParticipant;
}

/**
 * 
 * @param {livekit.Room} room 
 * @param {function} handler 
 */
function set_room_event_handler(room, handler, tracks) {
    room.on(LivekitClient.RoomEvent.Connected, () => {
        const participants_with_tracks = Array
            .from(room.remoteParticipants.values())
            .filter(remote_participant => room.localParticipant.sid != remote_participant.sid)
            .map(remote_participant => {
                return {
                    participant: remote_participant,
                    tracks: Array.from(remote_participant.trackPublications.values())
                };
            });
        handler({
            type: 'connected',
            participants_with_tracks
        })
    });
    room.on(LivekitClient.RoomEvent.Disconnected, (disconnectReason) => {
        handler({
            type: 'disconnected',
            disconnectReason
        })
    });
    room.on(LivekitClient.RoomEvent.ConnectionStateChanged, (state) => {
        handler({
            type: 'connectionStateChanged',
            state: state
        })
    });
    room.on(LivekitClient.RoomEvent.ConnectionQualityChanged, (connection_quality, participant) => {
        handler({
            type: 'connectionQualityChanged',
            connection_quality,
            participant
        })
    });
    room.on(
        LivekitClient.RoomEvent.DataReceived,
        (payload, participant, kind, topic, _encryptionType, participantIdentity) => {
            handler({
                type: 'dataReceived',
                payload,
                participant,
                participantIdentity,
                kind,
                topic
            })
        }
    );
    room.on(
        LivekitClient.RoomEvent.ParticipantConnected,
        (remote_participant) => {
            handler({
                type: 'participantConnected',
                participant: remote_participant,
            })
        }
    );
    room.on(
        LivekitClient.RoomEvent.ParticipantDisconnected,
        (remote_participant) => {
            handler({
                type: 'participantDisconnected',
                participant: remote_participant,
            })
        }
    );
    room.on(
        LivekitClient.RoomEvent.ParticipantMetadataChanged,
        (prev_metadata, participant) => {
            handler({
                type: 'participantMetadataChanged',
                participant,
                old_metadata: prev_metadata,
                metadata: participant.metadata
            })
        }
    );
    room.on(
        LivekitClient.RoomEvent.RoomMetadataChanged,
        (metadata) => {
            handler({
                type: 'roomMetadataChanged',
                metadata: metadata ?? ''
            })
        }
    );
    room.on(
        LivekitClient.RoomEvent.TrackPublished,
        (remote_track_publication, remote_participant) => {
            handler({
                type: 'trackPublished',
                publication: remote_track_publication,
                participant: remote_participant
            })
        }
    );
    room.on(
        LivekitClient.RoomEvent.TrackUnpublished,
        (remote_track_publication, remote_participant) => {
            handler({
                type: 'trackUnpublished',
                publication: remote_track_publication,
                participant: remote_participant
            })
        }
    );
    room.on(
        LivekitClient.RoomEvent.TrackSubscribed,
        (remote_track, remote_track_publication, remote_participant) => {
            log(`Subscribed to track ${remote_track.sid} of ${remote_participant.sid} (${remote_participant.identity}).`);

            if (tracks.has(remote_track)) {
                error(`Rebuilding playback of ${remote_track.sid} for ${remote_participant.sid} (${remote_participant.identity}).`);
                drop_track_playback(remote_track);
            }
            tracks.add(remote_track);
            if (remote_track.kind === "audio") {
                if (remote_participant.identity.endsWith("-streamer") || remote_participant.identity.startsWith("stream:") || remote_participant.identity.startsWith("presentation-bot:")) {
                    const audioElement = remote_track.attach();
                    audioElement.volume = 0;
                    remote_track.audioElement = audioElement;
                    play_stream_audio(room, remote_track);
                } else {
                    track_rig_new(remote_track);
                }
            } else if (remote_track.kind == "video") {
                const videoElement = remote_track.attach();
                remote_track.videoElement = videoElement;
            }

            handler({
                type: 'trackSubscribed',
                track: remote_track,
                publication: remote_track_publication,
                participant: remote_participant
            })
        }
    );
    room.on(
        LivekitClient.RoomEvent.TrackUnsubscribed,
        // Note: The browser livekit docs say that the first parameter is a Livekit.Track,
        // not a Livekit.RemoteTrack, verify if there is ever an event with a local
        // track
        (remote_track, remote_track_publication, remote_participant) => {
            log(`Unsubscribed to track ${remote_track.sid} of ${remote_participant.sid} (${remote_participant.identity}).`);
            tracks.delete(remote_track);
            drop_track_playback(remote_track);

            handler({
                type: 'trackUnsubscribed',
                track: remote_track,
                publication: remote_track_publication,
                participant: remote_participant
            })
        }
    );
    room.on(
        LivekitClient.RoomEvent.ActiveSpeakersChanged,
        (speakers) => {
            handler({
                type: 'activeSpeakersChanged',
                speakers,
            })
        }
    );
}

/**
 * 
 * @param {livekit.Participant} participant
 * @returns bool
 */
export async function participant_is_local(participant) {
    return participant.isLocal;
}

/** Per local participant, the last publish of each reliability (`true`/`false`). */
const publishTails = new WeakMap();

/**
 * Publishes after the participant's previous publish of the same reliability settled, so packets
 * leave in call order without relying on how the SDK handles concurrent `publishData` calls.
 *
 * @param {livekit.LocalParticipant} local_participant
 * @param {Uint8Array} payload
 * @param {boolean} reliable
 * @param {string | undefined} topic
 * @param {string[]} destination_identities
 */
export function local_participant_publish_data(local_participant, payload, reliable, topic, destination_identities) {
    // the bytes are a view of wasm memory; the publish may run after the caller moved on
    const data = payload.slice();
    let tails = publishTails.get(local_participant);
    if (!tails) {
        tails = new Map();
        publishTails.set(local_participant, tails);
    }
    const published = (tails.get(reliable) ?? Promise.resolve())
        .catch(() => {})
        .then(() => local_participant.publishData(data, {
            reliable,
            topic: topic ?? undefined,
            destinationIdentities: destination_identities,
        }))
        .then(() => {});
    tails.set(reliable, published);
    return published;
}

/**
 * 
 * @param {livekit.LocalParticipant} local_participant
 * @param {livekit.LocalTrack} local_track
 * @param {livekit.TrackPublishingOptions} track_publishing_option
 * @returns livekit.LocalTrackPublication
 */
export async function local_participant_publish_track(local_participant, local_track, track_publishing_option) {
    return await local_participant.publishTrack(local_track, track_publishing_option);
}

/**
 * Whether the room's token lets this participant publish at all. A listen-only
 * room (a stage, a world the token admits as audience) says no, and the host
 * then refuses the publish request (`src/livekit/web/host.rs`), so no track of
 * this participant reaches the SDK.
 */
export function local_participant_can_publish(local_participant) {
    return local_participant.permissions?.canPublish ?? true;
}

/**
 * 
 * @param {livekit.LocalParticipant} local_participant
 * @param {livekit.LocalTrack} local_track
 * @returns livekit.LocalTrackPublication
 */
export async function local_participant_unpublish_track(local_participant, local_track) {
    return await local_participant.unpublishTrack(local_track, true);
}

/**
 * 
 * @param {livekit.LocalParticipant} local_participant 
 * @returns bool
 */
export function local_participant_is_local(local_participant) {
    return local_participant.isLocal;
}

/**
 * 
 * @param {livekit.LocalParticipant} local_participant 
 * @returns string
 */
export function local_participant_sid(local_participant) {
    return local_participant.sid;
}

/**
 * 
 * @param {livekit.LocalParticipant} local_participant 
 * @returns string
 */
export function local_participant_identity(local_participant) {
    return local_participant.identity;
}

/**
 * 
 * @param {livekit.LocalParticipant} local_participant 
 * @returns string
 */
export function local_participant_metadata(local_participant) {
    return local_participant.metadata;
}

/**
 * 
 * @param {livekit.LocalParticipant} remote_participant 
 * @returns bool
 */
export function remote_participant_is_local(remote_participant) {
    return remote_participant.isLocal;
}

/**
 * 
 * @param {livekit.RemoteParticipant} remote_participant 
 * @returns string
 */
export function remote_participant_sid(remote_participant) {
    return remote_participant.sid;
}

/**
 * 
 * @param {livekit.RemoteParticipant} remote_participant 
 * @returns string
 */
export function remote_participant_identity(remote_participant) {
    return remote_participant.identity;
}

/**
 * 
 * @param {livekit.RemoteParticipant} remote_participant 
 * @returns string
 */
export function remote_participant_metadata(remote_participant) {
    return remote_participant.metadata;
}

/**
 * 
 * @param {livekit.RemoteTrackPublication} remote_track_publication 
 * @returns string
 */
export function remote_track_publication_sid(remote_track_publication) {
    return remote_track_publication.trackSid;
}

/**
 * 
 * @param {livekit.RemoteTrackPublication} remote_track_publication 
 * @returns string
 */
export function remote_track_publication_kind(remote_track_publication) {
    return remote_track_publication.kind;
}

/**
 * 
 * @param {livekit.RemoteTrackPublication} remote_track_publication 
 * @returns string
 */
export function remote_track_publication_source(remote_track_publication) {
    return remote_track_publication.source;
}

/**
 * 
 * @param {livekit.RemoteTrackPublication} remote_track_publication 
 * @param {boolean} subscribed 
 * @returns string
 */
export function remote_track_publication_set_subscribed(remote_track_publication, subscribed) {
    remote_track_publication.setSubscribed(subscribed);
}

/**
 * 
 * @param {livekit.RemoteTrackPublication} remote_track_publication 
 * @returns livekit.RemoteTrack | null
 */
export function remote_track_publication_track(remote_track_publication) {
    return remote_track_publication.track;
}

/**
 * @param {livekit.LocalTrackPublication} local_track_publication
 * @returns string
 */
export function local_track_publication_sid(local_track_publication) {
    return local_track_publication.trackSid;
}

/**
 * @param {livekit.LocalTrackPublication} local_track_publication
 * @returns string
 */
export function local_track_publication_kind(local_track_publication) {
    return local_track_publication.kind;
}

/**
 * @param {livekit.LocalTrackPublication} local_track_publication
 * @returns string
 */
export function local_track_publication_source(local_track_publication) {
    return local_track_publication.source;
}

/**
 * 
 * @param {livekit.AudioCaptureOptions} options 
 * @returns livekit.LocalAudioTrack
 */
export async function local_audio_track_new(options) {
    try {
        const track = await LivekitClient.createLocalAudioTrack(options);
        // a restart, including livekit's fallback when the input ends, may change the input
        track.on("restarted", () => reportTrackInput(track));
        return track;
    } catch (err) {
        error(err);
    }
}

/**
 * Reports each local audio track's input once it carries the engine's id.
 * @param {function} on_input called with the track's id, device id and label
 */
export function watchMicrophoneTrackInputs(on_input) {
    reportTrackInput = (track) => {
        const id = track.__bevyLivekitId;
        if (id === undefined || stoppedTracks.has(track)) {
            return;
        }
        const media = track.mediaStreamTrack;
        on_input(id, media.getSettings().deviceId ?? "", media.label);
    };
}

export function local_audio_track_report_input(track) {
    reportTrackInput(track);
}

/**
 * Moves a live track to another input; null follows the system default. livekit restarts the
 * capture under the same publication.
 * @param {livekit.LocalAudioTrack} track
 * @param {string | null} device_id
 */
export function local_audio_track_set_device(track, device_id) {
    // a restart would open the input again
    if (stoppedTracks.has(track)) {
        return;
    }
    track
        .setDeviceId(device_id ? { ideal: device_id } : "default")
        .catch((err) => warn("switching the microphone input failed", err));
}

// Disable the actual capture source synchronously. LiveKit's async signaling mute is not a
// routing barrier: a room handoff must silence the old source before publishing the next one.
export function local_audio_track_set_enabled(track, enabled) {
    track.mediaStreamTrack.enabled = enabled;
}

export function local_audio_track_stop(track) {
    // livekit also stops a restart still in progress when it completes
    stoppedTracks.add(track);
    try {
        track.mediaStreamTrack.enabled = false;
    } finally {
        track.stop();
    }
}

/**
 * 
 * @param {livekit.RemoteTrack} remote_track 
 */
function track_rig_new(remote_track) {
    log(`Creating new track rig for ${remote_track.sid}.`);

    // Keep the SDK attachment for playback lifecycle, but route sound through the gain below.
    const audioElement = remote_track.attach();
    audioElement.muted = true;

    // use the track internal stream in playback
    const stream = new MediaStream([remote_track.mediaStreamTrack]);
    const context = shared_audio_context();
    const source = context.createMediaStreamSource(stream);
    const pannerNode = context.createStereoPanner();
    const gainNode = context.createGain();
    // The engine applies playback gain after subscription arrives.
    gainNode.gain.value = 0;

    // Connect the audio graph: source -> panner -> gain -> destination
    source.connect(pannerNode);
    pannerNode.connect(gainNode);
    gainNode.connect(context.destination);

    // Store the nodes for later control
    remote_track.trackRig = {
        audioElement,
        source,
        pannerNode,
        gainNode,
        stream,
    };

    audioElement.play();
}

/**
 * 
 * @param {livekit.RemoteTrack} remote_track 
 */
function track_rig_drop(remote_track) {
    const track_rig = remote_track.trackRig;
    if (track_rig) {
        log(`Dropping track rig of ${remote_track.sid}.`);
        delete remote_track.trackRig;

        remote_track.detach(track_rig.audioElement);
        track_rig.source.disconnect();
        track_rig.pannerNode.disconnect();
        track_rig.gainNode.disconnect();
        track_rig.audioElement.pause();
    }
}

function drop_track_playback(track) {
    forget_refused_stream(track);
    track_rig_drop(track);
    for (const key of ["audioElement", "videoElement"]) {
        const element = track[key];
        if (element) {
            delete track[key];
            track.detach(element);
            element.remove();
        }
    }
}

/**
 * 
 * @param {livekit.RemoteTrack} remote_track 
 * @param {float} pan 
 * @param {float} volume 
 */
export function remote_track_pan_and_volume(remote_track, pan, volume) {
    // log(`Setting pan and volume for track ${remote_track.sid}.`);
    const track_rig = remote_track.trackRig;
    if (!track_rig) return;
    // kira's 0 (left) .. 1 (right) to the stereo panner's -1 .. 1
    track_rig.pannerNode.pan.value = clamp(pan * 2 - 1, -1, 1, 0);
    track_rig.gainNode.gain.value = clamp(volume, 0, MAX_GAIN, 0);

    // nodes.analyser.getByteTimeDomainData(nodes.dataArray);

    // // Check if all values are '128' (which is digital silence)
    // let isSilent = true;
    // for (let i = 0; i < nodes.dataArray.length; i++) {
    //     if (nodes.dataArray[i] !== 128) {
    //         isSilent = false;
    //         break;
    //     }
    // }

    // log(`[${audioContext.state}] Set spatial audio for ${participantIdentity} : pan=${nodes.pannerNode.pan.value}, volume=${nodes.gainNode.gain.value}`);
}

/**
 * 
 * @param {LivekitClient.RemoteAudioTrack} remote_audio_track 
 * @param {number} volume 
 */
export function remote_audio_track_set_volume(remote_audio_track, volume) {
    if (remote_audio_track.trackRig) {
        remote_audio_track.trackRig.gainNode.gain.value = clamp(volume, 0, MAX_GAIN, 0);
    } else if (remote_audio_track.audioElement) {
        // HTMLMediaElement.volume throws outside 0..1
        remote_audio_track.setVolume(clamp(volume, 0, 1, 0));
    }
}

// Gain may boost above 1, but never without bound.
const MAX_GAIN = 4;

// AudioParam and element setters throw on non-finite values; those fall back to `otherwise`.
function clamp(value, min, max, otherwise) {
    return Number.isFinite(value) ? Math.max(min, Math.min(max, value)) : otherwise;
}
