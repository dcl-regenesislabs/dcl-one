//! Checks downloaded bytes against a supplied content hash.
//!
//! Covers the hashes decentraland deployments use (`@dcl/hashing`):
//! - `Qm…`: the sha-256 of the bytes in a CIDv0 wrapper (decentraland's own scheme, not an ipfs
//!   file hash).
//! - `bafkrei…`: CIDv1 of the raw bytes. Deployments use it for files of up to one chunk; a raw
//!   CID names the sha-256 of all the bytes whatever their size.
//! - `bafybei…`: CIDv1 of the unixfs file node over 256KiB raw chunks, at most 174 links per
//!   node. Ipfs allows other chunkings, which give other hashes for the same bytes: a file
//!   hashed that way would not match. None did across 4574 files of live scenes, worlds,
//!   wearables and emotes (2026-11).
//!
//! Any other name (a realm's own file names, another codec or hash function) is treated as unknown.

use multihash_codetable::{Code, MultihashDigest};

const CHUNK_SIZE: usize = 262144;
const MAX_LINKS: usize = 174;
const RAW: u8 = 0x55;
const DAG_PB: u8 = 0x70;

/// What a content hash says about some bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Check {
    /// The bytes are what the hash names.
    Matches,
    /// The hash is one this module computes, and it names other bytes.
    Differs,
    /// Not a hash this module computes: it says nothing about the bytes.
    Unknown,
}

fn cid_v1_codec(hash: &str) -> Option<u8> {
    match (hash.len(), hash.get(..7)) {
        (59, Some("bafkrei")) => Some(RAW),
        (59, Some("bafybei")) => Some(DAG_PB),
        _ => None,
    }
}

