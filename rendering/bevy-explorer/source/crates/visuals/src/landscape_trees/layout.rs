//! The baked tree layouts: every tree, bush and stone of Genesis City and of the Worlds, grouped
//! by parcel.
//!
//! The two layouts place the same instances and differ only in their scales, so one
//! file holds both (`crates/assets/landscape_tools/tree_layout.py` writes it from them). It is
//! little-endian: `b"TRL1"`, `i32 min_x, min_z, max_x, max_z` (max exclusive), one `u8` instance
//! count per parcel in z-major order, then the instances parcel by parcel, 6 bytes each:
//! `{prototype, pos_x, pos_z, rot_y, genesis_scale, worlds_scale}`. Coordinates in the file are
//! parcel coordinates, z growing north, which is bevy -z.

use std::fmt;

use bevy::{
    asset::{io::Reader, AssetLoader, LoadContext},
    prelude::*,
};
use common::partition::PARCEL_SIZE;

use super::prototypes::PROTOTYPES;

const MAGIC: &[u8; 4] = b"TRL1";
/// Largest width or depth, in parcels, a layout may declare; a larger one is a corrupt file.
const SIZE_LIMIT: i32 = 512;
/// Largest instance count a layout may declare; a larger one is a corrupt file.
const INSTANCE_LIMIT: usize = 1 << 19;
/// The labels of the two realms' layouts in the file's asset.
pub(crate) const GENESIS_LABEL: &str = "genesis";
pub(crate) const WORLDS_LABEL: &str = "worlds";

/// The layout of one kind of realm: Genesis City's, or the Worlds'.
#[derive(Asset, TypePath)]
pub(crate) struct TreeLayout {
    pub(super) min: IVec2,
    pub(super) max_excl: IVec2,
    /// Each parcel's first instance; the next parcel's start, or the instance count for the last
    /// parcel, ends it. Built by `parse` from the counts, so never decreasing and never past
    /// `instances.len()`.
    starts: Vec<u32>,
    instances: Vec<TreeInstance>,
}

/// The file's own asset; its two layouts are the labeled assets `GENESIS_LABEL` and
/// `WORLDS_LABEL`.
#[derive(Asset, TypePath)]
pub(crate) struct TreeLayouts;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TreeInstance {
    /// Index into `PROTOTYPES`; `parse` rejects any other value, and only `parse` builds
    /// instances, so `transform` can index the table.
    pub(super) prototype: u8,
    /// Position inside the parcel, x then z (north), in 1/255ths of the parcel's side.
    pub(super) pos: [u8; 2],
    /// Yaw in 1/255ths of a turn, clockwise seen from above (east turns towards south).
    pub(super) rot_y: u8,
    /// Scale, in 1/255ths of the prototype's horizontal and vertical ranges.
    pub(super) scale: u8,
}

#[derive(Debug)]
pub(crate) enum LayoutError {
    /// The file does not start with `MAGIC`.
    Magic,
    /// The file ends at `len` bytes but `needed` bytes are required.
    Truncated {
        needed: usize,
        len: usize,
    },
    /// The bounds are inverted or wider than `SIZE_LIMIT`.
    Bounds {
        min: IVec2,
        max_excl: IVec2,
    },
    /// The parcels' counts add up to more than `INSTANCE_LIMIT`.
    Count(usize),
    /// An instance names a prototype the table does not have.
    Prototype {
        instance: usize,
        prototype: u8,
    },
    /// Bytes follow the last instance.
    TrailingBytes(usize),
    Io(std::io::Error),
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Magic => write!(f, "tree layout does not start with {MAGIC:?}"),
            Self::Truncated { needed, len } => {
                write!(f, "tree layout truncated: needs {needed} bytes, has {len}")
            }
            Self::Bounds { min, max_excl } => {
                write!(f, "tree layout bounds {min}..{max_excl} are invalid")
            }
            Self::Count(count) => write!(f, "tree layout instance count {count} is invalid"),
            Self::Prototype {
                instance,
                prototype,
            } => write!(
                f,
                "tree layout instance {instance} has unknown prototype {prototype}"
            ),
            Self::TrailingBytes(bytes) => {
                write!(f, "tree layout has {bytes} bytes after its last instance")
            }
            Self::Io(error) => write!(f, "tree layout could not be read: {error}"),
        }
    }
}

