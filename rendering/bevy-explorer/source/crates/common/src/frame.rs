//! A frame read back from the GPU, scaled and encoded. `/screenshot`, `/texture_camera_screenshot`
//! and the camera reel's photo all go through here, so a frame is read, scaled and encoded by one
//! rule.

use bevy::{
    prelude::*,
    render::{
        render_resource::TextureFormat,
        view::screenshot::{Screenshot, ScreenshotCaptured},
    },
};
use image::{codecs::jpeg::JpegEncoder, imageops::FilterType, DynamicImage, ImageFormat};
use tokio::sync::oneshot;

/// The JPEG quality of a captured frame and of a saved photo.
pub const JPEG_QUALITY: u8 = 75;

/// How a frame is scaled before it is encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scale {
    /// As it was read back.
    Full,
    /// Down to fit this box, keeping its shape. A frame that already fits is left alone: a frame
    /// is never scaled up to a box.
    Within { width: u32, height: u32 },
    /// To exactly this size, up or down.
    Exact { width: u32, height: u32 },
}

impl Scale {
    /// At most `width` wide, whatever the height.
    pub fn max_width(width: u32) -> Self {
        Self::Within {
            width,
            height: u32::MAX,
        }
    }

    pub fn apply(self, image: DynamicImage) -> DynamicImage {
        match self {
            Self::Within { width, height } if image.width() > width || image.height() > height => {
                image.resize(width, height, FilterType::Triangle)
            }
            Self::Exact { width, height } if (image.width(), image.height()) != (width, height) => {
                image.resize_exact(width, height, FilterType::Triangle)
            }
            _ => image,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Png,
    /// JPEG at this quality; alpha is dropped.
    Jpeg(u8),
}

impl Encoding {
    /// The extension of a file encoded this way, which is also the name a reply gives the format.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg(_) => "jpg",
        }
    }
}

/// Ask for `shot` at the end of the frame. The receiver yields the frame once it is read back,
/// and closes if it never is.
pub fn read_back(commands: &mut Commands, shot: Screenshot) -> oneshot::Receiver<Image> {
    let (sender, receiver) = oneshot::channel();
    let mut sender = Some(sender);
    commands
        .spawn(shot)
        .observe(move |mut trigger: Trigger<ScreenshotCaptured>| {
            if let Some(sender) = sender.take() {
                let _ = sender.send(std::mem::take(&mut trigger.0));
            }
        });
    receiver
}

/// The pixels of a frame that was read back. A 16-bit float frame (a texture camera drawn with no
/// tonemapping curve, see `texture_camera`) holds linear light: it comes out as the 8-bit sRGB
/// frame the same picture is on an sRGB target, with brightness above white cut off.
pub fn pixels(frame: Image) -> Result<DynamicImage, String> {
    if frame.texture_descriptor.format == TextureFormat::Rgba16Float {
        return linear_float_pixels(&frame);
    }
    frame
        .try_into_dynamic()
        .map_err(|e| format!("the frame cannot be read: {e:?}"))
}

fn linear_float_pixels(frame: &Image) -> Result<DynamicImage, String> {
    let data = frame
        .data
        .as_ref()
        .ok_or("the frame cannot be read: it holds no pixels")?;
    let bytes = data
        .as_chunks::<2>()
        .0
        .iter()
        .enumerate()
        .map(|(index, half)| {
            let value = half::f16::from_le_bytes(*half).to_f32();
            // a pixel's fourth value is its alpha, which is not light
            let encoded = if index % 4 == 3 {
                value
            } else {
                Srgba::gamma_function_inverse(value)
            };
            // not a number becomes 0
            (encoded.clamp(0.0, 1.0) * 255.0).round() as u8
        })
        .collect();
    image::RgbaImage::from_raw(frame.width(), frame.height(), bytes)
        .map(DynamicImage::ImageRgba8)
        .ok_or_else(|| "the frame cannot be read: its size does not match its pixels".to_owned())
}

pub fn encode(image: &DynamicImage, encoding: Encoding) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    match encoding {
        Encoding::Png => image
            .write_to(&mut std::io::Cursor::new(&mut bytes), ImageFormat::Png)
            .map_err(|e| format!("PNG encode failed: {e}"))?,
        Encoding::Jpeg(quality) => {
            let mut encoder = JpegEncoder::new_with_quality(&mut bytes, quality);
            match image.as_rgb8() {
                Some(rgb) => encoder.encode_image(rgb),
                None => encoder.encode_image(&image.to_rgb8()),
            }
            .map_err(|e| format!("JPEG encode failed: {e}"))?
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32) -> DynamicImage {
        DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            width,
            height,
            image::Rgba([255, 0, 0, 255]),
        ))
    }

    fn size(image: &DynamicImage) -> (u32, u32) {
        (image.width(), image.height())
    }

    /// A texture camera with no tonemapping curve draws to a 16-bit float texture.
    #[test]
    fn a_linear_float_frame_is_read_as_srgb() {
        use bevy::{
            asset::RenderAssetUsages,
            render::render_resource::{Extent3d, TextureDimension},
        };

        // linear 1, 0.5 and 4 (above white) at alpha 0.5, then a clear pixel
        let halves: [u16; 8] = [0x3c00, 0x3800, 0x4400, 0x3800, 0, 0, 0, 0];
        let frame = Image::new(
            Extent3d {
                width: 2,
                height: 1,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            halves.iter().flat_map(|half| half.to_le_bytes()).collect(),
            TextureFormat::Rgba16Float,
            RenderAssetUsages::default(),
        );

        let read = pixels(frame).unwrap().into_rgba8();
        // 0.5 in linear light is 188 in sRGB; alpha is kept as it is
        assert_eq!(read.get_pixel(0, 0).0, [255, 188, 255, 128]);
        assert_eq!(read.get_pixel(1, 0).0, [0, 0, 0, 0]);
    }

    #[test]
    fn a_box_scales_a_frame_down_and_never_up() {
        assert_eq!(size(&Scale::max_width(64).apply(image(320, 160))), (64, 32));
        assert_eq!(size(&Scale::max_width(64).apply(image(48, 24))), (48, 24));
        // the taller side decides
        let fit = Scale::Within {
            width: 64,
            height: 64,
        };
        assert_eq!(size(&fit.apply(image(160, 320))), (32, 64));
        assert_eq!(size(&fit.apply(image(64, 20))), (64, 20));
        assert_eq!(size(&Scale::Full.apply(image(320, 160))), (320, 160));
    }

    #[test]
    fn an_exact_size_scales_either_way() {
        let exact = Scale::Exact {
            width: 100,
            height: 50,
        };
        assert_eq!(size(&exact.apply(image(320, 160))), (100, 50));
        assert_eq!(size(&exact.apply(image(40, 40))), (100, 50));
    }

    #[test]
    fn each_encoding_writes_its_format() {
        let png = encode(&image(8, 8), Encoding::Png).unwrap();
        assert_eq!(&png[1..4], b"PNG");
        // an image with alpha and one without both encode as JPEG
        let jpeg = encode(&image(8, 8), Encoding::Jpeg(JPEG_QUALITY)).unwrap();
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        let rgb = DynamicImage::ImageRgb8(image(8, 8).to_rgb8());
        let decoded = image::load_from_memory(&encode(&rgb, Encoding::Jpeg(60)).unwrap()).unwrap();
        assert_eq!(size(&decoded), (8, 8));
    }
}