fn is_cid_v0(hash: &str) -> bool {
    hash.len() == 46 && hash.starts_with("Qm")
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn is_content_hash_filename(hash: &str) -> bool {
    (is_cid_v0(hash) || cid_v1_codec(hash).is_some())
        && hash.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

pub(crate) fn check_content_hash(hash: &str, bytes: &[u8]) -> Check {
    // base58 of a sha-256 multihash, and base32 of a sha-256 CIDv1 behind its `b` prefix
    let computed = if is_cid_v0(hash) {
        let mut multihash = vec![0x12, 0x20];
        multihash.extend(sha256(bytes));
        base58(&multihash)
    } else {
        match cid_v1_codec(hash) {
            Some(RAW) => format!("b{}", base32(&cid(RAW, bytes))),
            Some(DAG_PB) => format!("b{}", base32(&file_cid(bytes))),
            _ => return Check::Unknown,
        }
    };
    if hash == computed {
        Check::Matches
    } else {
        Check::Differs
    }
}

pub fn matches_content_hash(hash: &str, bytes: &[u8]) -> bool {
    check_content_hash(hash, bytes) == Check::Matches
}

/// True when `hash` has the form of a deployment's content hash: it names immutable bytes,
/// whichever scene's content map holds it.
pub(crate) fn is_content_hash(hash: &str) -> bool {
    is_cid_v0(hash) || cid_v1_codec(hash).is_some()
}

/// The raw-leaf CIDv1 (`bafkrei…`) of `bytes`, for fixtures that need a matching hash.
#[cfg(test)]
pub(crate) fn raw_cid(bytes: &[u8]) -> String {
    format!("b{}", base32(&cid(RAW, bytes)))
}

/// A cache name for bytes known only by the url they were fetched from: a digest of the url,
/// lower-case base32, safe as a file name.
pub(crate) fn url_cache_name(url: &str) -> String {
    format!("u{}", base32(&sha256(url.as_bytes())))
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Code::Sha2_256
        .digest(bytes)
        .digest()
        .try_into()
        .expect("sha-256 is 32 bytes")
}

// binary CIDv1 with a sha-256 multihash
fn cid(codec: u8, block: &[u8]) -> Vec<u8> {
    let mut cid = vec![0x01, codec, 0x12, 0x20];
    cid.extend(sha256(block));
    cid
}

struct Node {
    cid: Vec<u8>,
    // bytes of file content under this node
    file_size: u64,
    // bytes of all blocks under this node, itself included
    total_size: u64,
}

fn file_cid(bytes: &[u8]) -> Vec<u8> {
    let mut nodes: Vec<Node> = if bytes.is_empty() {
        vec![leaf(bytes)]
    } else {
        bytes.chunks(CHUNK_SIZE).map(leaf).collect()
    };
    while nodes.len() > 1 {
        nodes = nodes.chunks(MAX_LINKS).map(parent).collect();
    }
    nodes.remove(0).cid
}

fn leaf(chunk: &[u8]) -> Node {
    Node {
        cid: cid(RAW, chunk),
        file_size: chunk.len() as u64,
        total_size: chunk.len() as u64,
    }
}

// the dag-pb block of a unixfs file node linking to `children`
fn parent(children: &[Node]) -> Node {
    let file_size = children.iter().map(|child| child.file_size).sum();

    // unixfs Data { Type = File, filesize, blocksizes }
    let mut unixfs = vec![0x08, 0x02, 0x18];
    varint(&mut unixfs, file_size);
    for child in children {
        unixfs.push(0x20);
        varint(&mut unixfs, child.file_size);
    }

    // PBNode { Links, Data }, links first
    let mut block = Vec::new();
    for child in children {
        // PBLink { Hash, Name = "", Tsize }
        let mut link = vec![0x0a];
        varint(&mut link, child.cid.len() as u64);
        link.extend(&child.cid);
        link.extend([0x12, 0x00, 0x18]);
        varint(&mut link, child.total_size);

        block.push(0x12);
        varint(&mut block, link.len() as u64);
        block.extend(link);
    }
    block.push(0x0a);
    varint(&mut block, unixfs.len() as u64);
    block.extend(unixfs);

    Node {
        cid: cid(DAG_PB, &block),
        file_size,
        total_size: block.len() as u64 + children.iter().map(|child| child.total_size).sum::<u64>(),
    }
}

fn varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

// rfc4648 lowercase, unpadded
fn base32(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = String::new();
    let (mut value, mut bits) = (0u32, 0);
    for byte in bytes {
        value = (value << 8) | *byte as u32;
        bits += 8;
        while bits >= 5 {
            out.push(ALPHABET[(value >> (bits - 5)) as usize & 31] as char);
            bits -= 5;
        }
        value &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(ALPHABET[(value << (5 - bits)) as usize & 31] as char);
    }
    out
}

// bitcoin alphabet
fn base58(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    // little-endian base-58 digits
    let mut digits: Vec<u8> = Vec::new();
    for byte in bytes {
        let mut carry = *byte as u32;
        for digit in digits.iter_mut() {
            carry += (*digit as u32) << 8;
            *digit = (carry % 58) as u8;
            carry /= 58;
        }
        while carry > 0 {
            digits.push((carry % 58) as u8);
            carry /= 58;
        }
    }
    let leading_zeros = bytes.iter().take_while(|byte| **byte == 0).count();
    std::iter::repeat_n(b'1', leading_zeros)
        .chain(digits.iter().rev().map(|digit| ALPHABET[*digit as usize]))
        .map(char::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // `i % 251` for `len` bytes; expected hashes are from `@dcl/hashing` 1.1.3 (`hashV1`, `hashV0`)
    fn content(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn single_chunk_files() {
        for (len, v1, v0) in [
            (
                0,
                "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
                "QmdfTbBqBPQ7VNxZEYEj14VmRuZBkqFbiwReogJgS1zR1n",
            ),
            (
                1000,
                "bafkreicojquuwmy7piqjti3zx3buxh47ya64i2vumxmzr5gwqpnfgsd6nu",
                "QmTcHsGD2NnEbei2GLnpWibHQf7VFbCCh8BwwDsCbizyEc",
            ),
            (
                CHUNK_SIZE,
                "bafkreibruh455iawsviqslif5c7uurdcfdemh22mtnytyzvnzn75kpejxy",
                "QmRgPwRd8PpGwUY6g1yqHvqDMKeR3o5obr1fiNj5Nu3XNM",
            ),
        ] {
            let bytes = content(len);
            assert!(matches_content_hash(v1, &bytes), "{len} {v1}");
            assert!(matches_content_hash(v0, &bytes), "{len} {v0}");
        }
    }

    #[test]
    fn chunked_files() {
        for (len, v1, v0) in [
            (
                CHUNK_SIZE + 1,
                "bafybeiexg2oqkfnj56l7fcmawswqbijt5shq4b5rg6a546uwpkqqzwjioi",
                "QmVUgDpQtVyPdvzgVPV86s8ya9NCJkF54eYVkuzhZ487SZ",
            ),
            (
                600000,
                "bafybeicp64het67shnhxiyl3sg5mylxqop6pnqsqpfecb6pmni2ghoxzom",
                "QmSaH6CewmjdYLgsHPG5K1wx5kY3X3tsEAMnLsELvxVWCX",
            ),
            // a full root node, then one byte into a second level
            (
                MAX_LINKS * CHUNK_SIZE,
                "bafybeihpe5snhzneq7xs53nivmsopto5lrogo3wjynauqylqeym5a3irbm",
                "QmNyHHapXfdFiTvFEQFvag5sjM7fhSV1MRuewiXk5of5m4",
            ),
            (
                MAX_LINKS * CHUNK_SIZE + 1,
                "bafybeib4y7ghw2rq7bracc4xwtxrbzo7cfvagdpte2tmrkgwl6dyard3cm",
                "QmbKbiNfuGWWqJzDf2EEhh5m8rs2huM8St7d88z92FqpjG",
            ),
        ] {
            let bytes = content(len);
            assert!(matches_content_hash(v1, &bytes), "{len} {v1}");
            assert!(matches_content_hash(v0, &bytes), "{len} {v0}");
        }
    }

    #[test]
    fn a_raw_cid_names_all_the_bytes_whatever_their_size() {
        for len in [CHUNK_SIZE + 1, 3 * CHUNK_SIZE] {
            let bytes = content(len);
            let raw = raw_cid(&bytes);
            assert!(raw.starts_with("bafkrei"));
            assert!(matches_content_hash(&raw, &bytes));
            assert!(!matches_content_hash(&raw, &bytes[1..]));
        }
    }

    #[test]
    fn other_bytes_and_other_hashes_do_not_match() {
        let bytes = content(1000);
        let mut other = bytes.clone();
        other[0] ^= 1;
        for hash in [
            "bafkreicojquuwmy7piqjti3zx3buxh47ya64i2vumxmzr5gwqpnfgsd6nu",
            "QmTcHsGD2NnEbei2GLnpWibHQf7VFbCCh8BwwDsCbizyEc",
        ] {
            assert!(matches_content_hash(hash, &bytes));
            assert!(!matches_content_hash(hash, &other));
        }
        // not a content hash: the url digests of `IpfsType::UrlCached`, preview's `b64-` ids
        assert!(!matches_content_hash("b64-L1VzZXJz", &bytes));
        assert!(!matches_content_hash("", &bytes));
    }

    #[test]
    fn content_hashes_are_told_from_other_names() {
        for hash in [
            "bafkreicojquuwmy7piqjti3zx3buxh47ya64i2vumxmzr5gwqpnfgsd6nu",
            "bafybeiexg2oqkfnj56l7fcmawswqbijt5shq4b5rg6a546uwpkqqzwjioi",
            "QmTcHsGD2NnEbei2GLnpWibHQf7VFbCCh8BwwDsCbizyEc",
        ] {
            assert!(is_content_hash(hash), "{hash}");
        }
        for name in [
            "b64-L1VzZXJz",
            "https://example.com/model.glb",
            "models/tree.glb",
            "",
        ] {
            assert!(!is_content_hash(name), "{name}");
        }
    }

    #[test]
    fn only_the_hashes_this_module_computes_are_checked() {
        let bytes = content(1000);
        let v1 = "bafkreicojquuwmy7piqjti3zx3buxh47ya64i2vumxmzr5gwqpnfgsd6nu";
        let v0 = "QmTcHsGD2NnEbei2GLnpWibHQf7VFbCCh8BwwDsCbizyEc";
        let chunked = "bafybeiexg2oqkfnj56l7fcmawswqbijt5shq4b5rg6a546uwpkqqzwjioi";
        assert_eq!(check_content_hash(v1, &bytes), Check::Matches);
        assert_eq!(check_content_hash(v0, &bytes), Check::Matches);
        for hash in [v1, v0, chunked] {
            assert_eq!(
                check_content_hash(hash, &bytes[1..]),
                Check::Differs,
                "{hash}"
            );
        }
        for name in [
            "b64-L1VzZXJz",
            "",
            "scene.glb",
            // another hash function or codec, or the right prefix at the wrong length
            &format!("bafkr4i{}", &v1[7..]),
            &format!("bafyreih{}", &v1[8..]),
            &v0[..20],
            &format!("{v1}a"),
        ] {
            assert_eq!(check_content_hash(name, &bytes), Check::Unknown, "{name}");
        }
    }
}
