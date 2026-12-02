use bevy::{
    asset::{AssetLoadFailedEvent, AssetPath},
    diagnostic::FrameCount,
    image::TextureFormatPixelInfo,
    platform::collections::{HashMap, HashSet},
    prelude::*,
    tasks::{IoTaskPool, Task},
};
use bevy_console::ConsoleCommand;
use common::sync::MutexExt;
use common::{
    structs::DebugInfo,
    util::{TaskCompat, TaskExt, UrlLoopbackExt},
};
use console::DoAddConsoleCommand;
use ipfs::{ipfs_path::IpfsPath, IpfsAssetServer, IpfsResource};
use system_bridge::SystemApi;

#[cfg(target_arch = "wasm32")]
use crate::CHANNELS;
#[cfg(not(target_arch = "wasm32"))]
use common::util::JoinRelativeExt;
#[cfg(not(target_arch = "wasm32"))]
use tokio::sync::mpsc::unbounded_channel;

use crate::{AssetForProcessing, ProcessingAssetType, ProcessorRequest, ProcessorResponse};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

pub struct ImageProcessingPlugin;

impl Plugin for ImageProcessingPlugin {
    fn build(&self, app: &mut App) {
        app.add_event::<AssetForProcessing>();
        app.add_systems(Update, (check_assets, pipe_events, handle_satellite_tile));
        // every KTX2 bevy decodes (one loaded by path through its `ImageLoader`, or an image
        // embedded in a glTF) goes through `ktx2::transcode_ktx2_image`
        crate::ktx2::install_ktx2_transcoder();

        #[cfg(not(target_arch = "wasm32"))]
        {
            let (req_sx, req_rx) = unbounded_channel();
            let (resp_sx, resp_rx) = unbounded_channel();
            app.insert_resource(Channels { req_sx, resp_rx });
            std::thread::spawn(|| {
                bevy::tasks::block_on(crate::processor::process_events(req_rx, resp_sx))
            });
        }

        #[cfg(target_arch = "wasm32")]
        {
            let (req_sx, resp_rx) = CHANNELS
                .get()
                .unwrap()
                .lock_ignore_poison()
                .0
                .take()
                .unwrap();
            app.insert_resource(Channels { req_sx, resp_rx });
        }

        app.init_resource::<ImgReprocessStats>();
        app.init_resource::<DebugProcessingEnabled>();
        app.add_preview_console_command::<DebugProcessingCommand, _>(toggle_debug_processing);
    }
}

#[derive(Resource, Default)]
struct DebugProcessingEnabled(bool);

#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/debug_processing")]
struct DebugProcessingCommand {
    on: Option<bool>,
}

fn toggle_debug_processing(
    mut input: ConsoleCommand<DebugProcessingCommand>,
    mut enabled: ResMut<DebugProcessingEnabled>,
    mut debug: ResMut<DebugInfo>,
) {
    if let Some(Ok(command)) = input.take() {
        enabled.0 = command.on.unwrap_or(!enabled.0);
        if !enabled.0 {
            debug.info.remove("processing");
        }
        input.reply_ok(format!("image processing debug info: {}", enabled.0));
    }
}

#[derive(Resource)]
struct Channels {
    req_sx: UnboundedSender<ProcessorRequest>,
    resp_rx: UnboundedReceiver<ProcessorResponse>,
}

/// The cache entries the processor is working on or has written. Two asset paths can name one
/// content hash (a scene shipping the same file under two names), and both read and write the
/// one cache entry, so only the first of them goes to the processor: a second run would read the
/// first one's output in place of the original bytes and fail. The others wait for it, then take
/// the same follow-up as if they had been processed themselves.
#[derive(Default)]
struct SharedEntries {
    /// entries being processed, each with the requests waiting on it
    in_flight: HashMap<String, Vec<AssetForProcessing>>,
    /// entries holding processed bytes
    written: HashSet<String>,
}

#[derive(Debug)]
enum Admission {
    /// send it to the processor
    Process(AssetForProcessing),
    /// its entry is being processed; it is settled with that request
    Wait,
    /// its entry holds processed bytes already: follow up now
    Written(AssetForProcessing),
}

