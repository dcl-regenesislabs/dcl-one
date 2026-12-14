use common::sync::MutexExt;
use std::cell::RefCell;

use bevy::{
    platform::collections::HashMap,
    prelude::*,
    render::{
        Render, RenderApp, RenderSet,
        render_asset::{RenderAssets, prepare_assets},
        render_resource::{Extent3d, TextureUsages},
        renderer::{RenderDevice, RenderQueue},
        texture::GpuImage,
    },
};
use futures_channel::mpsc::UnboundedReceiver;
use tokio::sync::mpsc::error::TryRecvError;
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::VideoFrame;

use super::{
    AvSource, HOST, HostCommand, MediaEvent, MediaId, MediaTarget, NEW_SOURCES, TARGETS, send_host,
    send_target,
};
use crate::{AVCommand, VideoData, VideoFrame as AvFrame};

pub struct HtmlMediaPlugin;

impl Plugin for HtmlMediaPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MediaEventReceiver>()
            .init_resource::<AvSources>()
            .add_systems(PreUpdate, serve_av_sources);

        let (sx, rx) = tokio::sync::mpsc::unbounded_channel();
        let _ = TARGETS.set(sx);
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app
                .insert_resource(MediaTargetReceiver(rx))
                .init_resource::<MediaTargets>()
                .add_systems(
                    Render,
                    // before the gpu images are (re)prepared, so a material rebind the same
                    // frame binds the texture the copy resized
                    perform_video_copies
                        .in_set(RenderSet::PrepareAssets)
                        .before(prepare_assets::<GpuImage>),
                );
        } else {
            error!("No RenderApp, HtmlMedia will not work.");
        }
    }

    /// Runs on the render worker: listens for the frames the page transfers here and its
    /// clears.
    fn finish(&self, _app: &mut App) {
        let Ok(global) = js_sys::global().dyn_into::<web_sys::DedicatedWorkerGlobalScope>() else {
            return;
        };
        let on_message =
            Closure::<dyn FnMut(web_sys::MessageEvent)>::new(|event: web_sys::MessageEvent| {
                let data = event.data();
                let kind = js_sys::Reflect::get(&data, &"type".into())
                    .ok()
                    .and_then(|t| t.as_string());
                let id = || {
                    js_sys::Reflect::get(&data, &"id".into())
                        .ok()
                        .and_then(|id| id.as_f64())
                        .unwrap_or_default() as MediaId
                };
                match kind.as_deref() {
                    Some("VIDEO_FRAME") => {
                        if let Ok(frame) = js_sys::Reflect::get(&data, &"frame".into())
                            .and_then(|frame| frame.dyn_into::<VideoFrame>())
                        {
                            media_render_frame(id(), Some(frame));
                        }
                    }
                    Some("VIDEO_CLEAR") => media_render_frame(id(), None),
                    _ => (),
                }
            });
        if let Err(e) =
            global.add_event_listener_with_callback("message", on_message.as_ref().unchecked_ref())
        {
            error!("html media: cannot listen for video frames: {e:?}");
        }
        on_message.forget();
    }
}

/// The page's event receiver, taken once the page has installed the host.
#[derive(Resource, Default)]
struct MediaEventReceiver(Option<UnboundedReceiver<MediaEvent>>);

#[derive(Resource, Default)]
struct AvSources(HashMap<MediaId, AvSource>);

/// Relays the open sources' commands to the page and the page's events back as [`VideoData`].
fn serve_av_sources(mut sources: ResMut<AvSources>, mut receiver: ResMut<MediaEventReceiver>) {
    for source in NEW_SOURCES.lock_ignore_poison().drain(..) {
        sources.0.insert(source.id, source);
    }

    sources.0.retain(|id, source| {
        loop {
            match source.commands.try_recv() {
                Ok(AVCommand::Dispose) | Err(TryRecvError::Disconnected) => {
                    info!("media {id} released");
                    send_host(HostCommand::Drop(*id));
                    send_target(*id, None);
                    break false;
                }
                Ok(command) => send_host(HostCommand::Command(*id, command)),
                Err(TryRecvError::Empty) => break true,
            }
        }
    });

    if receiver.0.is_none() {
        receiver.0 = HOST
            .get()
            .and_then(|host| host.events.lock_ignore_poison().take());
    }
    let Some(receiver) = receiver.0.as_mut() else {
        return;
    };
    while let Ok(event) = receiver.try_recv() {
        match event {
            MediaEvent::State {
                id,
                state,
                duration,
            } => {
                if let Some(source) = sources.0.get_mut(&id) {
                    // a NaN duration (no source attached) is not recorded
                    if !duration.is_nan() && source.duration != duration {
                        source.duration = duration;
                        source.send_info();
                    }
                    source.send_state(state);
                }
            }
            MediaEvent::Retry { id, status } => {
                if let Some(source) = sources.0.get(&id) {
                    source.retry_sender.send_replace(status);
                }
            }
            MediaEvent::Frame {
                id,
                media_time,
                width,
                height,
            } => {
                if let Some(source) = sources.0.get_mut(&id) {
                    if source.size != Some((width, height)) {
                        source.size = Some((width, height));
                        source.send_info();
                    }
                    source.send(VideoData::Frame(AvFrame {}, media_time));
                }
            }
        }
    }
}

