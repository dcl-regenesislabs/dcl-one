//! The pure parts of a profile picture: how large to render it, how to shrink the render to the
//! size asked for, and where the file goes. `avatar_render` renders each shot at a multiple of
//! its size and takes the picture from [`downscale`].

use std::path::{Path, PathBuf};

/// The size of a body picture when the payload names none, as the Godot client's
/// `--avatar-renderer`.
pub const DEFAULT_BODY_SIZE: (u32, u32) = (2048, 2048);
/// The size of a face picture when the payload names none.
pub const DEFAULT_FACE_SIZE: (u32, u32) = (256, 256);
/// The largest side of a picture: the render is at least this large on its side.
pub const MAX_SIDE: u32 = 8192;
/// The render's side is this many times the picture's, as the Godot client's.
pub const SUPERSAMPLE: u32 = 4;
/// The most pixels a render may have: 4096 x 4096. A larger picture is rendered at a smaller
/// multiple, down to one, so the render (and its multisampled and HDR buffers) fits in memory.
pub const MAX_RENDER_PIXELS: u64 = 4096 * 4096;

/// How many times its picture a render of `width` x `height` is on a side: [`SUPERSAMPLE`], or
/// the largest smaller number that keeps the render within [`MAX_RENDER_PIXELS`].
pub fn supersample_factor(width: u32, height: u32) -> u32 {
    (1..=SUPERSAMPLE)
        .rev()
        .find(|f| {
            u64::from(width) * u64::from(*f) * u64::from(height) * u64::from(*f)
                <= MAX_RENDER_PIXELS
        })
        .unwrap_or(1)
}

/// `path` with `.png` appended when it does not end in it, as the Godot client does.
pub fn png_path(path: &Path) -> PathBuf {
    let is_png = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"));
    if is_png {
        path.to_path_buf()
    } else {
        let mut name = path.as_os_str().to_owned();
        name.push(".png");
        PathBuf::from(name)
    }
}

const LANCZOS_LOBES: f32 = 3.0;

/// For each of `dst` output samples, the first source sample it reads and the Lanczos-3 weights
/// of the samples from there, normalised to sum to one.
fn lanczos_weights(src: usize, dst: usize) -> Vec<(usize, Vec<f32>)> {
    let scale = src as f32 / dst as f32;
    // shrinking: the kernel widens by the scale so every source sample counts
    let reach = LANCZOS_LOBES * scale.max(1.0);
    let spread = scale.max(1.0);
    (0..dst)
        .map(|i| {
            let centre = (i as f32 + 0.5) * scale;
            let first = ((centre - reach).floor().max(0.0)) as usize;
            let last = (((centre + reach).ceil()) as usize).min(src);
            let mut weights: Vec<f32> = (first..last)
                .map(|j| {
                    let x = ((j as f32 + 0.5) - centre) / spread;
                    if x.abs() >= LANCZOS_LOBES {
                        0.0
                    } else {
                        sinc(x) * sinc(x / LANCZOS_LOBES)
                    }
                })
                .collect();
            let sum: f32 = weights.iter().sum();
            for w in weights.iter_mut() {
                *w /= sum;
            }
            (first, weights)
        })
        .collect()
}

fn sinc(x: f32) -> f32 {
    if x.abs() < 1e-6 {
        1.0
    } else {
        let px = std::f32::consts::PI * x;
        px.sin() / px
    }
}