impl SharedEntries {
    fn admit(&mut self, req: AssetForProcessing) -> Admission {
        if self.written.contains(&req.cache_path) {
            return Admission::Written(req);
        }
        if let Some(waiting) = self.in_flight.get_mut(&req.cache_path) {
            waiting.push(req);
            return Admission::Wait;
        }
        self.in_flight.insert(req.cache_path.clone(), Vec::new());
        Admission::Process(req)
    }

    /// Ends the processing of `cache_path` and returns the requests that waited on it. A failed
    /// entry is not marked written, so a later request for it is processed again.
    fn settle(&mut self, cache_path: &str, written: bool) -> Vec<AssetForProcessing> {
        if written {
            self.written.insert(cache_path.to_owned());
        }
        self.in_flight.remove(cache_path).unwrap_or_default()
    }
}

#[derive(Resource, Debug, Default)]
struct ImgReprocessStats {
    alive: bool,
    total: usize,
    skip_imposter: usize,
    skip_label: usize,
    skip_unloaded: usize,
    skip_tiny: usize,
    skip_unknown: usize,
    skip_unhashable: usize,
    skip_shouldnt_cache: usize,
    skip_variant: usize,
    already_compressed: usize,
    started: usize,
    processed: usize,
    failed: usize,
    swapped: usize,
}

/// Frees a ktx2 transcode the loader stashed when its cache write is not going to happen
/// (uncacheable or unhashable paths), so the stash holds queued work only. Anything missed here
/// is evicted by `ktx2::evict_stale_results`.
fn drop_ktx2_result(ty: ProcessingAssetType, path: &AssetPath) {
    if matches!(ty, ProcessingAssetType::Ktx2Cache) {
        crate::ktx2::KTX2_RESULTS
            .lock_ignore_poison()
            .remove(&path.to_string());
    }
}