// Render worker side.

thread_local! {
    /// Frames the page transferred to this worker, newest last; `None` clears the image.
    static FRAMES: RefCell<Vec<(MediaId, Option<VideoFrame>)>> = const { RefCell::new(Vec::new()) };
}

/// A `VIDEO_FRAME` (`Some`) or `VIDEO_CLEAR` (`None`) message the page posted to the render
/// worker.
fn media_render_frame(id: MediaId, frame: Option<VideoFrame>) {
    FRAMES.with(|frames| frames.borrow_mut().push((id, frame)));
}

#[derive(Resource)]
struct MediaTargetReceiver(tokio::sync::mpsc::UnboundedReceiver<MediaTarget>);

#[derive(Resource, Default)]
struct MediaTargets(HashMap<MediaId, AssetId<Image>>);

fn perform_video_copies(
    mut target_updates: ResMut<MediaTargetReceiver>,
    mut targets: ResMut<MediaTargets>,
    mut images: ResMut<RenderAssets<GpuImage>>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
) {
    while let Ok(MediaTarget { id, target }) = target_updates.0.try_recv() {
        match target {
            Some(target) => {
                targets.0.insert(id, target);
            }
            None => {
                targets.0.remove(&id);
            }
        }
    }

    // Only the newest frame (or clear) per media is worth copying.
    let mut latest: HashMap<MediaId, Option<VideoFrame>> = HashMap::default();
    for (id, frame) in FRAMES.with(|frames| std::mem::take(&mut *frames.borrow_mut())) {
        if let Some(Some(prev)) = latest.insert(id, frame) {
            prev.close();
        }
    }

    for (id, frame) in latest.drain() {
        let Some(gpu_image) = targets
            .0
            .get(&id)
            .and_then(|target| images.get_mut(*target))
        else {
            debug!("media {id}: no target image yet");
            if let Some(frame) = frame {
                frame.close();
            }
            continue;
        };
        let Some(frame) = frame else {
            clear_image(gpu_image, &render_queue);
            continue;
        };
        let visible_rect = frame.visible_rect().unwrap();
        let size = Extent3d {
            width: visible_rect.width() as u32,
            height: visible_rect.height() as u32,
            depth_or_array_layers: 1,
        };

        if gpu_image.size != size {
            // Size the image to the frame here; the main world's image only follows suit
            // (`VideoData::Info`), it never re-uploads a video image.
            debug!("media {id}: resize {:?} -> {size:?}", gpu_image.size);
            let mut descriptor = gpu_image.texture_descriptor.clone();
            descriptor.size = size;
            descriptor.usage |= TextureUsages::COPY_DST | TextureUsages::RENDER_ATTACHMENT;
            let texture = render_device.create_texture(&descriptor);
            gpu_image.texture_view = match &gpu_image.texture_view_descriptor {
                Some(view_descriptor) => texture.create_view(view_descriptor),
                None => texture.create_view(&Default::default()),
            };
            gpu_image.texture = texture;
            gpu_image.texture_descriptor = descriptor;
            gpu_image.size = size;
        }

        trace!(
            "media {id} -> {:?} perform {size:?}",
            gpu_image.texture_view
        );

        // `VideoFrame::clone` is WebCodecs' (a new frame); this is the JS handle.
        let frame_handle = Clone::clone(&frame);
        render_queue.copy_external_image_to_texture(
            &wgpu::CopyExternalImageSourceInfo {
                source: wgpu::ExternalImageSource::VideoFrame(frame),
                origin: wgpu::Origin2d {
                    x: visible_rect.x() as u32,
                    y: visible_rect.y() as u32,
                },
                flip_y: false,
            },
            wgpu::CopyExternalImageDestInfo {
                texture: &gpu_image.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
                premultiplied_alpha: false, // Video frames are not typically premultiplied.
                color_space: wgpu::PredefinedColorSpace::Srgb,
            },
            size,
        );

        frame_handle.close();
    }
}

/// Fills a video image with opaque black.
fn clear_image(gpu_image: &GpuImage, render_queue: &RenderQueue) {
    // video images are 4 bytes a texel (`Rgba8UnormSrgb`)
    if gpu_image.texture_descriptor.format.block_copy_size(None) != Some(4) {
        return;
    }
    // written in strips from one small buffer: a whole 4K image would be 33 MB of wasm memory
    const STRIP_ROWS: u32 = 16;
    let Extent3d { width, height, .. } = gpu_image.size;
    let black = [0u8, 0, 0, 255].repeat((width * STRIP_ROWS.min(height)) as usize);
    for y in (0..height).step_by(STRIP_ROWS as usize) {
        let rows = STRIP_ROWS.min(height - y);
        render_queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &gpu_image.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            &black[..(width * rows * 4) as usize],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(rows),
            },
            Extent3d {
                width,
                height: rows,
                depth_or_array_layers: 1,
            },
        );
    }
}
