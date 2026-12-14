//! Which sounds the page's audio host ([`crate::audio_host_wasm`]) loads or drops for one frame's
//! asset events. Kept apart from the web-only code so it is tested natively.

use std::sync::{Arc, Weak};

use bevy::asset::{Asset, AssetEvent, AssetId, Assets};
use bevy_kira_audio::AudioSource;
use futures_channel::oneshot;
use kira::Frame;

/// Only the page plays these sounds. Release the engine's stereo samples after
/// the page has its own buffer, unless the asset was replaced in the meantime.
pub(crate) struct PendingUpload {
    frames: Weak<[Frame]>,
    uploaded: oneshot::Receiver<()>,
    duration: f64,
}

impl PendingUpload {
    pub(crate) fn new(source: &AudioSource) -> (Self, oneshot::Sender<()>) {
        let (tx, uploaded) = oneshot::channel();
        let sound = &source.sound;
        (
            Self {
                frames: Arc::downgrade(&sound.frames),
                uploaded,
                duration: sound.frames.len() as f64 / sound.sample_rate as f64,
            },
            tx,
        )
    }

    /// Returns true while the page is still copying. A dropped sender means
    /// the command was rejected or the browser failed to create the buffer.
    pub(crate) fn waiting(
        &mut self,
        id: AssetId<AudioSource>,
        assets: &mut Assets<AudioSource>,
        ready: &mut bevy::platform::collections::HashMap<AssetId<AudioSource>, f64>,
    ) -> bool {
        match self.uploaded.try_recv() {
            Ok(None) => return true,
            Err(_) => return false,
            Ok(Some(())) => {}
        }
        // Emitting Modified here would enqueue another upload of the same sound.
        if let Some(asset) = assets.get_mut_bypass_change_detection(id) {
            if self.frames.ptr_eq(&Arc::downgrade(&asset.sound.frames)) {
                asset.sound.frames = Default::default();
                ready.insert(id, self.duration);
            }
        }
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BufferChange {
    Load,
    Drop,
}

/// Each sound once, at its last change: `Added` and `Modified` load it, `Removed` drops it.
/// `LoadedWithDependencies`, which a loaded sound also reports, before or after `Added`, loads
/// nothing: `Added` loads its buffer whatever the order.
pub(crate) fn buffer_changes<'a, A: Asset>(
    events: impl IntoIterator<Item = &'a AssetEvent<A>>,
) -> Vec<(AssetId<A>, BufferChange)> {
    let mut changes: Vec<(AssetId<A>, BufferChange)> = Vec::new();
    for event in events {
        let (id, change) = match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => (*id, BufferChange::Load),
            AssetEvent::Removed { id } => (*id, BufferChange::Drop),
            AssetEvent::LoadedWithDependencies { .. } | AssetEvent::Unused { .. } => continue,
        };
        changes.retain(|(changed, _)| *changed != id);
        changes.push((id, change));
    }
    changes
}

#[cfg(test)]
mod tests {
    use bevy::asset::AssetIndex;
    use kira::sound::static_sound::StaticSoundData;

    use super::*;

    fn clip() -> AudioSource {
        AudioSource {
            sound: StaticSoundData {
                sample_rate: 48000,
                frames: vec![Frame::from_mono(0.5); 48].into(),
                settings: Default::default(),
                slice: None,
            },
        }
    }

    #[test]
    fn samples_live_until_the_page_accepts_the_buffer() {
        let mut assets = Assets::default();
        let handle = assets.add(clip());
        let id = handle.id();
        let mut ready = Default::default();
        let (mut upload, tx) = PendingUpload::new(assets.get(id).unwrap());
        assert!(upload.waiting(id, &mut assets, &mut ready));
        assert_eq!(assets.get(id).unwrap().sound.frames.len(), 48);
        assert!(ready.is_empty());
        tx.send(()).unwrap();
        assert!(!upload.waiting(id, &mut assets, &mut ready));
        assert!(assets.get(id).unwrap().sound.frames.is_empty());
        assert_eq!(ready[&id], 0.001);
    }

    #[test]
    fn failed_or_stale_uploads_leave_the_current_samples_intact() {
        let mut assets = Assets::default();
        let handle = assets.add(clip());
        let id = handle.id();
        let mut ready = Default::default();
        let (mut failed, tx) = PendingUpload::new(assets.get(id).unwrap());
        drop(tx);
        assert!(!failed.waiting(id, &mut assets, &mut ready));
        assert_eq!(assets.get(id).unwrap().sound.frames.len(), 48);
        let (mut stale, tx) = PendingUpload::new(assets.get(id).unwrap());
        assets.insert(id, clip());
        tx.send(()).unwrap();
        assert!(!stale.waiting(id, &mut assets, &mut ready));
        assert_eq!(assets.get(id).unwrap().sound.frames.len(), 48);
        assert!(ready.is_empty());
        let (mut removed, tx) = PendingUpload::new(assets.get(id).unwrap());
        assets.remove(id);
        tx.send(()).unwrap();
        assert!(!removed.waiting(id, &mut assets, &mut ready));
        assert!(ready.is_empty());
    }

    fn sound(index: u32) -> AssetId<AudioSource> {
        AssetId::Index {
            index: AssetIndex::from_bits(index as u64),
            marker: Default::default(),
        }
    }

    #[test]
    fn a_loaded_sound_is_uploaded_once() {
        let step = sound(1);
        // what a sound's load reports in one frame
        let events = [
            AssetEvent::Added { id: step },
            AssetEvent::LoadedWithDependencies { id: step },
        ];

        assert_eq!(buffer_changes(&events), vec![(step, BufferChange::Load)]);
    }

    #[test]
    fn a_changed_sound_is_uploaded_again_and_a_removed_one_dropped() {
        let (step, land) = (sound(1), sound(2));
        let events = [
            AssetEvent::Modified { id: step },
            AssetEvent::LoadedWithDependencies { id: step },
            AssetEvent::Added { id: land },
            AssetEvent::Removed { id: land },
        ];

        assert_eq!(
            buffer_changes(&events),
            vec![(step, BufferChange::Load), (land, BufferChange::Drop)]
        );
    }
}