fn check_assets(
    mut a: EventReader<AssetEvent<Image>>,
    mut failed_gltfs: EventReader<AssetLoadFailedEvent<Gltf>>,
    images: Res<Assets<Image>>,
    mut w: EventWriter<AssetForProcessing>,
    ipfas: IpfsAssetServer,
    mut assets_to_process: Local<Vec<(ProcessingAssetType, IpfsPath, AssetPath)>>,
    mut paths_processed: Local<HashSet<IpfsPath>>,
    mut stats: ResMut<ImgReprocessStats>,
    mut task: Local<Option<Task<(usize, usize, Vec<AssetForProcessing>)>>>,
) {
    // before any early return, so stale transcodes go even when nothing can be cached
    crate::ktx2::evict_stale_results();

    #[cfg(not(target_arch = "wasm32"))]
    let Some(cache_root) = ipfas.ipfs_cache_path() else {
        return;
    };

    stats.alive = true;

    for ev in a.read() {
        if let AssetEvent::LoadedWithDependencies { id } = ev {
            stats.total += 1;
            let Some(handle) = ipfas.asset_server().get_id_handle(*id) else {
                // skip non-loaded textures
                stats.skip_unloaded += 1;
                continue;
            };
            let Some(asset_path) = handle.path() else {
                // skip non-loaded textures
                stats.skip_unloaded += 1;
                continue;
            };
            let Some(image) = images.get(*id) else {
                // skip unloaded
                stats.skip_unloaded += 1;
                continue;
            };
            // an abgen variant is not the original's bytes: compressing it, or writing the
            // result over the original's cache entry, would mix the two
            if ipfas.ipfs().served_bevy_variant(asset_path.path()) {
                stats.skip_variant += 1;
                continue;
            }
            // a ktx2 loads compressed already; when bevy's image loader transcoded it
            // (`ktx2::transcode_ktx2_image`), the dds is waiting in `KTX2_RESULTS` to be
            // written over the cached ktx2 bytes, whatever the path's extension. an embedded
            // ktx2 that was transcoded queues its gltf, whose pass writes it back as dds. a
            // cached or bc ktx2 has nothing waiting and is skipped as compressed, like any
            // cached image
            let ktx2 = crate::ktx2::has_waiting_transcode(asset_path)
                || crate::ktx2::take_embedded_transcode(asset_path);
            if !ktx2 && image.is_compressed() {
                // skip already processed
                stats.already_compressed += 1;
                continue;
            };
            if !ktx2
                && (image.width() as usize
                    * image.height() as usize
                    * image.texture_descriptor.format.pixel_size()
                    <= 1024
                    || image.height() <= 2 // bc7 requires 4x4 blocks, we won't save anything
                    || image.width() <= 2)
            {
                stats.skip_tiny += 1;
                continue;
            }
            if asset_path.to_string().contains("boimp#") {
                // skip gltf assets
                stats.skip_imposter += 1;
                continue;
            }

            let (ty, asset_path) = match asset_path.label() {
                None if ktx2 => (ProcessingAssetType::Ktx2Cache, asset_path.clone_owned()),
                None => (ProcessingAssetType::Image, asset_path.clone_owned()),
                Some(label) if label.starts_with("Texture") => (
                    ProcessingAssetType::Gltf,
                    asset_path.without_label().clone_owned(),
                ),
                // labeled image subassets that aren't gltf textures (e.g.
                // `Mesh{}/Primitive{}/MorphTargets`) are raw data, not compressible
                // pictures. processing one would fail against the source file's bytes,
                // and its entry in `paths_processed` would block texture compression
                // for the whole source file
                Some(_) => {
                    stats.skip_label += 1;
                    continue;
                }
            };
            let Ok(Some(ipfs_path)) = IpfsPath::new_from_path(asset_path.path()) else {
                // skip ... ?
                debug!("skip unknown {asset_path:?}");
                stats.skip_unknown += 1;
                drop_ktx2_result(ty, &asset_path);
                continue;
            };

            if paths_processed.contains(&ipfs_path) {
                // a stashed transcode is kept: it can be the one the queued write is waiting for
                stats.total -= 1;
                continue;
            }
            paths_processed.insert(ipfs_path.clone());

            if let Ok(None) = ipfs_path.context_free_hash() {
                // skip unhashable
                stats.skip_unhashable += 1;
                drop_ktx2_result(ty, &asset_path);
                continue;
            }

            assets_to_process.push((ty, ipfs_path, asset_path.to_owned()));
        }
    }

    // a gltf that fails to load because it is draco-compressed (the loader
    // rejects the extension by name) is run through the processor once, which
    // decompresses and persists it. the processor independently verifies the
    // extension against the actual bytes. a required KHR_texture_basisu no
    // longer fails: the loader reads it natively
    for ev in failed_gltfs.read() {
        let error = ev.error.to_string();
        if !ipfs::cache_heal::names_repairable_extension(&error) {
            continue;
        }
        let asset_path = ev.path.clone();
        // a failed variant falls back to its original (`ipfs::bevy_variants`), which comes
        // through here on its own if it fails too
        if ipfas.ipfs().served_bevy_variant(asset_path.path()) {
            continue;
        }
        let Ok(Some(ipfs_path)) = IpfsPath::new_from_path(asset_path.path()) else {
            stats.skip_unknown += 1;
            continue;
        };

        if paths_processed.contains(&ipfs_path) {
            continue;
        }
        paths_processed.insert(ipfs_path.clone());

        if let Ok(None) = ipfs_path.context_free_hash() {
            stats.skip_unhashable += 1;
            continue;
        }

        stats.total += 1;
        assets_to_process.push((ProcessingAssetType::UnloadableGltf, ipfs_path, asset_path));
    }

    if task.is_none() && !assets_to_process.is_empty() {
        let ipfs = ipfas.ipfs().clone();
        let assets_to_process = std::mem::take(&mut *assets_to_process);
        #[cfg(not(target_arch = "wasm32"))]
        let cache_root = cache_root.to_owned();
        *task = Some(IoTaskPool::get().spawn(async move {
            let ctx = ipfs.context.read().await;
            let mut skip_unhashable = 0;
            let mut skip_shouldnt_cache = 0;

            let results = assets_to_process
                .into_iter()
                .flat_map(|(ty, ipfs_path, base_path)| {
                    let Some(hash) = ipfs_path.hash(&ctx) else {
                        skip_unhashable += 1;
                        drop_ktx2_result(ty, &base_path);
                        return None;
                    };

                    // loopback content is never cached (see `IpfsIo::read`), so there is
                    // nothing to process
                    let url = ipfs_path.to_url(&ctx);
                    let loopback = url
                        .as_deref()
                        .ok()
                        .and_then(|url| url::Url::parse(url).ok())
                        .is_some_and(|url| url.is_loopback());
                    if ipfs_path.should_cache(&hash) && !loopback {
                        // `hash` comes from the entity json, so it must not steer the path
                        #[cfg(not(target_arch = "wasm32"))]
                        let Some(cache_path) = std::path::Path::new(&cache_root)
                            .join_relative(hash)
                            .map(|p| p.to_string_lossy().into_owned())
                        else {
                            drop_ktx2_result(ty, &base_path);
                            return None;
                        };

                        #[cfg(target_arch = "wasm32")]
                        let Ok(cache_path) = url
                        else {
                            skip_unhashable += 1;
                            drop_ktx2_result(ty, &base_path);
                            return None;
                        };

                        Some(AssetForProcessing {
                            cache_path,
                            base_path,
                            ty,
                        })
                    } else {
                        skip_shouldnt_cache += 1;
                        drop_ktx2_result(ty, &base_path);
                        None
                    }
                })
                .collect::<Vec<_>>();

            (skip_unhashable, skip_shouldnt_cache, results)
        }));
    }

    if let Some(mut current_task) = task.take() {
        match current_task.complete() {
            Some((skip_unhashable, skip_shouldnt_cache, results)) => {
                stats.skip_unhashable += skip_unhashable;
                stats.skip_shouldnt_cache += skip_shouldnt_cache;
                for asset in results {
                    w.write(asset);
                }
            }
            None => *task = Some(current_task),
        }
    }
}

