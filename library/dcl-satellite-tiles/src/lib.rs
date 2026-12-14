//! Satellite map tiles: the tile paths a map may ask for, and the conversion of a tile's Basis Universal KTX2 (ETC1S or
//! UASTC, as the tile source publishes them) to a JPEG an `<img>` can show.
//!
//! The Explorer engine (`image_processing`) and the catalyst node (`explore`'s satellite maps route) both use this crate,
//! so they accept the same tiles and draw them the same way up.

/// Sections along each axis of the satellite map.
pub const SECTIONS: u32 = 8;
/// The coarsest level: one tile per section.
pub const MIN_LEVEL: u32 = 3;
/// The finest level: 32 by 32 tiles per section.
pub const MAX_LEVEL: u32 = 8;
/// The largest tile width or height taken; tiles are 1024 pixels square.
const MAX_TILE_SIZE: u32 = 2048;
const JPEG_QUALITY: u8 = 85;
const KTX2_MAGIC: &[u8; 12] = b"\xABKTX 20\xBB\r\n\x1A\n";
/// KHR_DF_MODEL_ETC1S: Basis Universal ETC1S, stored BasisLZ-supercompressed.
const DF_MODEL_ETC1S: u8 = 163;
/// KHR_DF_MODEL_UASTC: Basis Universal UASTC, stored plain or Zstandard-supercompressed.
const DF_MODEL_UASTC: u8 = 166;
const SUPERCOMPRESSION_NONE: u32 = 0;
const SUPERCOMPRESSION_BASIS_LZ: u32 = 1;
const SUPERCOMPRESSION_ZSTD: u32 = 2;

/// A tile: its section, the section's capture version, its level and its index in that level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tile {
    pub sx: u32,
    pub sy: u32,
    pub version: String,
    pub level: u32,
    pub x: u32,
    pub y: u32,
}

impl Tile {
    /// The tile a path names: `sections/<sx>,<sy>/<version>/<level>/<x>,<y>.<extension>`, where an encoded `%2C` is
    /// taken for `,`. Sections are below 8, the level is 3 to 8, the tile lies inside its section, and the version
    /// passes [`is_version`]. `None` for anything else.
    pub fn parse(path: &str, extension: &str) -> Option<Self> {
        fn int(s: &str) -> Option<u32> {
            if s.is_empty() || s.len() > 10 || !s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            s.parse().ok()
        }
        fn pair(s: &str) -> Option<(u32, u32)> {
            let (a, b) = s.split_once("%2C").or_else(|| s.split_once(','))?;
            Some((int(a)?, int(b)?))
        }

        let mut parts = path.split('/');
        let (sections, section, version, level, file) = (
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
        );
        if parts.next().is_some() || sections != "sections" {
            return None;
        }
        let (sx, sy) = pair(section)?;
        if sx >= SECTIONS || sy >= SECTIONS {
            return None;
        }
        if !is_version(version) {
            return None;
        }
        let level = int(level).filter(|l| (MIN_LEVEL..=MAX_LEVEL).contains(l))?;
        let (x, y) = pair(file.strip_suffix(extension)?.strip_suffix('.')?)?;
        // a tile is one of those subdividing the section it is requested under
        let shift = level - MIN_LEVEL;
        if x >> shift != sx || y >> shift != sy {
            return None;
        }
        Some(Self {
            sx,
            sy,
            version: version.to_owned(),
            level,
            x,
            y,
        })
    }

    /// The tile's KTX2 under the tile source's root: `sections/<sx>%2C<sy>/<version>/<level>/<x>%2C<y>.ktx2`.
    pub fn source_path(&self) -> String {
        let Self {
            sx,
            sy,
            version,
            level,
            x,
            y,
        } = self;
        format!("sections/{sx}%2C{sy}/{version}/{level}/{x}%2C{y}.ktx2")
    }
}

