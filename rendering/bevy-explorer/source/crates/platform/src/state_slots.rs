//! Whole-or-nothing state files on storage without an atomic replace (the web's private file
//! system). A file is written in turn to two slots, each framed with a header naming its sequence
//! number and length; a reader takes the newest slot whose contents are all there. A failed write
//! is retried in the same slot, so the other keeps the latest whole file.

/// The slot file for the write numbered `seq`.
pub(crate) fn slot_name(name: &str, seq: u64) -> String {
    format!("{name}.{}", if seq % 2 == 0 { "a" } else { "b" })
}

/// Both slot files of `name`.
pub(crate) fn slot_names(name: &str) -> [String; 2] {
    [slot_name(name, 0), slot_name(name, 1)]
}

const MAGIC: &str = "dcl-state";

/// `contents` framed for the write numbered `seq`.
pub(crate) fn frame(seq: u64, contents: &[u8]) -> Vec<u8> {
    let mut framed = format!("{MAGIC} {seq} {}\n", contents.len()).into_bytes();
    framed.extend_from_slice(contents);
    framed
}

/// The sequence number and contents of a slot, when all of it is there.
fn unframe(bytes: &[u8]) -> Option<(u64, &[u8])> {
    let newline = bytes.iter().position(|&b| b == b'\n')?;
    let header = std::str::from_utf8(&bytes[..newline]).ok()?;
    let mut fields = header.split(' ');
    if fields.next()? != MAGIC {
        return None;
    }
    let seq = fields.next()?.parse().ok()?;
    let len: usize = fields.next()?.parse().ok()?;
    let contents = &bytes[newline + 1..];
    (fields.next().is_none() && contents.len() == len).then_some((seq, contents))
}

/// The newest whole slot among `slots`, with its sequence number; its contents decoded lossily,
/// so that bytes that are not text leave the caller's parser to reject them.
pub(crate) fn newest(slots: &[Vec<u8>]) -> Option<(u64, String)> {
    slots
        .iter()
        .filter_map(|bytes| unframe(bytes))
        .max_by_key(|(seq, _)| *seq)
        .map(|(seq, contents)| (seq, String::from_utf8_lossy(contents).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The newest whole slot wins; one cut short, even inside a multi-byte character, is passed
    // over for the one before it.
    #[test]
    fn the_newest_whole_slot_wins() {
        let older = frame(4, "[\"plaza\"]".as_bytes());
        let newer = frame(5, "[\"café\"]".as_bytes());
        assert_eq!(
            newest(&[older.clone(), newer.clone()]),
            Some((5, "[\"café\"]".into()))
        );
        let cut = newer[..newer.len() - 4].to_vec();
        assert!(std::str::from_utf8(&cut).is_err());
        assert_eq!(newest(&[cut, older]), Some((4, "[\"plaza\"]".into())));
        assert_eq!(newest(&[b"not a slot".to_vec()]), None);
        assert_eq!(newest(&[]), None);
    }

    // The next write goes to the slot the latest whole write did not use.
    #[test]
    fn consecutive_writes_alternate_slots() {
        assert_ne!(slot_name("q", 5), slot_name("q", 6));
        assert_eq!(slot_name("q", 6), slot_name("q", 8));
        assert_eq!(slot_names("q"), [slot_name("q", 0), slot_name("q", 1)]);
    }

    // Whole bytes that are not text come back lossily, for the caller to reject.
    #[test]
    fn a_whole_slot_that_is_not_text_is_decoded_lossily() {
        let (_, contents) = newest(&[frame(1, &[b'[', 0xff, b']'])]).unwrap();
        assert_eq!(contents, "[\u{fffd}]");
    }
}
