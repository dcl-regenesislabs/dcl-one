//! Which sounds the page's audio host ([`crate::audio_host_wasm`]) loads or drops for one frame's
//! asset events. Kept apart from the web-only code so it is tested natively.

use std::sync::{Arc, Weak};

use bevy::asset::{Asset, AssetEvent, AssetId, Assets};
use bevy_kira_audio::AudioSource;
use futures_channel::oneshot;
use kira::Frame;

/// No outcome yet means the asset is still loading or the page is copying it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum UploadOutcome {
    Ready(f64),
    Failed,
}

/// Keep the stereo samples until the page accepts or rejects this upload.
/// A replacement asset owns its own samples.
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
        outcomes: &mut bevy::platform::collections::HashMap<AssetId<AudioSource>, UploadOutcome>,
    ) -> bool {
        let uploaded = match self.uploaded.try_recv() {
            Ok(None) => return true,
            Err(_) => false,
            Ok(Some(())) => true,
        };
        // A stale failure must not silence a replacement, just as a stale
        // success must not release its samples.
        let Some(asset) = assets.get_mut_bypass_change_detection(id) else {
            return false;
        };
        if !self.frames.ptr_eq(&Arc::downgrade(&asset.sound.frames)) {
            return false;
        }
        // Both outcomes are terminal for this clip. Playback uses the page's
        // buffer on success, and a retry requires a new load with new samples.
        asset.sound.frames = Default::default();
        if uploaded {
            outcomes.insert(id, UploadOutcome::Ready(self.duration));
        } else {
            outcomes.insert(id, UploadOutcome::Failed);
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
        let mut outcomes = Default::default();
        let (mut upload, tx) = PendingUpload::new(assets.get(id).unwrap());
        assert!(upload.waiting(id, &mut assets, &mut outcomes));
        assert_eq!(assets.get(id).unwrap().sound.frames.len(), 48);
        assert!(outcomes.is_empty());
        tx.send(()).unwrap();
        assert!(!upload.waiting(id, &mut assets, &mut outcomes));
        assert!(assets.get(id).unwrap().sound.frames.is_empty());
        assert_eq!(outcomes[&id], UploadOutcome::Ready(0.001));
    }

    #[test]
    fn rejected_upload_releases_samples_and_a_replacement_can_play() {
        let mut assets = Assets::default();
        let handle = assets.add(clip());
        let id = handle.id();
        let mut outcomes = Default::default();
        let (mut failed, tx) = PendingUpload::new(assets.get(id).unwrap());
        drop(tx);
        assert!(!failed.waiting(id, &mut assets, &mut outcomes));
        assert!(assets.get(id).unwrap().sound.frames.is_empty());
        assert!(failed.frames.upgrade().is_none());
        assert_eq!(outcomes[&id], UploadOutcome::Failed);

        assets.insert(id, clip());
        let (mut replacement, tx) = PendingUpload::new(assets.get(id).unwrap());
        tx.send(()).unwrap();
        assert!(!replacement.waiting(id, &mut assets, &mut outcomes));
        assert_eq!(outcomes[&id], UploadOutcome::Ready(0.001));
    }

    #[test]
    fn stale_uploads_leave_the_current_samples_intact() {
        let mut assets = Assets::default();
        let handle = assets.add(clip());
        let id = handle.id();
        let mut outcomes = Default::default();
        let (mut cancelled, tx) = PendingUpload::new(assets.get(id).unwrap());
        assets.insert(id, clip());
        drop(tx);
        assert!(!cancelled.waiting(id, &mut assets, &mut outcomes));
        assert_eq!(assets.get(id).unwrap().sound.frames.len(), 48);
        assert!(outcomes.is_empty());
        let (mut stale, tx) = PendingUpload::new(assets.get(id).unwrap());
        assets.insert(id, clip());
        tx.send(()).unwrap();
        assert!(!stale.waiting(id, &mut assets, &mut outcomes));
        assert_eq!(assets.get(id).unwrap().sound.frames.len(), 48);
        assert!(outcomes.is_empty());
        let (mut removed, tx) = PendingUpload::new(assets.get(id).unwrap());
        assets.remove(id);
        tx.send(()).unwrap();
        assert!(!removed.waiting(id, &mut assets, &mut outcomes));
        assert!(outcomes.is_empty());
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