impl std::error::Error for LayoutError {}

/// Reads little-endian values off the front of the file, failing instead of running past its end.
struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], LayoutError> {
        let end = self.at.checked_add(len);
        let slice = end.and_then(|end| self.bytes.get(self.at..end));
        let slice = slice.ok_or(LayoutError::Truncated {
            needed: end.unwrap_or(usize::MAX),
            len: self.bytes.len(),
        })?;
        self.at += len;
        Ok(slice)
    }

    fn i32(&mut self) -> Result<i32, LayoutError> {
        let bytes = self.take(4)?;
        Ok(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }
}

impl TreeLayout {
    /// Decodes the layout of Genesis City, or of the Worlds when `worlds`, from the file.
    /// Anything truncated, out of range or inconsistent is an error, so `instances` can index
    /// without checks.
    pub fn parse(bytes: &[u8], worlds: bool) -> Result<Self, LayoutError> {
        let mut cursor = Cursor { bytes, at: 0 };
        if cursor.take(MAGIC.len()).ok() != Some(MAGIC.as_slice()) {
            return Err(LayoutError::Magic);
        }
        let min_x = cursor.i32()?;
        let min_z = cursor.i32()?;
        let max_x = cursor.i32()?;
        let max_z = cursor.i32()?;
        let min = IVec2::new(min_x, min_z);
        let max_excl = IVec2::new(max_x, max_z);

        let in_limit = |size: Option<i32>| size.filter(|size| (0..=SIZE_LIMIT).contains(size));
        let (Some(width), Some(depth)) = (
            in_limit(max_x.checked_sub(min_x)),
            in_limit(max_z.checked_sub(min_z)),
        ) else {
            return Err(LayoutError::Bounds { min, max_excl });
        };

        let counts = cursor.take(width as usize * depth as usize)?;
        let mut starts = Vec::with_capacity(counts.len());
        let mut count = 0;
        for &parcel_count in counts {
            starts.push(count as u32);
            count += usize::from(parcel_count);
        }
        if count > INSTANCE_LIMIT {
            return Err(LayoutError::Count(count));
        }

        let scale = if worlds { 5 } else { 4 };
        let (records, _) = cursor.take(count * 6)?.as_chunks::<6>();
        let instances = records
            .iter()
            .enumerate()
            .map(|(instance, bytes)| {
                if usize::from(bytes[0]) >= PROTOTYPES.len() {
                    return Err(LayoutError::Prototype {
                        instance,
                        prototype: bytes[0],
                    });
                }
                Ok(TreeInstance {
                    prototype: bytes[0],
                    pos: [bytes[1], bytes[2]],
                    rot_y: bytes[3],
                    scale: bytes[scale],
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let trailing = bytes.len() - cursor.at;
        if trailing != 0 {
            return Err(LayoutError::TrailingBytes(trailing));
        }

        Ok(Self {
            min,
            max_excl,
            starts,
            instances,
        })
    }

    /// The instances of a parcel (Decentraland parcel coordinates); empty outside the bounds.
    pub fn instances(&self, parcel: IVec2) -> &[TreeInstance] {
        if parcel.cmplt(self.min).any() || parcel.cmpge(self.max_excl).any() {
            return &[];
        }
        let offset = parcel - self.min;
        let index = offset.y as usize * (self.max_excl.x - self.min.x) as usize + offset.x as usize;
        let start = self.starts[index] as usize;
        let end = self
            .starts
            .get(index + 1)
            .map_or(self.instances.len(), |&end| end as usize);
        &self.instances[start..end]
    }

    /// The parcels the layout covers, minimum inclusive and maximum exclusive.
    pub fn bounds(&self) -> (IVec2, IVec2) {
        (self.min, self.max_excl)
    }

    /// Instances in the whole layout.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.instances.len()
    }
}

impl TreeInstance {
    /// World transform of the instance in `parcel`. `height(x, z)` is the ground height at bevy
    /// world x and z (z is bevy's, so south of the origin is positive).
    ///
    /// The file's frame has z north and yaws that turn +x towards -z. Bevy z is the negated file
    /// z; mirroring that axis reverses the sense of a yaw, so the rotation is about +y by the
    /// negated yaw. Scales are symmetric in x and z and need no change.
    pub fn transform(&self, parcel: IVec2, height: impl Fn(f32, f32) -> f32) -> Transform {
        let x = (parcel.x as f32 + fraction(self.pos[0])) * PARCEL_SIZE;
        let z = -((parcel.y as f32 + fraction(self.pos[1])) * PARCEL_SIZE);
        let yaw = (self.rot_y as f32 * (360.0 / 255.0)).to_radians();
        let prototype = &PROTOTYPES[usize::from(self.prototype)];
        let scale_xz = self.scale_xz();
        let scale_y = lerp(prototype.scale_y, self.scale);
        Transform {
            translation: Vec3::new(x, height(x, z), z),
            rotation: Quat::from_rotation_y(-yaw),
            scale: Vec3::new(scale_xz, scale_y, scale_xz),
        }
    }

    /// Where the instance stands in its parcel, in metres from the parcel's south-west corner:
    /// x east, y north.
    pub fn local(&self) -> Vec2 {
        Vec2::new(fraction(self.pos[0]), fraction(self.pos[1])) * PARCEL_SIZE
    }

    /// The instance's horizontal scale.
    pub fn scale_xz(&self) -> f32 {
        lerp(PROTOTYPES[usize::from(self.prototype)].scale_xz, self.scale)
    }
}

/// An instance byte as a share of its range.
fn fraction(byte: u8) -> f32 {
    byte as f32 * (1.0 / 255.0)
}

fn lerp((min, max): (f32, f32), byte: u8) -> f32 {
    min + fraction(byte) * (max - min)
}

/// Whether an instance reaches into an occupied parcel beside its own: `local` is where it stands
/// in its parcel ([`TreeInstance::local`]), and `radius` (the prototype's radius times the
/// instance's horizontal scale) reaches past an edge or, on both axes at once, a corner of the
/// parcel into a parcel `occupied` names by its offset from the instance's (x east, y north).
/// The caller counts parcels outside the terrain bounds as occupied, as it does parcels whose
/// occupancy is not yet known, and has checked the instance's own parcel.
pub(crate) fn reaches_occupied(
    local: Vec2,
    radius: f32,
    occupied: impl Fn(i32, i32) -> bool,
) -> bool {
    let west = local.x < radius;
    let east = PARCEL_SIZE - local.x < radius;
    let south = local.y < radius;
    let north = PARCEL_SIZE - local.y < radius;
    (west && occupied(-1, 0))
        || (east && occupied(1, 0))
        || (south && occupied(0, -1))
        || (north && occupied(0, 1))
        || (west && south && occupied(-1, -1))
        || (east && north && occupied(1, 1))
        || (east && south && occupied(1, -1))
        || (west && north && occupied(-1, 1))
}

/// Loads a `.trees` file as `TreeLayouts`, with Genesis City's and the Worlds' `TreeLayout` as
/// its labeled assets.
#[derive(Default)]
pub(crate) struct TreeLayoutLoader;

impl AssetLoader for TreeLayoutLoader {
    type Asset = TreeLayouts;
    type Settings = ();
    type Error = LayoutError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &Self::Settings,
        load_context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader
            .read_to_end(&mut bytes)
            .await
            .map_err(LayoutError::Io)?;
        let genesis = TreeLayout::parse(&bytes, false)?;
        let worlds = TreeLayout::parse(&bytes, true)?;
        load_context.add_labeled_asset(GENESIS_LABEL.to_owned(), genesis);
        load_context.add_labeled_asset(WORLDS_LABEL.to_owned(), worlds);
        Ok(TreeLayouts)
    }

    fn extensions(&self) -> &[&str] {
        &["trees"]
    }
}
