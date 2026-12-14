//! Which sounds the page's audio host ([`crate::audio_host_wasm`]) loads or drops for one frame's
//! asset events. Kept apart from the web-only code so it is tested natively.

use bevy::asset::{Asset, AssetEvent, AssetId};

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
    use bevy_kira_audio::AudioSource;

    use super::*;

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
