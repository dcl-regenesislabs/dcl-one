//! Genesis City's parcels: the list decentraland's places server subtracts
//! the roads and the occupied parcels from to get the manifest's `empty`
//! (`decentraland/places` at `2269acb`, `src/__data__/AllCoordinates.json`,
//! 92,598 parcels). That list is exactly four rectangles, the city and the
//! plazas north of it, so they are kept here instead of the 1.1 MB file; a
//! test pins their parcels to a digest of that file's.

/// A parcel, `(x, y)`; ordered by `x`, then `y`.
pub type Parcel = (i32, i32);

/// `(x0, x1, y0, y1)`, every bound included; no two overlap.
const RECTS: [(i32, i32, i32, i32); 4] = [
    (-150, 150, -150, 58),
    (-150, 163, 59, 143),
    (-150, 162, 144, 150),
    (62, 162, 151, 158),
];

/// How many parcels [`parcels`] yields.
pub const PARCELS: usize = 92_598;

pub fn contains((x, y): Parcel) -> bool {
    RECTS
        .iter()
        .any(|&(x0, x1, y0, y1)| (x0..=x1).contains(&x) && (y0..=y1).contains(&y))
}

/// Every parcel, ascending.
pub fn parcels() -> impl Iterator<Item = Parcel> {
    let bound = |pick: fn(&(i32, i32, i32, i32)) -> i32, max: bool| {
        let all = RECTS.iter().map(pick);
        if max { all.max() } else { all.min() }.unwrap_or(0)
    };
    let (x0, x1) = (bound(|r| r.0, false), bound(|r| r.1, true));
    let (y0, y1) = (bound(|r| r.2, false), bound(|r| r.3, true));
    (x0..=x1)
        .flat_map(move |x| (y0..=y1).map(move |y| (x, y)))
        .filter(|&parcel| contains(parcel))
}

/// The SHA-256 of `parcels` as `"x,y\n"` lines, in the order given.
#[cfg(test)]
pub(super) fn digest(parcels: impl Iterator<Item = Parcel>) -> String {
    use sha2::{Digest as _, Sha256};
    let mut hash = Sha256::new();
    for (x, y) in parcels {
        hash.update(format!("{x},{y}\n"));
    }
    hex::encode(hash.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `AllCoordinates.json` at `decentraland/places` `2269acb`, its 92,598
    /// entries sorted by `x` then `y` and hashed as [`digest`] does.
    const PLACES_DIGEST: &str = "43f9f9bd031e6b1950fa5e8d15383072140f851906eeaf4312069591a21ade97";

    #[test]
    fn the_rectangles_are_the_places_servers_coordinate_list() {
        let all: Vec<Parcel> = parcels().collect();
        assert_eq!(all.len(), PARCELS);
        assert!(all.windows(2).all(|w| w[0] < w[1]), "ascending, no repeat");
        assert_eq!(digest(all.into_iter()), PLACES_DIGEST);
    }

    #[test]
    fn membership_follows_the_rectangles() {
        for inside in [
            (0, 0),
            (-150, -150),
            (150, 58),
            (163, 59),
            (162, 158),
            (62, 151),
        ] {
            assert!(contains(inside), "{inside:?}");
        }
        for outside in [
            (151, 58),
            (164, 59),
            (163, 144),
            (61, 151),
            (0, 159),
            (-151, 0),
        ] {
            assert!(!contains(outside), "{outside:?}");
        }
    }
}