/// Whether `s` can be a section's capture version: 1 to 64 ASCII letters, digits, `.`, `_` or `-`, and not only dots,
/// so it is always one plain path segment.
pub fn is_version(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && !s.bytes().all(|b| b == b'.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Whether `bytes` start a single 2D Basis KTX2 image of a size a tile can have: ETC1S, or UASTC. Checked before the
/// transcoder reads the file, so no other codec's tables are initialized for it.
fn check_tile_header(bytes: &[u8]) -> bool {
    let u32_at = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    };
    let valid = || -> Option<bool> {
        let (format, width, height) = (u32_at(12)?, u32_at(20)?, u32_at(24)?);
        let (depth, layers, faces) = (u32_at(28)?, u32_at(32)?, u32_at(36)?);
        let (levels, scheme) = (u32_at(40)?, u32_at(44)?);
        let dfd = usize::try_from(u32_at(48)?).ok()?;
        let dfd_len = usize::try_from(u32_at(52)?).ok()?;
        let descriptor = bytes.get(dfd..dfd.checked_add(dfd_len)?)?;
        Some(
            bytes.starts_with(KTX2_MAGIC)
                && format == 0
                && matches!(dfd_len, 44 | 60)
                && match descriptor.get(12) {
                    Some(&DF_MODEL_ETC1S) => scheme == SUPERCOMPRESSION_BASIS_LZ,
                    Some(&DF_MODEL_UASTC) => {
                        matches!(scheme, SUPERCOMPRESSION_NONE | SUPERCOMPRESSION_ZSTD)
                    }
                    _ => false,
                }
                && (1..=MAX_TILE_SIZE).contains(&width)
                && (1..=MAX_TILE_SIZE).contains(&height)
                && depth == 0
                && layers <= 1
                && faces == 1
                && levels == 1,
        )
    };
    valid() == Some(true)
}

/// Whether the KTX2's `KTXorientation` value says its rows run bottom to top (`ru`, as the tile source writes them).
/// Without the key, rows run top to bottom (`rd`).
fn rows_bottom_up(bytes: &[u8]) -> bool {
    let u32_at = |at: usize| -> Option<usize> {
        let v = u32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?);
        usize::try_from(v).ok()
    };
    let orientation = || -> Option<bool> {
        let (start, len) = (u32_at(56)?, u32_at(60)?);
        let kvd = bytes.get(start..start.checked_add(len)?)?;
        let mut at = 0usize;
        while at + 4 <= kvd.len() {
            let entry_len =
                usize::try_from(u32::from_le_bytes(kvd.get(at..at + 4)?.try_into().ok()?)).ok()?;
            let entry = kvd.get(at + 4..(at + 4).checked_add(entry_len)?)?;
            if let Some(value) = entry.strip_prefix(b"KTXorientation\0") {
                return Some(value.get(1) == Some(&b'u'));
            }
            // entries are padded to 4 bytes
            at = (at + 4 + entry_len).checked_next_multiple_of(4)?;
        }
        None
    };
    orientation().unwrap_or(false)
}

/// A tile's pixels, top row first: transcoded to RGBA, turned upright and with alpha dropped.
fn tile_rgb(ktx2: &[u8]) -> Result<image::RgbImage, &'static str> {
    use basisu::{DecodeFlags, TargetFormat, Transcoder};

    if !check_tile_header(ktx2) {
        return Err("not a single-level Basis KTX2 tile");
    }
    let texture = Transcoder::new(ktx2).map_err(|_| "unreadable KTX2 tile")?;
    let info = texture
        .image_level_info(0)
        .map_err(|_| "unreadable KTX2 tile")?;
    let rgba = texture
        .transcode(0, TargetFormat::Rgba32, DecodeFlags::NONE)
        .map_err(|_| "tile transcode failed")?;
    let mut rgba = image::RgbaImage::from_raw(info.width, info.height, rgba)
        .ok_or("tile transcode returned the wrong size")?;
    // the decoded rows are in stored order; a JPEG's first row is its top
    if rows_bottom_up(ktx2) {
        image::imageops::flip_vertical_in_place(&mut rgba);
    }
    Ok(image::DynamicImage::ImageRgba8(rgba).to_rgb8())
}

