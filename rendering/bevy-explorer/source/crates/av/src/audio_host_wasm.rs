//! The page side of web audio for scene audio sources: owns the `AudioContext` and the per-sound
//! graphs, driven by [`AudioCommand`]s from the engine worker (which has no WebAudio). Runs as a
//! task on the page's event loop; nothing here may block.

use bevy::{
    log::{debug, warn},
    platform::collections::HashMap,
    prelude::AssetId,
};
use common::util::ReportErr;
use futures_channel::mpsc::{unbounded, UnboundedSender};
use futures_lite::StreamExt;
use once_cell::sync::OnceCell;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    js_sys::Float32Array, AudioBuffer, AudioBufferSourceNode, AudioContext, AudioContextState,
    AudioScheduledSourceNode, GainNode,
};

pub type InstanceId = u32;

/// Engine → page.
#[derive(Debug)]
pub enum AudioCommand {
    /// Decoded mono samples for a sound the engine may start later.
    LoadBuffer {
        id: AssetId<bevy_kira_audio::AudioSource>,
        sample_rate: f32,
        frames: Vec<f32>,
        uploaded: futures_channel::oneshot::Sender<()>,
    },
    DropBuffer {
        id: AssetId<bevy_kira_audio::AudioSource>,
    },
    /// Plays a loaded sound with each output channel at its gain from the first sample: a page
    /// gain node starts at 1, and the frame's `Set` can reach the page after the sound has begun.
    Start {
        instance: InstanceId,
        buffer: AssetId<bevy_kira_audio::AudioSource>,
        offset: Option<f32>,
        left: f32,
        right: f32,
    },
    /// Per-frame gain of each output channel.
    Set {
        instance: InstanceId,
        left: f32,
        right: f32,
    },
    SetPlayback {
        instance: InstanceId,
        looping: bool,
        rate: f32,
    },
    Stop {
        instance: InstanceId,
    },
}

static HOST: OnceCell<UnboundedSender<AudioCommand>> = OnceCell::new();

pub(crate) fn send(command: AudioCommand) {
    match HOST.get() {
        Some(host) => {
            let _ = host.unbounded_send(command);
        }
        None => debug!("no audio host: dropping {command:?}"),
    }
}

/// Page entry: starts serving audio commands. Call after the module is initialised on the page
/// and before the engine worker starts (exported by the root crate's `web.rs`).
pub fn audio_host_main() {
    let (tx, mut rx) = unbounded::<AudioCommand>();
    if HOST.set(tx).is_err() {
        panic!("audio host already started");
    }

    wasm_bindgen_futures::spawn_local(async move {
        let context = AudioContext::new().unwrap();
        resume_on_gesture(&context);
        let mut buffers: HashMap<AssetId<bevy_kira_audio::AudioSource>, AudioBuffer> =
            HashMap::default();
        let mut graphs: HashMap<InstanceId, Graph> = HashMap::default();

        while let Some(command) = rx.next().await {
            match command {
                AudioCommand::LoadBuffer {
                    id,
                    sample_rate,
                    frames,
                    uploaded,
                } => {
                    let Ok(buffer) = context.create_buffer(1, frames.len() as u32, sample_rate)
                    else {
                        warn!("audio {id:?}: failed to create buffer");
                        continue;
                    };
                    let js_array = Float32Array::new_with_length(frames.len() as u32);
                    js_array.copy_from(&frames);
                    if buffer.copy_to_channel_with_f32_array(&js_array, 0).is_err() {
                        warn!("audio {id:?}: failed to copy samples");
                        continue;
                    }
                    buffers.insert(id, buffer);
                    let _ = uploaded.send(());
                }
                AudioCommand::DropBuffer { id } => {
                    buffers.remove(&id);
                }
                AudioCommand::Start {
                    instance,
                    buffer,
                    offset,
                    left,
                    right,
                } => {
                    let Some(buffer) = buffers.get(&buffer) else {
                        debug!("audio {instance}: buffer {buffer:?} not loaded");
                        continue;
                    };
                    if let Some(graph) = Graph::start(&context, buffer, offset, left, right) {
                        if let Some(prev) = graphs.insert(instance, graph) {
                            prev.stop(context.current_time());
                        }
                    }
                }
                AudioCommand::Set {
                    instance,
                    left,
                    right,
                } => {
                    if let Some(graph) = graphs.get(&instance) {
                        graph.left.gain().set_value(left);
                        graph.right.gain().set_value(right);
                    }
                }
                AudioCommand::SetPlayback {
                    instance,
                    looping,
                    rate,
                } => {
                    if let Some(graph) = graphs.get(&instance) {
                        graph.source_node.playback_rate().set_value(rate);
                        graph.source_node.set_loop(looping);
                    }
                }
                AudioCommand::Stop { instance } => {
                    if let Some(graph) = graphs.remove(&instance) {
                        graph.stop(context.current_time());
                    }
                }
            }
        }
    });
}

/// The mono source feeds one gain per output channel, merged into the stereo output: the engine
/// sets both gains, as the native mixer pans.
struct Graph {
    source_node: AudioBufferSourceNode,
    left: GainNode,
    right: GainNode,
}

impl Graph {
    fn start(
        context: &AudioContext,
        buffer: &AudioBuffer,
        offset: Option<f32>,
        left_gain: f32,
        right_gain: f32,
    ) -> Option<Self> {
        let source_node = context.create_buffer_source().ok()?;
        source_node.set_buffer(Some(buffer));
        let left = context.create_gain().ok()?;
        let right = context.create_gain().ok()?;
        left.gain().set_value(left_gain);
        right.gain().set_value(right_gain);
        let merger = context
            .create_channel_merger_with_number_of_inputs(2)
            .ok()?;
        source_node.connect_with_audio_node(&left).ok()?;
        source_node.connect_with_audio_node(&right).ok()?;
        left.connect_with_audio_node_and_output_and_input(&merger, 0, 0)
            .ok()?;
        right
            .connect_with_audio_node_and_output_and_input(&merger, 0, 1)
            .ok()?;
        merger
            .connect_with_audio_node(&context.destination())
            .ok()?;

        if let Some(offset) = offset {
            source_node
                .start_with_when_and_grain_offset(0.0, offset as f64)
                .ok()?;
        } else {
            source_node.start().ok()?;
        }

        Some(Self {
            source_node,
            left,
            right,
        })
    }

    fn stop(&self, now: f64) {
        for gain in [&self.left, &self.right] {
            gain.gain()
                .linear_ramp_to_value_at_time(0.0, now + 0.01)
                .report();
        }
        let node: &AudioScheduledSourceNode = self.source_node.as_ref();
        node.stop_with_when(now + 0.01).report();
    }
}

/// Autoplay policy: a context created before the page has had a user gesture starts `suspended`
/// and stays silent. A sound started before the first gesture (a loop especially) never gets
/// another `start()`, so resume the context explicitly on page gestures.
fn resume_on_gesture(context: &AudioContext) {
    let context = context.clone();
    media::html::on_page_gesture(move || {
        if matches!(
            context.state(),
            AudioContextState::Running | AudioContextState::Closed
        ) {
            return;
        }
        if let Ok(promise) = context.resume() {
            // `resume()` can reject or stay pending without activation; await and drop it so no
            // unhandled rejection surfaces.
            wasm_bindgen_futures::spawn_local(async move {
                let _ = JsFuture::from(promise).await;
            });
        }
    });
}