/// Puts the processed bytes in `req.cache_path` to use for `req.base_path`.
fn follow_up(
    req: AssetForProcessing,
    asset_server: &AssetServer,
    processing_gltfs: &mut HashMap<Handle<Gltf>, AssetId<Gltf>>,
) {
    match req.ty {
        ProcessingAssetType::Gltf => {
            if let Some(h) = asset_server.get_handle::<Gltf>(&req.base_path) {
                // on wasm the cache path is the source url (the processed bytes
                // overwrite the web cache entry for that url), so wrap
                // it in a url-form IpfsPath to make it loadable
                #[cfg(target_arch = "wasm32")]
                let cache_path = {
                    let ext = req
                        .base_path
                        .path()
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("glb");
                    std::path::PathBuf::from(&IpfsPath::new_from_url(&req.cache_path, ext))
                };
                #[cfg(not(target_arch = "wasm32"))]
                let cache_path = req.cache_path;
                processing_gltfs.insert(asset_server.load(cache_path), h.id());
            }
        }
        // the original never loaded, so a plain reload picks up the
        // repaired cache bytes (no need for the image-swap below)
        ProcessingAssetType::UnloadableGltf => asset_server.reload(req.base_path),
        ProcessingAssetType::Image => asset_server.reload(req.base_path),
        // the loaded image already is the transcode that was just cached; a request that
        // shared the entry still holds its own stashed transcode, now unneeded
        ProcessingAssetType::Ktx2Cache => drop_ktx2_result(req.ty, &req.base_path),
    }
}