/// A tile (single-level Basis KTX2) as a JPEG at quality 85. Tens of milliseconds of one core for a 1024px tile.
pub fn tile_jpeg(ktx2: &[u8]) -> Result<Vec<u8>, &'static str> {
    let rgb = tile_rgb(ktx2)?;
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|_| "tile JPEG encoding failed")?;
    Ok(jpeg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_paths_are_parsed_strictly() {
        let tile = Tile::parse("sections/3%2C3/2026-11-09-143044/5/12%2C12.ktx2", "ktx2")
            .expect("a valid tile");
        assert_eq!(
            tile,
            Tile {
                sx: 3,
                sy: 3,
                version: "2026-11-09-143044".to_owned(),
                level: 5,
                x: 12,
                y: 12
            }
        );
        assert_eq!(
            tile.source_path(),
            "sections/3%2C3/2026-11-09-143044/5/12%2C12.ktx2"
        );
        assert_eq!(
            Tile::parse("sections/3,3/v1.2_a/5/12,12.jpg", "jpg")
                .map(|t| t.source_path())
                .as_deref(),
            Some("sections/3%2C3/v1.2_a/5/12%2C12.ktx2")
        );
        // the last tile of the finest level and the first of the coarsest
        assert!(Tile::parse("sections/7%2C7/v/8/255%2C255.jpg", "jpg").is_some());
        assert!(Tile::parse("sections/0%2C0/v/3/0%2C0.jpg", "jpg").is_some());

        for bad in [
            "",
            "https://example.com/sections/3%2C3/v/5/12%2C12.jpg",
            "/sections/3%2C3/v/5/12%2C12.jpg",
            "sections/3%2C3/v/5/12%2C12.jpg/extra",
            "sections/3%2C3/v/5/12%2C12.ktx2",
            "sections/3%2C3/v/5/12%2C12.png",
            "sections/3%2C3/v/5/12%2C12jpg",
            "other/3%2C3/v/5/12%2C12.jpg",
            "sections/8%2C0/v/5/12%2C12.jpg",
            "sections/0%2C8/v/5/12%2C12.jpg",
            "sections/-1%2C0/v/5/12%2C12.jpg",
            "sections/+1%2C0/v/5/12%2C12.jpg",
            "sections/3%2C3//5/12%2C12.jpg",
            "sections/3%2C3/../5/12%2C12.jpg",
            "sections/3%2C3/./5/12%2C12.jpg",
            "sections/3%2C3/v%2F1/5/12%2C12.jpg",
            "sections/3%2C3/v?x=1/5/12%2C12.jpg",
            "sections/3%2C3/v/2/0%2C0.jpg",
            "sections/3%2C3/v/9/0%2C0.jpg",
            "sections/3%2C3/v/5/32%2C0.jpg",
            "sections/3%2C3/v/5/0%2C32.jpg",
            "sections/3%2C3/v/5/12%2C16.jpg",
            "sections/3%2C3/v/3/2%2C3.jpg",
            "sections/3%2C3/v/5/1.jpg",
            "sections/3%2C3/v/5/1%2C1%2C1.jpg",
            "sections/3%2C3/v/5/%2C1.jpg",
        ] {
            assert_eq!(Tile::parse(bad, "jpg"), None, "{bad}");
        }
        assert!(Tile::parse(
            &format!("sections/3%2C3/{}/5/12%2C12.jpg", "a".repeat(64)),
            "jpg"
        )
        .is_some());
        assert!(Tile::parse(
            &format!("sections/3%2C3/{}/5/12%2C12.jpg", "a".repeat(65)),
            "jpg"
        )
        .is_none());
    }

    // a header with a 44-byte descriptor at offset 80, as a 1024x1024 single-level ETC1S tile
    fn etc1s_header() -> Vec<u8> {
        let mut bytes = vec![0u8; 124];
        bytes[..12].copy_from_slice(KTX2_MAGIC);
        let mut put =
            |at: usize, value: u32| bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        put(20, 1024); // width
        put(24, 1024); // height
        put(36, 1); // faces
        put(40, 1); // levels
        put(44, SUPERCOMPRESSION_BASIS_LZ);
        put(48, 80); // descriptor offset
        put(52, 44); // descriptor length
        bytes[80 + 12] = DF_MODEL_ETC1S;
        bytes
    }

    #[test]
    fn other_codecs_and_garbage_are_refused() {
        assert!(check_tile_header(&etc1s_header()));

        let patched = |at: usize, value: u32| {
            let mut bytes = etc1s_header();
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
            bytes
        };
        assert!(!check_tile_header(&patched(12, 145))); // a declared GPU format
        assert!(!check_tile_header(&patched(44, 0))); // ETC1S without BasisLZ
        assert!(!check_tile_header(&patched(20, 4096))); // oversized
        assert!(!check_tile_header(&patched(24, 0)));
        assert!(!check_tile_header(&patched(28, 1))); // a 3D texture
        assert!(!check_tile_header(&patched(32, 2))); // an array
        assert!(!check_tile_header(&patched(40, 2))); // a mip chain
        assert!(!check_tile_header(&patched(36, 6))); // a cube map
        assert!(!check_tile_header(&patched(48, u32::MAX))); // descriptor out of range
        assert!(!check_tile_header(&patched(52, 40))); // a descriptor of another length

        // UASTC is taken plain or with Zstandard, never with BasisLZ
        let uastc = |scheme: u32| {
            let mut bytes = patched(44, scheme);
            bytes[80 + 12] = DF_MODEL_UASTC;
            bytes
        };
        assert!(check_tile_header(&uastc(SUPERCOMPRESSION_NONE)));
        assert!(check_tile_header(&uastc(SUPERCOMPRESSION_ZSTD)));
        assert!(!check_tile_header(&uastc(SUPERCOMPRESSION_BASIS_LZ)));
        let mut other = etc1s_header();
        other[80 + 12] = 167; // another descriptor model
        assert!(!check_tile_header(&other));
        let mut not_ktx2 = etc1s_header();
        not_ktx2[1] = b'X';
        assert!(!check_tile_header(&not_ktx2));
        assert!(!check_tile_header(&etc1s_header()[..60]));

        assert!(tile_jpeg(&[]).is_err());
        assert!(tile_jpeg(b"not a ktx2 file at all").is_err());
        assert!(tile_jpeg(&other).is_err());
        // a header alone has no image data to transcode
        assert!(tile_jpeg(&uastc(SUPERCOMPRESSION_ZSTD)).is_err());
        assert!(tile_jpeg(&etc1s_header()).is_err());
    }

    #[test]
    fn orientation_is_read_from_the_key_value_data() {
        // a key/value block at offset 80: one padded entry before the orientation, as toktx writes
        fn with_kvd(entries: &[&[u8]]) -> Vec<u8> {
            let mut kvd = Vec::new();
            for entry in entries {
                kvd.extend_from_slice(
                    &u32::try_from(entry.len())
                        .expect("a short entry")
                        .to_le_bytes(),
                );
                kvd.extend_from_slice(entry);
                kvd.resize(kvd.len().next_multiple_of(4), 0);
            }
            let mut bytes = vec![0u8; 80];
            bytes[56..60].copy_from_slice(&80u32.to_le_bytes());
            bytes[60..64].copy_from_slice(
                &u32::try_from(kvd.len())
                    .expect("a short block")
                    .to_le_bytes(),
            );
            bytes.extend_from_slice(&kvd);
            bytes
        }
        let writer: &[u8] = b"KTXwriter\0toktx\0";
        assert!(rows_bottom_up(&with_kvd(&[
            writer,
            b"KTXorientation\0ru\0"
        ])));
        assert!(!rows_bottom_up(&with_kvd(&[
            writer,
            b"KTXorientation\0rd\0"
        ])));
        assert!(!rows_bottom_up(&with_kvd(&[writer])));
        // a declared length past the end of the block reads as no key
        let mut truncated = with_kvd(&[b"KTXorientation\0ru\0"]);
        truncated[80..84].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(!rows_bottom_up(&truncated));
        assert!(!rows_bottom_up(&[]));
    }

    /// The fixtures are `testdata/source.png` (16px square: a red band on the left, white above black on the right)
    /// encoded with the `basisu` tool as ETC1S and as Zstandard UASTC; the `_ru` copies add `KTXorientation` = `ru`,
    /// so their stored rows run bottom to top and the same bytes must come out upside down.
    #[test]
    fn etc1s_and_uastc_tiles_come_out_upright() {
        const FIXTURES: [(&str, &[u8], bool); 4] = [
            ("etc1s", include_bytes!("../testdata/etc1s.ktx2"), false),
            (
                "etc1s_ru",
                include_bytes!("../testdata/etc1s_ru.ktx2"),
                true,
            ),
            ("uastc", include_bytes!("../testdata/uastc.ktx2"), false),
            (
                "uastc_ru",
                include_bytes!("../testdata/uastc_ru.ktx2"),
                true,
            ),
        ];
        let luma = |rgb: &image::RgbImage, x: u32, y: u32| {
            let [r, g, b] = rgb.get_pixel(x, y).0;
            (u32::from(r) + u32::from(g) + u32::from(b)) / 3
        };
        for (name, ktx2, flipped) in FIXTURES {
            assert!(check_tile_header(ktx2), "{name}");
            assert_eq!(rows_bottom_up(ktx2), flipped, "{name}");
            let rgb = tile_rgb(ktx2).expect("a fixture transcodes");
            assert_eq!(rgb.dimensions(), (16, 16), "{name}");
            let (top, bottom) = (luma(&rgb, 12, 2), luma(&rgb, 12, 13));
            let (bright, dark) = if flipped {
                (bottom, top)
            } else {
                (top, bottom)
            };
            assert!(
                bright > 200 && dark < 55,
                "{name}: top {top}, bottom {bottom}"
            );
            let [r, g, b] = rgb.get_pixel(1, 8).0;
            assert!(
                r > 200 && g < 55 && b < 55,
                "{name}: the band is red, got {r} {g} {b}"
            );

            let jpeg = tile_jpeg(ktx2).expect("a fixture becomes a JPEG");
            let decoded = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg)
                .expect("a decodable JPEG")
                .to_rgb8();
            assert_eq!(decoded.dimensions(), (16, 16), "{name}");
            let (top, bottom) = (luma(&decoded, 12, 2), luma(&decoded, 12, 13));
            assert_eq!(
                top > bottom,
                !flipped,
                "{name}: the JPEG keeps the orientation, top {top}, bottom {bottom}"
            );
        }
    }
}
