use super::{EmotePlayback, Hold};
use bevy::{
    asset::LoadState,
    gltf::Gltf,
    platform::time::Instant,
    prelude::{Component, Handle},
};
use collectibles::EmoteUrn;
#[cfg(feature = "explorer")]
use scene_runner::asset_preload::plugin::PreloadedGltf;

#[cfg(feature = "explorer")]
pub(super) fn find_preload<'a>(
    mut clips: impl Iterator<Item = &'a PreloadedGltf>,
    scene: &str,
    content: &str,
) -> Option<Handle<Gltf>> {
    clips
        .find(|clip| clip.scene_hash == scene && clip.content_hash == content)
        .map(|clip| clip.handle.clone())
}

/// The scene clip held by one avatar playback slot.
#[derive(Component, Default)]
pub(super) struct SceneClipLoad(Option<PendingClip>);

struct PendingClip {
    urn: EmoteUrn,
    generation: i64,
    handle: Handle<Gltf>,
    retry_at: Option<Instant>,
}

impl SceneClipLoad {
    pub(super) fn retain_request(&mut self, playback: Option<&EmotePlayback>) {
        if let Some(held) = &self.0 {
            if playback.map(|p| (&p.urn, p.generation)) != Some((&held.urn, held.generation)) {
                self.0 = None;
            }
        }
    }

    pub(super) fn request(
        &mut self,
        playback: &EmotePlayback,
        now: Instant,
        preload: Option<Handle<Gltf>>,
        load: impl FnOnce() -> Handle<Gltf>,
    ) -> Handle<Gltf> {
        if let Some(preload) = preload {
            self.0 = None;
            return preload;
        }
        self.retain_request(Some(playback));
        if self
            .0
            .as_ref()
            .and_then(|held| held.retry_at)
            .is_some_and(|at| now >= at)
        {
            self.0 = None;
        }
        self.0
            .get_or_insert_with(|| PendingClip {
                urn: playback.urn.clone(),
                generation: playback.generation,
                handle: load(),
                retry_at: None,
            })
            .handle
            .clone()
    }

