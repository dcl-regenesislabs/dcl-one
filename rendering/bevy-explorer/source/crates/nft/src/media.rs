//! What an NFT's `image_url` holds, told by the bytes it starts with: a still image, an animated
//! GIF or WebP the engine decodes, or a video the av players play. `animation_url` is never read.
//! OpenSea's image CDN serves a GIF token's `.gif` as an animated WebP, so both formats animate.
//! Both loaders read through the `ipfs` reader, so an NFT's file shares its cache and request
//! slots with every other asset.

use std::{
    io::Cursor,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use bevy::{
    asset::{io::Reader, AssetLoader, LoadContext, RenderAssetUsages},
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
    tasks::AsyncComputeTaskPool,
};
use image::{
    codecs::{gif::GifDecoder, webp::WebPDecoder},
    imageops::FilterType,
    AnimationDecoder, Frames, ImageDecoder, ImageError, ImageFormat, Limits, RgbaImage,
};

/// The extension of an NFT's media kind load: the first [`MEDIA_PREFIX_BYTES`] of its file.
pub(crate) const MEDIA_KIND_EXTENSION: &str = "nftmedia";
/// The extension of an NFT's animation load: its whole file, decoded.
pub(crate) const ANIMATION_EXTENSION: &str = "nftanim";
/// How many first bytes tell an NFT's media: a WebP's header up to its feature flags is 21, an
/// MP4's `ftyp` box name ends at 8.
pub(crate) const MEDIA_PREFIX_BYTES: usize = 32;

/// The largest GIF or WebP the engine decodes.
pub(crate) const MAX_ANIMATION_SOURCE_BYTES: usize = 32 * 1024 * 1024;
/// The largest canvas side an animation may declare. Its frames are composited at that size
/// before they are scaled down, so a larger one is not decoded.
pub(crate) const MAX_ANIMATION_CANVAS: u32 = 4096;
/// The decoded RGBA bytes one animation may keep.
pub(crate) const ANIMATION_FRAME_BUDGET: usize = 48 * 1024 * 1024;
/// The decoded RGBA bytes every animation together may keep.
pub(crate) const ANIMATION_TOTAL_BUDGET: usize = 256 * 1024 * 1024;
/// What the decoder may allocate at once for one frame: the canvas, the previous frame it
/// composites over, and the frame's own rectangle.
const ANIMATION_DECODE_ALLOC: u64 = 3 * (MAX_ANIMATION_CANVAS as u64).pow(2) * 4;
/// The most frames an animation may have; one with more shows its first frame.
pub(crate) const MAX_ANIMATION_FRAMES: usize = 1000;
/// The most canvas pixels an animation may composite over all its frames (frames times canvas
/// area): every frame is composited at the full canvas before it is scaled down, so this bounds
/// the decoding work. 1000 frames of 512x512.
pub(crate) const MAX_ANIMATION_COMPOSITED_PIXELS: u64 = 1000 * 512 * 512;
/// The longest side a decoded frame starts at; halved while the frames don't fit.
const ANIMATION_MAX_SIDE: u32 = 512;
/// The shortest longest-side a frame is halved to before an animation shows its first frame.
const ANIMATION_MIN_SIDE: u32 = 64;
/// Browsers show a frame with a delay of 10 ms or less for 100 ms, and animations are made for
/// them.
const SHORT_FRAME_DELAY: Duration = Duration::from_millis(10);
const DEFAULT_FRAME_DELAY: Duration = Duration::from_millis(100);

/// The frames of an animation, all the same size, in one immutable buffer, with one delay per
/// frame. Built only by the decoders here, which guarantee at least one frame.
pub(crate) struct AnimatedFrames {
    width: u32,
    height: u32,
    /// Every frame's RGBA8 pixels, one after the other.
    pixels: Box<[u8]>,
    /// How long each frame shows.
    delays: Box<[Duration]>,
}

impl AnimatedFrames {
    pub(crate) fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub(crate) fn len(&self) -> usize {
        self.delays.len()
    }

    pub(crate) fn bytes(&self) -> usize {
        self.pixels.len()
    }

    pub(crate) fn frame(&self, index: usize) -> &[u8] {
        let frame_len = self.pixels.len() / self.delays.len();
        &self.pixels[index * frame_len..(index + 1) * frame_len]
    }

    pub(crate) fn delay(&self, index: usize) -> Duration {
        self.delays[index]
    }

    /// The first frame alone.
    fn into_first(self) -> Self {
        let frame_len = self.pixels.len() / self.delays.len();
        Self {
            width: self.width,
            height: self.height,
            pixels: self.pixels[..frame_len].into(),
            delays: self.delays[..1].into(),
        }
    }
}

/// What an NFT's file holds, told by its first bytes.
#[derive(Asset, TypePath, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NftMediaKind {
    /// An image the image loader draws.
    Still,
    /// A GIF. The image loader reads none, so only its animation draws it.
    Gif,
    /// A WebP with the animation flag. The image loader draws its first frame.
    Animated,
    /// An MP4 (an ISO media `ftyp` box) or a WebM (an EBML header).
    Video,
}