fn pipe_events(
    mut channels: ResMut<Channels>,
    mut events: EventReader<AssetForProcessing>,
    asset_server: Res<AssetServer>,
    mut stats: ResMut<ImgReprocessStats>,
    mut debug_info: ResMut<DebugInfo>,
    debug_enabled: Res<DebugProcessingEnabled>,
    gltfs: Res<Assets<Gltf>>,
    std_mats: Res<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut processing_gltfs: Local<HashMap<Handle<Gltf>, AssetId<Gltf>>>,
    mut shared: Local<SharedEntries>,
    mut last_good: Local<u32>,
    mut max_bad: Local<u32>,
    tick: Res<FrameCount>,
) {
    for event in events.read() {
        stats.started += 1;
        match shared.admit(event.clone()) {
            Admission::Process(req) => {
                let _ = channels.req_sx.send(ProcessorRequest::Asset(req));
            }
            Admission::Wait => (),
            Admission::Written(req) => {
                stats.started -= 1;
                stats.processed += 1;
                follow_up(req, &asset_server, &mut processing_gltfs);
            }
        }
    }

    if stats.started == 0 {
        *last_good = tick.0;
    }

    while let Ok(res) = channels.resp_rx.try_recv() {
        *last_good = tick.0;
        let (req, written) = match res {
            Ok(req) => (req, true),
            Err(req) => (req, false),
        };
        let waiting = shared.settle(&req.cache_path, written);
        for req in std::iter::once(req).chain(waiting) {
            stats.started -= 1;
            if written {
                stats.processed += 1;
                follow_up(req, &asset_server, &mut processing_gltfs);
            } else {
                stats.failed += 1;
                drop_ktx2_result(req.ty, &req.base_path);
            }
        }
    }

    if tick.0 - *last_good > *max_bad {
        *max_bad = tick.0 - *last_good;
        debug!("max bad: {}", *max_bad);
    }

    if debug_enabled.0 {
        debug_info.info.insert("processing", format!("{stats:?}"));
    }

    let mut imgs_replaced = 0;
    // gltf reload doesn't work (bevy#18267), so manually overwrite all the images
    processing_gltfs.retain(|h_replace, id_orig| {
        let Some(gltf) = gltfs.get(*id_orig) else {
            return false;
        };

        match asset_server.load_state(h_replace) {
            bevy::asset::LoadState::NotLoaded => return true,
            bevy::asset::LoadState::Loading => return true,
            bevy::asset::LoadState::Failed(_) => return false,
            bevy::asset::LoadState::Loaded => (),
        };

        let Some(replace) = gltfs.get(h_replace) else {
            return true;
        };

        for (h_mat_replace, h_mat) in replace.materials.iter().zip(gltf.materials.iter()) {
            if let (Some(mat_replace), Some(mat)) =
                (std_mats.get(h_mat_replace), std_mats.get(h_mat))
            {
                for (h_replace, h_item) in [
                    (&mat_replace.base_color_texture, &mat.base_color_texture),
                    (&mat_replace.normal_map_texture, &mat.normal_map_texture),
                    (
                        &mat_replace.metallic_roughness_texture,
                        &mat.metallic_roughness_texture,
                    ),
                    (&mat_replace.emissive_texture, &mat.emissive_texture),
                ] {
                    if let (Some(h_replace_img), Some(h_img)) = (h_replace.clone(), h_item.clone())
                    {
                        let Some(img) = images.get(&h_replace_img) else {
                            continue;
                        };

                        let img = img.clone();
                        images.insert(h_img.id(), img.clone());
                        imgs_replaced += 1;
                    }
                }
            }
        }

        false
    });

    if imgs_replaced > 0 {
        debug!("replaced {} imgs", imgs_replaced);
        stats.swapped += imgs_replaced;
    }
}

/// The satellite tile fetch's wait for response headers, and for each body chunk after them.
const TILE_HEADERS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const TILE_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// Tiles are under a megabyte; anything this large is not one.
const TILE_MAX_BYTES: usize = 16 * 1024 * 1024;

/// Answers `SystemApi::GetSatelliteTile`: fetches the tile from the abgen CDN's satellite maps
/// and replies with its JPEG, base64-encoded. The path is validated before any request.
fn handle_satellite_tile(
    mut events: EventReader<SystemApi>,
    ipfs: Res<IpfsResource>,
    channels: Res<Channels>,
) {
    for event in events.read() {
        let SystemApi::GetSatelliteTile(path, reply) = event else {
            continue;
        };
        let reply = reply.clone();
        let Some(path) = crate::validate_satellite_tile_path(path) else {
            reply.send(Err("invalid satellite tile path".to_owned()));
            continue;
        };
        let url = common::base_domain::url(
            common::base_domain::Service::AbgenCdn,
            &format!("/SatelliteMaps/{path}"),
        );
        let client = ipfs.client();
        let req_sx = channels.req_sx.clone();

        IoTaskPool::get()
            .spawn_compat(async move {
                let result = fetch_satellite_tile(client, url, req_sx).await;
                reply.send(result);
            })
            .detach();
    }
}