fn srgb_to_linear(value: u8) -> f32 {
    let c = f32::from(value) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(linear: f32) -> u8 {
    let c = linear.clamp(0.0, 1.0);
    let encoded = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (encoded * 255.0 + 0.5) as u8
}

/// Shrinks a straight-alpha RGBA8 picture (sRGB colour) of `src_size` to `dst_size`.
///
/// - The filter is Lanczos-3, separable.
/// - It runs in linear light, on colour weighted by alpha (premultiplied): a bright pixel next
///   to a dark one averages to what the eye sees, not to a darker sRGB mean, the glow of a bright
///   wearable keeps its energy, and a transparent pixel, whatever colour it carries, contributes
///   nothing. The result is divided by its alpha again: straight alpha out.
/// - The colour of a partially transparent pixel beside opaque ones is then replaced by theirs
///   ([`bleed_edge_colour`]): the render's edge pixels carry a colour mixed with the empty
///   background, which a straight-alpha consumer would composite as a dark fringe.
///
/// Returns `dst_size.0 * dst_size.1 * 4` bytes. Where alpha is 0 the colour is black.
pub fn downscale(src: &[u8], src_size: (u32, u32), dst_size: (u32, u32)) -> Vec<u8> {
    let (sw, sh) = (src_size.0 as usize, src_size.1 as usize);
    let (dw, dh) = (dst_size.0 as usize, dst_size.1 as usize);
    assert_eq!(
        src.len(),
        sw * sh * 4,
        "source size does not match its data"
    );

    let lut: Vec<f32> = (0..=255u8).map(srgb_to_linear).collect();
    // premultiplied linear colour and alpha, four floats a pixel
    let mut pixels = vec![0.0f32; sw * sh * 4];
    let (premultiplied, _) = pixels.as_chunks_mut::<4>();
    let (straight, _) = src.as_chunks::<4>();
    for (out, px) in premultiplied.iter_mut().zip(straight) {
        let a = f32::from(px[3]) / 255.0;
        out[0] = lut[px[0] as usize] * a;
        out[1] = lut[px[1] as usize] * a;
        out[2] = lut[px[2] as usize] * a;
        out[3] = a;
    }

    // across
    let across = lanczos_weights(sw, dw);
    let mut rows = vec![0.0f32; dw * sh * 4];
    for y in 0..sh {
        let row = &pixels[y * sw * 4..(y + 1) * sw * 4];
        for (x, (first, weights)) in across.iter().enumerate() {
            let mut acc = [0.0f32; 4];
            for (k, w) in weights.iter().enumerate() {
                let p = &row[(first + k) * 4..(first + k) * 4 + 4];
                for c in 0..4 {
                    acc[c] += w * p[c];
                }
            }
            rows[(y * dw + x) * 4..(y * dw + x) * 4 + 4].copy_from_slice(&acc);
        }
    }
    drop(pixels);

    // down
    let down = lanczos_weights(sh, dh);
    let mut out = vec![0u8; dw * dh * 4];
    for (y, (first, weights)) in down.iter().enumerate() {
        for x in 0..dw {
            let mut acc = [0.0f32; 4];
            for (k, w) in weights.iter().enumerate() {
                let p = &rows[((first + k) * dw + x) * 4..((first + k) * dw + x) * 4 + 4];
                for c in 0..4 {
                    acc[c] += w * p[c];
                }
            }
            let alpha = acc[3].clamp(0.0, 1.0);
            let o = &mut out[(y * dw + x) * 4..(y * dw + x) * 4 + 4];
            let alpha8 = (alpha * 255.0 + 0.5) as u8;
            if alpha8 > 0 {
                for c in 0..3 {
                    o[c] = linear_to_srgb(acc[c] / alpha);
                }
            }
            o[3] = alpha8;
        }
    }
    bleed_edge_colour(&mut out, dst_size);
    out
}

/// How many pixels outward from an opaque one [`bleed_edge_colour`] reaches.
const BLEED_PASSES: usize = 4;

/// Gives each partially transparent pixel the colour of the opaque pixels beside it (the mean of
/// the opaque ones of its eight neighbours, else of the ones already given a colour), up to
/// [`BLEED_PASSES`] pixels out. The render's partial coverage pixels at a silhouette are an MSAA
/// resolve of surface and empty background, tone mapped as one colour, so their colour is darker
/// than the surface's; straight alpha wants the surface's. A partially transparent pixel with no
/// opaque pixel within reach (a faint translucent wisp on its own) keeps its colour.
pub fn bleed_edge_colour(rgba: &mut [u8], size: (u32, u32)) {
    let (w, h) = (size.0 as usize, size.1 as usize);
    let partial = |rgba: &[u8], i: usize| rgba[i * 4 + 3] > 0 && rgba[i * 4 + 3] < 255;
    // 255: opaque; 1: given a colour by a pass; 0: not a source
    let mut source: Vec<u8> = (0..w * h)
        .map(|i| u8::from(rgba[i * 4 + 3] == 255) * 2)
        .collect();
    for _ in 0..BLEED_PASSES {
        let mut given = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if source[i] != 0 || !partial(rgba, i) {
                    continue;
                }
                let (mut opaque, mut o) = (0u32, [0u32; 3]);
                let (mut any, mut a) = (0u32, [0u32; 3]);
                for ny in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                    for nx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                        let j = ny * w + nx;
                        if j == i || source[j] == 0 {
                            continue;
                        }
                        any += 1;
                        for c in 0..3 {
                            a[c] += u32::from(rgba[j * 4 + c]);
                        }
                        if source[j] == 2 {
                            opaque += 1;
                            for c in 0..3 {
                                o[c] += u32::from(rgba[j * 4 + c]);
                            }
                        }
                    }
                }
                if any == 0 {
                    continue;
                }
                let (n, sum) = if opaque > 0 { (opaque, o) } else { (any, a) };
                given.push((i, [0, 1, 2].map(|c| ((sum[c] + n / 2) / n) as u8)));
            }
        }
        if given.is_empty() {
            break;
        }
        for (i, colour) in given {
            rgba[i * 4..i * 4 + 3].copy_from_slice(&colour);
            source[i] = 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        (0..w * h).flat_map(|_| px).collect()
    }

    #[test]
    fn factor_is_four_until_the_render_is_too_large() {
        assert_eq!(supersample_factor(256, 512), 4);
        assert_eq!(supersample_factor(1024, 1024), 4);
        assert_eq!(supersample_factor(2048, 2048), 2);
        assert_eq!(supersample_factor(4096, 4096), 1);
        assert_eq!(supersample_factor(8192, 8192), 1);
    }

    #[test]
    fn png_is_appended_only_when_missing() {
        assert_eq!(png_path(Path::new("a/b")), PathBuf::from("a/b.png"));
        assert_eq!(png_path(Path::new("a/b.png")), PathBuf::from("a/b.png"));
        assert_eq!(png_path(Path::new("a/b.PNG")), PathBuf::from("a/b.PNG"));
        assert_eq!(png_path(Path::new("a/b.v2")), PathBuf::from("a/b.v2.png"));
    }

    #[test]
    fn a_flat_picture_stays_flat() {
        let src = solid(16, 16, [200, 100, 50, 255]);
        let out = downscale(&src, (16, 16), (4, 4));
        assert_eq!(out.len(), 4 * 4 * 4);
        for px in out.as_chunks::<4>().0 {
            assert_eq!(px, &[200, 100, 50, 255]);
        }
    }

    #[test]
    fn transparent_pixels_do_not_darken_the_colour() {
        // left half opaque orange, right half transparent with a black colour
        let mut src = Vec::new();
        for _ in 0..8 {
            for x in 0..8 {
                src.extend_from_slice(if x < 4 {
                    &[255, 128, 0, 255]
                } else {
                    &[0, 0, 0, 0]
                });
            }
        }
        let out = downscale(&src, (8, 8), (2, 2));
        // each output pixel covers 4 x 4 source pixels; the left one is nearly all orange and
        // the right one nearly empty
        assert!(out[3] > 200, "{}", out[3]);
        assert!(out[7] < 60, "{}", out[7]);
        // the colour of every pixel that has any alpha is orange, whatever its alpha
        for px in out.as_chunks::<4>().0.iter().filter(|p| p[3] > 0) {
            for (c, expected) in px[0..3].iter().zip([255u8, 128, 0]) {
                assert!(c.abs_diff(expected) <= 1, "{px:?}");
            }
        }
    }

    #[test]
    fn an_edge_pixel_takes_its_opaque_neighbours_colour() {
        // opaque grey on the left, a half-covered column of a darker colour, then empty
        let mut src = Vec::new();
        for _ in 0..4 {
            src.extend_from_slice(&[180, 180, 180, 255, 180, 180, 180, 255]);
            src.extend_from_slice(&[90, 90, 90, 128, 0, 0, 0, 0]);
        }
        let out = downscale(&src, (4, 4), (4, 4));
        // not shrunk: the half-covered pixel stays partial, with the grey of its neighbour
        assert_eq!(out[2 * 4 + 3], 128);
        assert_eq!(&out[2 * 4..2 * 4 + 3], [180, 180, 180]);
    }

    #[test]
    fn colour_is_averaged_in_linear_light() {
        // a black and a white pixel average to 50% linear light, sRGB 188, not sRGB 128
        let src = [0, 0, 0, 255, 255, 255, 255, 255];
        let out = downscale(&src, (2, 1), (1, 1));
        assert!((i32::from(out[0]) - 188).abs() <= 2, "{}", out[0]);
        assert_eq!(out[3], 255);
    }

    #[test]
    fn bloom_glow_inside_the_silhouette_keeps_its_energy() {
        // a 4 x 4 block that is half white and half 25% grey, all opaque
        let mut src = Vec::new();
        for _ in 0..4 {
            src.extend_from_slice(&[255, 255, 255, 255, 255, 255, 255, 255]);
            src.extend_from_slice(&[64, 64, 64, 255, 64, 64, 64, 255]);
        }
        let out = downscale(&src, (4, 4), (1, 1));
        let linear = |v: u8| srgb_to_linear(v);
        let expected = (1.0 + srgb_to_linear(64)) / 2.0;
        assert!((linear(out[0]) - expected).abs() < 0.01);
    }
}