impl NftMediaKind {
    pub(crate) fn sniff(prefix: &[u8]) -> Self {
        if prefix.starts_with(b"GIF87a") || prefix.starts_with(b"GIF89a") {
            Self::Gif
        } else if webp_is_animated(prefix) {
            Self::Animated
        } else if prefix.get(4..8) == Some(b"ftyp") || prefix.starts_with(&[0x1a, 0x45, 0xdf, 0xa3])
        {
            Self::Video
        } else {
            Self::Still
        }
    }
}

/// The bytes of a WebP header up to its feature flags: `RIFF`, the size, `WEBP`, the `VP8X`
/// chunk header and its flags byte.
const WEBP_HEADER_BYTES: usize = 21;

/// Whether a WebP header has the extended format's animation flag.
pub(crate) fn webp_is_animated(header: &[u8]) -> bool {
    header.len() >= WEBP_HEADER_BYTES
        && &header[0..4] == b"RIFF"
        && &header[8..12] == b"WEBP"
        && &header[12..16] == b"VP8X"
        && header[20] & 0x02 != 0
}

/// Reads an NFT's media kind from the first bytes of its file ([`MEDIA_KIND_EXTENSION`]).
#[derive(Default)]
pub(crate) struct NftMediaKindLoader;

impl AssetLoader for NftMediaKindLoader {
    type Asset = NftMediaKind;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _: &(),
        _: &mut LoadContext<'_>,
    ) -> Result<NftMediaKind, std::io::Error> {
        let mut prefix = Vec::with_capacity(MEDIA_PREFIX_BYTES);
        reader.read_to_end(&mut prefix).await?;
        Ok(NftMediaKind::sniff(&prefix))
    }

    fn extensions(&self) -> &[&str] {
        &[MEDIA_KIND_EXTENSION]
    }
}

/// An NFT's animation: its frames, the image they are drawn into (the labeled asset `frame`),
/// and the bytes they hold against [`ANIMATION_TOTAL_BUDGET`]. One that didn't animate (a single
/// frame, past a limit or past the total budget) keeps its first frame only and holds nothing.
#[derive(Asset, TypePath)]
pub(crate) struct NftAnimation {
    pub(crate) frames: AnimatedFrames,
    pub(crate) image: Handle<Image>,
    /// Why it shows its first frame only, when it does.
    pub(crate) still: Option<NotAnimated>,
    _reservation: Option<AnimationReservation>,
}

impl NftAnimation {
    pub(crate) fn animates(&self) -> bool {
        self.frames.len() > 1
    }

    #[cfg(test)]
    pub(crate) fn for_test(frames: AnimatedFrames, image: Handle<Image>) -> Self {
        Self {
            frames,
            image,
            still: None,
            _reservation: None,
        }
    }
}