    pub(super) fn unavailable(&mut self, state: LoadState, now: Instant) -> Hold {
        if let LoadState::Failed(error) = state {
            if !ipfs::may_pass_on_retry(&error) {
                return Hold::Failed;
            }
            if let Some(held) = &mut self.0 {
                // A sooner retry would read the same error from the IPFS download cache.
                held.retry_at
                    .get_or_insert_with(|| now + ipfs::DOWNLOAD_RETRY_AFTER);
            }
        }
        Hold::Loading
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "explorer")]
    #[test]
    fn a_preload_only_supplies_its_own_scene_and_content() {
        let assets = bevy::asset::Assets::<Gltf>::default();
        for content in [
            "bafkreid2qz2innwf6pyz7uphv2pwhvych35vnbwbzpjvfp5hdhobjgbbca",
            "b64-aWRsZS5nbGI=",
        ] {
            let clip = |scene: &str, content: &str| PreloadedGltf {
                scene_hash: scene.to_owned(),
                content_hash: content.to_owned(),
                handle: assets.reserve_handle(),
            };
            let clips = [
                clip("other-scene", content),
                clip("movement", "other-content"),
                clip("movement", content),
            ];
            assert_eq!(
                find_preload(clips.iter(), "movement", content),
                Some(clips[2].handle.clone())
            );
            assert_eq!(find_preload(clips[..2].iter(), "movement", content), None);
        }
    }

    #[test]
    fn a_new_urn_or_generation_gets_its_own_load_in_the_same_slot() {
        let assets = bevy::asset::Assets::<Gltf>::default();
        let mut slot = SceneClipLoad::default();
        let now = Instant::now();
        let mut play = EmotePlayback::default();
        let mut request =
            |play: &EmotePlayback| slot.request(play, now, None, || assets.reserve_handle());

        let first = request(&play);
        play.urn = EmoteUrn::new("walk").unwrap();
        let changed_urn = request(&play);
        assert_ne!(first.id(), changed_urn.id());
        assert_eq!(request(&play).id(), changed_urn.id());

        play.generation += 1;
        let restarted = request(&play);
        assert_ne!(changed_urn.id(), restarted.id());
        assert_eq!(request(&play).id(), restarted.id());
    }

    #[test]
    fn a_temporary_download_failure_keeps_the_request_playable() {
        let now = Instant::now();
        let playback = EmotePlayback::default();
        for may_pass in [true, false] {
            let mut slot = SceneClipLoad::default();
            let mut starts = 0;
            let mut load = || {
                starts += 1;
                Handle::default()
            };
            slot.request(&playback, now, None, &mut load);
            for second in 0..ipfs::DOWNLOAD_RETRY_AFTER.as_secs() {
                let t = now + std::time::Duration::from_secs(second);
                let error = ipfs::DownloadFailed::reader_error("download failed".into(), may_pass);
                let state = LoadState::Failed(std::sync::Arc::new(error.into()));
                assert_eq!(
                    matches!(slot.unavailable(state, t), Hold::Loading),
                    may_pass
                );
                slot.request(&playback, t, None, &mut load);
            }
            slot.request(&playback, now + ipfs::DOWNLOAD_RETRY_AFTER, None, &mut load);
            assert_eq!(starts, if may_pass { 2 } else { 1 });
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_failed_load_is_held_until_the_avatar_stops_requesting_it() {
        use bevy::{
            asset::{
                io::{memory::MemoryAssetReader, AssetSource, AssetSourceId},
                AssetApp, AssetLoadError, AssetPlugin, AssetServer, LoadState,
            },
            prelude::{App, MinimalPlugins},
        };
        use std::time::Duration;

        let mut app = App::new();
        app.register_asset_source(
            AssetSourceId::Default,
            AssetSource::build().with_reader(|| {
                Box::new(MemoryAssetReader {
                    root: Default::default(),
                })
            }),
        )
        .add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::gltf::GltfPlugin::default(),
        ));
        app.finish();
        app.cleanup();
        let server = app.world().resource::<AssetServer>().clone();
        let playback = EmotePlayback::default();
        let mut slot = SceneClipLoad::default();
        let mut starts = 0;
        let mut load = || {
            starts += 1;
            server.load::<Gltf>("missing.glb")
        };
        let handle = slot.request(&playback, Instant::now(), None, &mut load);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !matches!(server.load_state(handle.id()), LoadState::Failed(_)) {
            assert!(Instant::now() < deadline, "the missing asset should fail");
            app.update();
            std::thread::yield_now();
        }
        assert!(
            matches!(server.load_state(handle.id()), LoadState::Failed(e)
            if matches!(e.as_ref(), AssetLoadError::AssetReaderError(bevy::asset::io::AssetReaderError::NotFound(_))))
        );
        for _ in 0..120 {
            app.update();
            slot.retain_request(Some(&playback));
            let held = slot.request(&playback, Instant::now(), None, &mut load);
            assert!(matches!(
                slot.unavailable(server.load_state(held.id()), Instant::now()),
                Hold::Failed
            ));
        }
        // A second avatar can start a fresh read of the same path while this slot
        // still holds its failed handle. Bevy shares the asset ID across the two.
        let mut other = SceneClipLoad::default();
        let other_handle = other.request(&playback, Instant::now(), None, &mut load);
        assert_eq!(handle.id(), other_handle.id());
        assert!(matches!(
            server.load_state(other_handle.id()),
            LoadState::Loading
        ));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !matches!(server.load_state(other_handle.id()), LoadState::Failed(_)) {
            assert!(Instant::now() < deadline);
            app.update();
            std::thread::yield_now();
        }
        slot.retain_request(None);
        slot.request(&playback, Instant::now(), None, &mut load);
        assert_eq!(starts, 3);
    }

    #[test]
    fn a_late_preload_releases_the_by_hash_load_and_a_failed_preload_allows_a_fresh_one() {
        let assets = bevy::asset::Assets::<Gltf>::default();
        let mut slot = SceneClipLoad::default();
        let now = Instant::now();
        let play = EmotePlayback::default();
        let load = || assets.reserve_handle();
        let by_hash = slot.request(&play, now, None, load);
        let preload = assets.reserve_handle();
        assert_eq!(
            slot.request(&play, now, Some(preload.clone()), load),
            preload
        );

        let error = ipfs::DownloadFailed::reader_error("download failed".into(), true);
        let failed = LoadState::Failed(std::sync::Arc::new(error.into()));
        assert!(matches!(slot.unavailable(failed, now), Hold::Loading));

        // AssetLoad despawns a failed preload. The same playback now loads by hash.
        let replacement = slot.request(&play, now, None, load);
        assert_ne!(replacement, by_hash);
        assert_ne!(replacement, preload);
        assert_eq!(slot.request(&play, now, None, load), replacement);
    }
}