// `req_sx` reaches the processor worker, which only the web engine converts on
#[cfg_attr(not(target_arch = "wasm32"), allow(unused_variables))]
async fn fetch_satellite_tile(
    client: reqwest::Client,
    url: String,
    req_sx: UnboundedSender<ProcessorRequest>,
) -> Result<String, String> {
    use base64::{engine::general_purpose::STANDARD, Engine};

    let body = download_satellite_tile(&client, &url).await?;

    // the conversion is tens of milliseconds: off the frame loop and the scene's thread
    #[cfg(not(target_arch = "wasm32"))]
    let jpeg = bevy::tasks::AsyncComputeTaskPool::get()
        .spawn(async move { crate::satellite_tile_jpeg(&body) })
        .await;
    #[cfg(target_arch = "wasm32")]
    let jpeg = {
        let (sx, rx) = tokio::sync::oneshot::channel();
        req_sx
            .send(ProcessorRequest::SatelliteTile(body, sx))
            .map_err(|_| "image processor is not running".to_owned())?;
        rx.await.map_err(|_| "image processor stopped".to_owned())?
    };

    jpeg.map(|jpeg| STANDARD.encode(jpeg))
        .map_err(|e| format!("satellite tile conversion failed: {e}"))
}

/// The tile's bytes, read chunk by chunk so a body over `TILE_MAX_BYTES` stops downloading at
/// the limit; a `Content-Length` over it is refused before the body is read.
async fn download_satellite_tile(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    use futures_lite::StreamExt;

    let response = platform::within(TILE_HEADERS_TIMEOUT, client.get(url).send())
        .await
        .ok_or("satellite tile request timed out")?
        .map_err(|e| format!("satellite tile request failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "satellite tile request returned {}",
            response.status()
        ));
    }
    if response
        .content_length()
        .is_some_and(|len| len > TILE_MAX_BYTES as u64)
    {
        return Err("satellite tile is too large".to_owned());
    }
    let mut stream = Box::pin(response.bytes_stream());
    let mut body = Vec::new();
    loop {
        match platform::within(TILE_IDLE_TIMEOUT, stream.next()).await {
            Some(Some(Ok(chunk))) => {
                if body.len() + chunk.len() > TILE_MAX_BYTES {
                    return Err("satellite tile is too large".to_owned());
                }
                body.extend_from_slice(&chunk);
            }
            Some(Some(Err(e))) => return Err(format!("satellite tile download failed: {e}")),
            Some(None) => return Ok(body),
            None => return Err("satellite tile download stalled".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(cache_path: &str, base_path: &'static str) -> AssetForProcessing {
        AssetForProcessing {
            cache_path: cache_path.to_owned(),
            base_path: AssetPath::parse(base_path).into_owned(),
            ty: ProcessingAssetType::Image,
        }
    }

    fn base_paths(reqs: &[AssetForProcessing]) -> Vec<String> {
        reqs.iter().map(|req| req.base_path.to_string()).collect()
    }

    #[test]
    fn paths_sharing_an_entry_are_processed_once_and_all_followed_up() {
        let mut shared = SharedEntries::default();
        assert!(matches!(
            shared.admit(request("hash", "a.png")),
            Admission::Process(_)
        ));
        assert!(matches!(
            shared.admit(request("hash", "a.png.png")),
            Admission::Wait
        ));
        // a different entry is independent
        assert!(matches!(
            shared.admit(request("other", "b.png")),
            Admission::Process(_)
        ));

        let waiting = shared.settle("hash", true);
        assert_eq!(base_paths(&waiting), ["a.png.png"]);

        // the entry holds processed bytes now: a later name is followed up, never reprocessed
        match shared.admit(request("hash", "c.png")) {
            Admission::Written(req) => assert_eq!(req.base_path.to_string(), "c.png"),
            other => panic!("expected Written, got {other:?}"),
        }
    }

    #[test]
    fn a_failed_entry_settles_its_waiters_and_is_processed_again() {
        let mut shared = SharedEntries::default();
        shared.admit(request("hash", "a.png"));
        shared.admit(request("hash", "a.png.png"));

        let waiting = shared.settle("hash", false);
        assert_eq!(base_paths(&waiting), ["a.png.png"]);

        assert!(matches!(
            shared.admit(request("hash", "a.png")),
            Admission::Process(_)
        ));
    }
}