/// Decodes an NFT's animation ([`ANIMATION_EXTENSION`]) on the async compute pool, under the
/// per-animation and total budgets.
pub(crate) struct NftAnimationLoader {
    budget: AnimationBudget,
}

impl FromWorld for NftAnimationLoader {
    fn from_world(world: &mut World) -> Self {
        Self {
            budget: world.get_resource_or_init::<AnimationBudget>().clone(),
        }
    }
}

impl AssetLoader for NftAnimationLoader {
    type Asset = NftAnimation;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _: &(),
        load_context: &mut LoadContext<'_>,
    ) -> Result<NftAnimation, std::io::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        if bytes.len() > MAX_ANIMATION_SOURCE_BYTES {
            return Err(std::io::Error::other(
                "larger than the animation source limit",
            ));
        }
        let (frames, still) = AsyncComputeTaskPool::get()
            .spawn(async move { decode_or_first_frame(&bytes, ANIMATION_FRAME_BUDGET) })
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        // past the total budget it shows its first frame
        let (frames, still, reservation) = match still {
            Some(still) => (frames, Some(still), None),
            None => match self.budget.reserve(frames.bytes()) {
                Some(reservation) => (frames, None, Some(reservation)),
                None => (
                    frames.into_first(),
                    Some(NotAnimated::OverTotalBudget),
                    None,
                ),
            },
        };
        let image = load_context.add_labeled_asset("frame".to_owned(), frame_image(&frames, 0));
        Ok(NftAnimation {
            frames,
            image,
            still,
            _reservation: reservation,
        })
    }

    fn extensions(&self) -> &[&str] {
        &[ANIMATION_EXTENSION]
    }
}

/// An image holding one frame, which later frames are copied into.
pub(crate) fn frame_image(frames: &AnimatedFrames, index: usize) -> Image {
    let (width, height) = frames.size();
    Image::new(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        frames.frame(index).to_vec(),
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::all(),
    )
}

/// The animation, or its first frame alone when it has one frame or passes a limit; an error
/// only when the bytes give no frame at all.
pub(crate) fn decode_or_first_frame(
    bytes: &[u8],
    budget: usize,
) -> Result<(AnimatedFrames, Option<NotAnimated>), NotAnimated> {
    match decode(bytes, budget, false) {
        Ok(frames) if frames.len() > 1 => Ok((frames, None)),
        Ok(frames) => Ok((frames, Some(NotAnimated::SingleFrame))),
        Err(e @ (NotAnimated::OverBudget | NotAnimated::TooMuchWork)) => {
            decode(bytes, budget, true).map(|first| (first, Some(e)))
        }
        Err(e) => Err(e),
    }
}

/// Why bytes don't make an animation; every case is drawn as a still image.
#[derive(Debug)]
pub(crate) enum NotAnimated {
    /// Neither a GIF nor a WebP.
    UnrecognisedFormat,
    /// A GIF or WebP with one frame.
    SingleFrame,
    /// A canvas side above [`MAX_ANIMATION_CANVAS`].
    CanvasTooLarge,
    /// Frames that don't fit the budget even at [`ANIMATION_MIN_SIDE`].
    OverBudget,
    /// More than [`MAX_ANIMATION_FRAMES`] frames, or more than
    /// [`MAX_ANIMATION_COMPOSITED_PIXELS`] to composite.
    TooMuchWork,
    /// Frames that fit their own budget, but not the total one.
    OverTotalBudget,
    Invalid(ImageError),
}

impl std::fmt::Display for NotAnimated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotAnimated::UnrecognisedFormat => write!(f, "neither a GIF nor a WebP"),
            NotAnimated::SingleFrame => write!(f, "a single frame"),
            NotAnimated::CanvasTooLarge => write!(f, "a canvas larger than the animation limit"),
            NotAnimated::OverBudget => write!(f, "frames over the animation budget"),
            NotAnimated::TooMuchWork => write!(f, "more frames than the decoding limit"),
            NotAnimated::OverTotalBudget => write!(f, "past the total animation budget"),
            NotAnimated::Invalid(e) => write!(f, "{e}"),
        }
    }
}

