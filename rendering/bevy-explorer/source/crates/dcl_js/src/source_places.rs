//! Where a place in a scene's bundle is in the files it was built from, by the bundle's own
//! source map: a build that keeps its names (`sdk-commands build` without `--production`, a
//! preview) carries one inline, in its last line.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;

const INLINE_MAP: &str = "//# sourceMappingURL=data:application/json;base64,";

const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn digit(byte: u8) -> Option<u32> {
    DIGITS
        .iter()
        .position(|digit| *digit == byte)
        .map(|at| at as u32)
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut held) = (0u32, 0u32);
    for byte in text.bytes().take_while(|byte| *byte != b'=') {
        held = held << 6 | digit(byte)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((held >> bits) as u8);
            held &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[derive(Deserialize)]
struct Map {
    sources: Vec<String>,
    mappings: String,
}

// what is at a column of a line of the bundle, and from there to the next: the file it is of,
// and the line and column in it, all counted from 0
struct Segment {
    column: u32,
    source: u32,
    line: u32,
    at: u32,
}

/// The places of some lines of a bundle.
pub(crate) struct Places {
    sources: Vec<String>,
    lines: HashMap<u32, Vec<Segment>>,
}

impl Places {
    /// The map `bundle` ends with, read for the lines in `wanted` (the first line is 1).
    pub(crate) fn of(bundle: &str, wanted: &HashSet<u32>) -> Option<Self> {
        let at = bundle.rfind(INLINE_MAP)? + INLINE_MAP.len();
        let encoded = bundle[at..].lines().next()?.trim_end();
        let map: Map = serde_json::from_slice(&base64(encoded)?).ok()?;

        // A line's segments are apart by `,` and the lines by `;`. A segment is one, four or
        // five numbers, each the difference from the one before it of its kind: the column in
        // the bundle (which starts again with each line), then the file, its line and its
        // column, then a name.
        let mut lines = HashMap::new();
        let (mut source, mut line, mut at) = (0i64, 0i64, 0i64);
        for (number, group) in map.mappings.split(';').enumerate() {
            let mut segments = Vec::new();
            let mut column = 0i64;
            for segment in group.split(',').filter(|segment| !segment.is_empty()) {
                let mut fields = [0i64; 5];
                let mut count = 0;
                let (mut value, mut shift) = (0i64, 0u32);
                for byte in segment.bytes() {
                    let digit = i64::from(digit(byte)?);
                    value |= (digit & 31).checked_shl(shift)?;
                    shift += 5;
                    if digit & 32 == 0 {
                        *fields.get_mut(count)? = if value & 1 == 1 {
                            -(value >> 1)
                        } else {
                            value >> 1
                        };
                        count += 1;
                        (value, shift) = (0, 0);
                    }
                }
                column += fields[0];
                if count < 4 {
                    continue;
                }
                source += fields[1];
                line += fields[2];
                at += fields[3];
                segments.push(Segment {
                    column: u32::try_from(column).ok()?,
                    source: u32::try_from(source).ok()?,
                    line: u32::try_from(line).ok()?,
                    at: u32::try_from(at).ok()?,
                });
            }
            let number = number as u32 + 1;
            if wanted.contains(&number) && !segments.is_empty() {
                lines.insert(number, segments);
            }
        }
        Some(Self {
            sources: map.sources,
            lines,
        })
    }

    /// The file, line and column of what is at that line and column of the bundle, all counted
    /// from 1: what the last segment at or before the column says. A file is named from the
    /// scene's folder, which a bundle's map names from the bundle's own.
    pub(crate) fn of_place(&self, line: u32, column: u32) -> Option<(&str, u32, u32)> {
        let segments = self.lines.get(&line)?;
        let after = segments.partition_point(|segment| segment.column < column);
        let segment = segments.get(after.checked_sub(1)?)?;
        let mut file = self.sources.get(segment.source as usize)?.as_str();
        while let Some(rest) = file.strip_prefix("../").or_else(|| file.strip_prefix("./")) {
            file = rest;
        }
        Some((file, segment.line + 1, segment.at + 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(sources: &str, mappings: &str) -> String {
        let map = format!(
            r#"{{"version":3,"sources":{sources},"sourcesContent":["x"],"mappings":"{mappings}","names":[]}}"#
        );
        let mut encoded = String::new();
        for chunk in map.as_bytes().chunks(3) {
            let held = chunk
                .iter()
                .fold(0u32, |held, byte| held << 8 | u32::from(*byte))
                << (8 * (3 - chunk.len()));
            for at in 0..4 {
                encoded.push(if at <= chunk.len() {
                    DIGITS[(held >> (18 - 6 * at) & 63) as usize] as char
                } else {
                    '='
                });
            }
        }
        format!("\"use strict\";\nfirst();\nsecond(); third();\n{INLINE_MAP}{encoded}\n")
    }

    fn all() -> HashSet<u32> {
        (1..10).collect()
    }

    #[test]
    fn a_place_is_what_the_segment_at_or_before_it_says() {
        // line 2: column 0 is ../src/a.ts 5:2. line 3: column 0 is a.ts 6:2, and column 10
        // is ../src/b.ts 1:0
        let bundle = bundle(r#"["../src/a.ts","../src/b.ts"]"#, ";AAIE;AACA,UCLF");
        let places = Places::of(&bundle, &all()).unwrap();
        assert_eq!(places.of_place(2, 1), Some(("src/a.ts", 5, 3)));
        assert_eq!(places.of_place(2, 7), Some(("src/a.ts", 5, 3)));
        assert_eq!(places.of_place(3, 1), Some(("src/a.ts", 6, 3)));
        assert_eq!(places.of_place(3, 10), Some(("src/a.ts", 6, 3)));
        assert_eq!(places.of_place(3, 11), Some(("src/b.ts", 1, 1)));
        // a line the map says nothing of
        assert_eq!(places.of_place(1, 1), None);
        assert_eq!(places.of_place(4, 1), None);
    }

    #[test]
    fn only_the_lines_asked_for_are_kept_and_they_are_right() {
        let bundle = bundle(r#"["../src/a.ts","../src/b.ts"]"#, ";AAIE;AACA,UCLF");
        let places = Places::of(&bundle, &HashSet::from([3])).unwrap();
        assert_eq!(places.of_place(2, 1), None);
        assert_eq!(places.of_place(3, 11), Some(("src/b.ts", 1, 1)));
    }

    #[test]
    fn a_bundle_without_a_map_it_can_read_has_no_places() {
        assert!(Places::of("\"use strict\";\nfirst();\n", &all()).is_none());
        assert!(Places::of(&format!("first();\n{INLINE_MAP}!!!!\n"), &all()).is_none());
        // a number that is not one, and a place before the file's first
        let broken = bundle(r#"["a.ts"]"#, ";A*AA");
        assert!(Places::of(&broken, &all()).is_none());
        let before = bundle(r#"["a.ts"]"#, ";AADA");
        assert!(Places::of(&before, &all()).is_none());
    }
}
