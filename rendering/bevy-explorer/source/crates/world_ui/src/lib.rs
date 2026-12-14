#![forbid(unsafe_code)]

use bevy::{
    asset::RenderAssetTransferPriority,
    prelude::*,
    render::{
        camera::{CameraProjection, RenderTarget, RenderTargetInfo},
        render_asset::RenderAssetUsages,
        render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages},
        renderer::RenderCapabilities,
        view::RenderLayers,
    },
};

pub fn spawn_world_ui_view(
    commands: &mut Commands,
    images: &mut Assets<Image>,
    existing_image: Option<&Handle<Image>>,
) -> (Entity, Handle<Image>) {
    let image = existing_image.cloned().unwrap_or_else(|| {
        let mut image = Image::new_fill(
            Extent3d {
                width: 16,
                height: 16,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[0, 0, 0, 0],
            TextureFormat::Bgra8UnormSrgb,
            RenderAssetUsages::all(),
        );
        image.data = None;
        image.texture_descriptor.usage |= TextureUsages::RENDER_ATTACHMENT;
        image.transfer_priority = RenderAssetTransferPriority::Immediate;
        images.add(image)
    });

    let camera = commands
        .spawn((
            Camera2d,
            // this camera only renders ui; keep world entities out of its visibility pass
            RenderLayers::none(),
            Camera {
                target: RenderTarget::Image(image.clone().into()),
                order: -1,
                is_active: true,
                clear_color: bevy::render::camera::ClearColorConfig::Custom(Color::NONE),
                ..Default::default()
            },
        ))
        .id();
    debug!("spawn");

    (camera, image)
}

/// Grow a view's `image` to fit `req_size`, at most the device's texture limit on each axis,
/// and point its `camera` at the new size this frame. A view never shrinks. Returns the
/// image's size afterwards, smaller than `req_size` when the limit truncated it, or `None`
/// when the image is not loaded. Without a `render_device` (headless tests) nothing limits it.
/// `images` is written, and so marked changed, only on a grow.
pub fn grow_world_ui_view(
    mut images: Mut<Assets<Image>>,
    image: AssetId<Image>,
    camera: Option<(Mut<Camera>, Mut<Projection>)>,
    req_size: UVec2,
    render_device: Option<&RenderCapabilities>,
) -> Option<UVec2> {
    let max_size = UVec2::splat(
        render_device
            .map(|d| d.limits().max_texture_dimension_2d)
            .unwrap_or(u32::MAX),
    );
    let current = images.get(image)?.size();
    let Some(new_size) = plan_resize(current, req_size, max_size) else {
        return Some(current);
    };
    images.get_mut(image)?.texture_descriptor.size = Extent3d {
        width: new_size.x,
        height: new_size.y,
        depth_or_array_layers: 1,
    };
    if let Some((mut camera, mut projection)) = camera {
        set_camera_target_size(&mut camera, &mut projection, new_size);
    }
    Some(new_size)
}

/// The size an image of `old_size` grows to for `req_size`, at most `max_size` on each axis, or
/// `None` when it keeps its size. An image never shrinks.
fn plan_resize(old_size: UVec2, req_size: UVec2, max_size: UVec2) -> Option<UVec2> {
    let new_size = req_size.min(max_size).max(old_size);
    (new_size != old_size).then_some(new_size)
}

/// Point a camera's computed target at `size` now, as bevy's `camera_system` would next frame.
/// Render targets grow after ui layout, and `camera_system` runs before it, so without this
/// the frame that first renders into the grown image has its main texture, ui projection and
/// final blit sized to the old image, and everything sampling the image sees a stretched frame.
fn set_camera_target_size(camera: &mut Camera, projection: &mut Projection, size: UVec2) {
    let scale_factor = match &camera.target {
        RenderTarget::Image(target) => target.scale_factor.0,
        _ => 1.0,
    };
    camera.computed.target_info = Some(RenderTargetInfo {
        physical_size: size,
        scale_factor,
    });
    if let Some(size) = camera.logical_viewport_size() {
        if size.x != 0.0 && size.y != 0.0 {
            projection.update(size.x, size.y);
            camera.computed.clip_from_view = projection.get_clip_from_view();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_resize_covers_cap_boundaries() {
        // A request of exactly the cap grows to it.
        assert_eq!(
            plan_resize(UVec2::new(16, 16), UVec2::new(256, 64), UVec2::splat(256)),
            Some(UVec2::new(256, 64))
        );
        // Capped X with steady Y produces no resize.
        assert_eq!(
            plan_resize(UVec2::new(256, 64), UVec2::new(512, 64), UVec2::splat(256)),
            None
        );
        // Capped X with growing Y resizes Y.
        assert_eq!(
            plan_resize(UVec2::new(256, 64), UVec2::new(512, 128), UVec2::splat(256)),
            Some(UVec2::new(256, 128))
        );
        // Existing size already larger than max_size never shrinks.
        assert_eq!(
            plan_resize(UVec2::new(16, 16), UVec2::new(32, 32), UVec2::splat(8)),
            None
        );
    }
}