/// The frames of a GIF or WebP, or only its first frame with `only_first`. An error for a single
/// frame only when the WebP header says it is a still, which the image loader draws.
fn decode(bytes: &[u8], budget: usize, only_first: bool) -> Result<AnimatedFrames, NotAnimated> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_ANIMATION_CANVAS);
    limits.max_image_height = Some(MAX_ANIMATION_CANVAS);
    limits.max_alloc = Some(ANIMATION_DECODE_ALLOC);

    let (canvas, frames) = match image::guess_format(bytes) {
        Ok(ImageFormat::Gif) => {
            let mut decoder = GifDecoder::new(Cursor::new(bytes)).map_err(NotAnimated::Invalid)?;
            check_canvas(decoder.dimensions())?;
            decoder.set_limits(limits).map_err(NotAnimated::Invalid)?;
            (decoder.dimensions(), decoder.into_frames())
        }
        Ok(ImageFormat::WebP) => {
            let mut decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(NotAnimated::Invalid)?;
            if !decoder.has_animation() {
                return Err(NotAnimated::SingleFrame);
            }
            check_canvas(decoder.dimensions())?;
            decoder.set_limits(limits).map_err(NotAnimated::Invalid)?;
            (decoder.dimensions(), decoder.into_frames())
        }
        _ => return Err(NotAnimated::UnrecognisedFormat),
    };
    decode_frames(frames, canvas, budget, only_first)
}

fn check_canvas((width, height): (u32, u32)) -> Result<(), NotAnimated> {
    if width > MAX_ANIMATION_CANVAS || height > MAX_ANIMATION_CANVAS {
        Err(NotAnimated::CanvasTooLarge)
    } else {
        Ok(())
    }
}

/// Decodes every frame, or the first with `only_first`, composited to the full canvas, at a size
/// where all of them fit in `budget` bytes, into one buffer: each frame is appended as it is
/// decoded, so the frames are held once. Frames start with their longest side at most
/// [`ANIMATION_MAX_SIDE`] and are halved while they don't fit.
fn decode_frames(
    mut decoded: Frames,
    canvas: (u32, u32),
    budget: usize,
    only_first: bool,
) -> Result<AnimatedFrames, NotAnimated> {
    let mut side = ANIMATION_MAX_SIDE;
    let (mut width, mut height) = fit(canvas, side);
    let mut pixels: Vec<u8> = Vec::new();
    let mut delays: Vec<Duration> = Vec::new();
    let canvas_area = canvas.0 as u64 * canvas.1 as u64;

    loop {
        if only_first && !delays.is_empty() {
            break;
        }
        // each frame is composited at the full canvas, so the work is bounded before it is done
        if !may_decode_another(delays.len(), canvas_area) {
            if decoded.next().is_some() {
                return Err(NotAnimated::TooMuchWork);
            }
            break;
        }
        let Some(frame) = decoded.next() else {
            break;
        };
        let frame = frame.map_err(NotAnimated::Invalid)?;
        let (numer, denom) = frame.delay().numer_denom_ms();
        let delay = Duration::from_secs_f64(numer as f64 / denom.max(1) as f64 / 1000.0);
        delays.push(if delay <= SHORT_FRAME_DELAY {
            DEFAULT_FRAME_DELAY
        } else {
            delay
        });
        // halve before appending, so the buffer never grows past the budget
        while pixels.len() + width as usize * height as usize * 4 > budget {
            if side / 2 < ANIMATION_MIN_SIDE {
                return Err(NotAnimated::OverBudget);
            }
            side /= 2;
            let (smaller_width, smaller_height) = fit(canvas, side);
            pixels = shrink(&pixels, (width, height), (smaller_width, smaller_height));
            (width, height) = (smaller_width, smaller_height);
        }
        let frame = scale(frame.into_buffer(), width, height);
        // grow by doubling, as a Vec does, but never past the budget
        let needed = pixels.len() + frame.as_raw().len();
        if needed > pixels.capacity() {
            let capacity = (pixels.capacity() * 2).clamp(needed, budget.max(needed));
            pixels.reserve_exact(capacity - pixels.len());
        }
        pixels.extend_from_slice(frame.as_raw());
    }

    if delays.is_empty() {
        return Err(NotAnimated::SingleFrame);
    }
    Ok(AnimatedFrames {
        width,
        height,
        pixels: pixels.into_boxed_slice(),
        delays: delays.into_boxed_slice(),
    })
}

/// Every frame in `pixels`, each `from` in size, scaled to `to`, into a new buffer.
fn shrink(pixels: &[u8], from: (u32, u32), to: (u32, u32)) -> Vec<u8> {
    let frame_len = from.0 as usize * from.1 as usize * 4;
    let mut smaller =
        Vec::with_capacity(pixels.len() / frame_len * to.0 as usize * to.1 as usize * 4);
    for frame in pixels.chunks_exact(frame_len) {
        let image = RgbaImage::from_raw(from.0, from.1, frame.to_vec())
            .expect("chunks_exact yields whole frames of `from`'s size");
        smaller.extend_from_slice(scale(image, to.0, to.1).as_raw());
    }
    smaller
}

/// Whether a frame past `decoded` frames fits the frame and compositing limits.
fn may_decode_another(decoded: usize, canvas_area: u64) -> bool {
    decoded < MAX_ANIMATION_FRAMES
        && (decoded as u64 + 1) * canvas_area <= MAX_ANIMATION_COMPOSITED_PIXELS
}

/// `dims` scaled so its longest side is at most `side`, keeping the aspect ratio.
fn fit((width, height): (u32, u32), side: u32) -> (u32, u32) {
    let longest = width.max(height).max(1);
    if longest <= side {
        return (width.max(1), height.max(1));
    }
    let scale = side as f64 / longest as f64;
    (
        ((width as f64 * scale).round() as u32).max(1),
        ((height as f64 * scale).round() as u32).max(1),
    )
}

fn scale(image: RgbaImage, width: u32, height: u32) -> RgbaImage {
    if image.dimensions() == (width, height) {
        image
    } else {
        image::imageops::resize(&image, width, height, FilterType::Triangle)
    }
}

/// The decoded bytes the animations hold, against [`ANIMATION_TOTAL_BUDGET`].
#[derive(Resource, Clone, Default)]
pub(crate) struct AnimationBudget(Arc<AtomicUsize>);

impl AnimationBudget {
    /// Holds `bytes` while the returned guard lives, or `None` when they would pass the budget.
    pub(crate) fn reserve(&self, bytes: usize) -> Option<AnimationReservation> {
        let mut held = self.0.load(Ordering::SeqCst);
        loop {
            let total = held
                .checked_add(bytes)
                .filter(|total| *total <= ANIMATION_TOTAL_BUDGET)?;
            match self
                .0
                .compare_exchange_weak(held, total, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => break,
                Err(now) => held = now,
            }
        }
        Some(AnimationReservation {
            budget: self.0.clone(),
            bytes,
        })
    }

    pub(crate) fn held(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

pub(crate) struct AnimationReservation {
    budget: Arc<AtomicUsize>,
    bytes: usize,
}

impl Drop for AnimationReservation {
    fn drop(&mut self) {
        self.budget.fetch_sub(self.bytes, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{codecs::gif::GifEncoder, Delay, Frame, Rgba};

    fn gif(frames: usize, side: u32, delay_ms: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut out);
            encoder
                .encode_frames((0..frames).map(|i| {
                    let shade = (i * 40 % 255) as u8;
                    Frame::from_parts(
                        RgbaImage::from_pixel(side, side, Rgba([shade, 0, 0, 255])),
                        0,
                        0,
                        Delay::from_numer_denom_ms(delay_ms, 1),
                    )
                }))
                .unwrap();
        }
        out
    }

    /// A GIF whose logical screen declares `width`x`height`, with one 1x1 frame.
    fn gif_declaring(width: u16, height: u16) -> Vec<u8> {
        let mut out = b"GIF89a".to_vec();
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.extend_from_slice(&[0x80, 0, 0, 0, 0, 0, 0xff, 0xff, 0xff]);
        out.extend_from_slice(&[0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0x02, 0x02, 0x44, 0x01, 0]);
        out.push(0x3b);
        out
    }

    fn animated_webp() -> &'static [u8] {
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/testdata/animated.webp"
        ))
    }

    fn still_webp() -> &'static [u8] {
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/still.webp"))
    }

    fn animation(bytes: &[u8], budget: usize) -> (AnimatedFrames, Option<NotAnimated>) {
        decode_or_first_frame(bytes, budget).unwrap()
    }

    #[test]
    fn the_first_bytes_tell_a_still_an_animation_and_a_video() {
        let prefix =
            |bytes: &[u8]| NftMediaKind::sniff(&bytes[..bytes.len().min(MEDIA_PREFIX_BYTES)]);
        assert_eq!(prefix(&gif(2, 4, 100)), NftMediaKind::Gif);
        // a single-frame GIF is told by its frames, not its first bytes
        assert_eq!(prefix(&gif(1, 4, 100)), NftMediaKind::Gif);
        assert_eq!(prefix(animated_webp()), NftMediaKind::Animated);
        assert_eq!(prefix(still_webp()), NftMediaKind::Still);
        assert_eq!(
            prefix(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"),
            NftMediaKind::Still
        );
        assert_eq!(prefix(b"\0\0\0\x20ftypisom\0\0\x02\0"), NftMediaKind::Video);
        assert_eq!(
            prefix(b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81"),
            NftMediaKind::Video
        );
        assert_eq!(prefix(b""), NftMediaKind::Still);
    }

    #[test]
    fn a_webp_header_tells_an_animation_from_a_still() {
        assert!(webp_is_animated(&animated_webp()[..WEBP_HEADER_BYTES]));
        assert!(!webp_is_animated(&still_webp()[..WEBP_HEADER_BYTES]));
        assert!(!webp_is_animated(&animated_webp()[..WEBP_HEADER_BYTES - 1]));
        assert!(!webp_is_animated(b"\x89PNG\r\n\x1a\n0000000000000"));
    }

    #[test]
    fn decodes_every_frame_with_its_delay() {
        let (frames, still) = animation(&gif(3, 32, 200), ANIMATION_FRAME_BUDGET);
        assert!(still.is_none());
        assert_eq!(frames.size(), (32, 32));
        assert_eq!(frames.len(), 3);
        assert!((0..3).all(|i| frames.frame(i).len() == 32 * 32 * 4
            && frames.delay(i) == Duration::from_millis(200)));
    }

    #[test]
    fn short_delays_show_for_100_ms() {
        let (frames, _) = animation(&gif(2, 8, 0), ANIMATION_FRAME_BUDGET);
        assert!((0..2).all(|i| frames.delay(i) == Duration::from_millis(100)));
    }

    #[test]
    fn large_frames_start_at_the_longest_side_limit() {
        let (frames, _) = animation(&gif(2, 1024, 100), ANIMATION_FRAME_BUDGET);
        assert_eq!(frames.size(), (512, 512));
    }

    #[test]
    fn frames_halve_until_they_fit_the_budget() {
        // 10 frames of 256x256 are 2.5 MiB; a 1 MiB budget fits them at 128x128 (640 KiB)
        let (frames, still) = animation(&gif(10, 256, 100), 1024 * 1024);
        assert!(still.is_none());
        assert_eq!(frames.size(), (128, 128));
        assert_eq!(frames.len(), 10);
        assert!(frames.bytes() <= 1024 * 1024);
    }

    #[test]
    fn an_animation_that_never_fits_shows_its_first_frame() {
        // even at 64x64 (16 KiB a frame) 10 frames pass a 100 KiB budget
        let (frames, still) = animation(&gif(10, 256, 100), 100 * 1024);
        assert!(matches!(still, Some(NotAnimated::OverBudget)));
        assert_eq!(frames.len(), 1);
        assert_eq!(frames.frame(0).len(), frames.bytes());
    }

    #[test]
    fn a_single_frame_gif_shows_that_frame() {
        let (frames, still) = animation(&gif(1, 32, 100), ANIMATION_FRAME_BUDGET);
        assert!(matches!(still, Some(NotAnimated::SingleFrame)));
        assert_eq!((frames.size(), frames.len()), ((32, 32), 1));
    }

    #[test]
    fn more_frames_than_the_limit_show_the_first() {
        let (frames, still) = animation(
            &gif(MAX_ANIMATION_FRAMES + 1, 1, 100),
            ANIMATION_FRAME_BUDGET,
        );
        assert!(matches!(still, Some(NotAnimated::TooMuchWork)));
        assert_eq!(frames.len(), 1);
        let (frames, still) = animation(&gif(MAX_ANIMATION_FRAMES, 1, 100), ANIMATION_FRAME_BUDGET);
        assert!(still.is_none());
        assert_eq!(frames.len(), MAX_ANIMATION_FRAMES);
    }

    #[test]
    fn a_large_canvas_allows_fewer_frames() {
        let area = |side: u64| side * side;
        // 512x512 reaches the frame limit; 1024x1024 a quarter of it (250); 4096x4096 fifteen
        assert!(may_decode_another(MAX_ANIMATION_FRAMES - 1, area(512)));
        assert!(!may_decode_another(MAX_ANIMATION_FRAMES, area(512)));
        assert!(may_decode_another(249, area(1024)));
        assert!(!may_decode_another(250, area(1024)));
        assert!(may_decode_another(14, area(4096)));
        assert!(!may_decode_another(15, area(4096)));
    }

    #[test]
    fn a_huge_declared_canvas_is_refused_before_decoding() {
        assert!(matches!(
            decode_or_first_frame(&gif_declaring(65535, 65535), ANIMATION_FRAME_BUDGET),
            Err(NotAnimated::CanvasTooLarge)
        ));
        // a canvas within the limit reads as before
        assert!(decode_or_first_frame(&gif_declaring(4, 4), ANIMATION_FRAME_BUDGET).is_ok());
    }

    #[test]
    fn a_huge_declared_webp_canvas_is_refused_before_decoding() {
        // the fixture with its canvas (VP8X bytes 24..30, width-1 and height-1) set to 16383
        let mut webp = animated_webp().to_vec();
        webp[24..30].copy_from_slice(&[0xfe, 0x3f, 0x00, 0xfe, 0x3f, 0x00]);
        assert!(matches!(
            decode_or_first_frame(&webp, ANIMATION_FRAME_BUDGET),
            Err(NotAnimated::CanvasTooLarge)
        ));
    }

    #[test]
    fn an_animated_webp_animates_and_a_still_one_is_left_to_the_image_loader() {
        let (frames, still) = animation(animated_webp(), ANIMATION_FRAME_BUDGET);
        assert!(still.is_none());
        assert_eq!(frames.size(), (48, 32));
        assert!(frames.len() > 1);
        assert!(matches!(
            decode_or_first_frame(still_webp(), ANIMATION_FRAME_BUDGET),
            Err(NotAnimated::SingleFrame)
        ));
    }

    #[test]
    fn other_formats_are_unrecognised() {
        assert!(matches!(
            decode_or_first_frame(b"\x89PNG\r\n\x1a\n", ANIMATION_FRAME_BUDGET),
            Err(NotAnimated::UnrecognisedFormat)
        ));
    }

    #[test]
    fn the_total_budget_is_held_while_a_reservation_lives() {
        let budget = AnimationBudget::default();
        let first = budget.reserve(ANIMATION_TOTAL_BUDGET - 10).unwrap();
        assert!(budget.reserve(11).is_none());
        let second = budget.reserve(10).unwrap();
        drop(first);
        drop(second);
        assert_eq!(budget.held(), 0);
    }
}
