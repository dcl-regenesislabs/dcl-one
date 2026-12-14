use anyhow::{Result, bail};

/// How many keys at the start of an object each key of the object is
/// compared with one by one. A key that is none of these is found through
/// [`KeyIndex`], which holds the keys of the object after these: a key
/// compared with every key of its object makes the time of the object grow
/// with the square of its key count, and the index makes it grow with the
/// count. An object of up to this many keys computes no hash and has no
/// slots.
///
/// 32 keeps the one-by-one comparison of a key to at most 32 keys, and keeps
/// the hash and the slots of the index out of an object that small. The
/// benchmark `crdt_gen::bench::objects_with_repeated_keys` times objects
/// below and above this count.
const OBJECT_SCAN_KEYS: usize = 32;

/// Where the keys of one object past the first [`OBJECT_SCAN_KEYS`] are in
/// its entries, by the hash of the key. It holds no copy of a key: a slot is
/// the hash and the position, and the key is read from the entries.
///
/// A lookup ([`KeyIndex::get`]) walks the slots one time, from the slot of
/// the hash to the slot of the key or, for a key the index does not hold, to
/// the first free slot. It compares the hash in each slot of the walk and
/// compares the key only in a slot with an equal hash: in the slot of the
/// key itself, and in the slot of each different key with the same hash that
/// the walk passes.
///
/// An insert ([`KeyIndex::insert`]) that does not grow the slots writes the
/// free slot where the lookup of the key ended. It walks no slot and
/// compares no key.
///
/// An insert that would take more than half of the slots grows them first
/// to two times their count, and to 64 from none. The growth walks one time
/// for each key the index holds and one time for the new key, each from the
/// slot of the hash to the first free slot. It reads the hash from the slot,
/// computes no hash and compares no key. Because the count doubles, all
/// growths of one object walk for fewer than two times the keys its index
/// holds, and for one new key in each growth.
#[derive(Default)]
struct KeyIndex {
    /// Open addressing with linear probing over a power-of-two count of
    /// slots, at most half of them taken. A slot is the hash of a key and
    /// the position of its entry, [`KeyIndex::FREE`] when the slot is free.
    slots: Vec<(usize, usize)>,
    taken: usize,
}

impl KeyIndex {
    const FREE: usize = usize::MAX;

    /// The steps of FNV-1a (xor a byte, multiply by the 32-bit FNV prime)
    /// over the bytes of `key`, from the 32-bit offset basis, in `usize`
    /// arithmetic. Where `usize` is 32 bits wide this is 32-bit FNV-1a.
    /// Where it is 64 bits wide the product wraps at 64 bits, so the result
    /// is a 64-bit hash that is not 64-bit FNV-1a. Keys that share a hash
    /// make a lookup compare more keys, at most each key the index holds one
    /// time.
    fn hash(key: &str) -> usize {
        key.bytes().fold(0x811c_9dc5, |hash: usize, byte| {
            (hash ^ usize::from(byte)).wrapping_mul(0x0100_0193)
        })
    }

    /// `Ok` with the position of the entry of `key` when the index holds it.
    /// Else `Err` with the free slot where the walk ended, which
    /// [`KeyIndex::insert`] takes for this key. An index with no slots
    /// answers `Err(0)`: the insert grows the slots and does not read it.
    fn get(&self, entries: &[(String, JsValue)], hash: usize, key: &str) -> Result<usize, usize> {
        if self.slots.is_empty() {
            return Err(0);
        }
        let mask = self.slots.len() - 1;
        let mut slot = hash & mask;
        loop {
            let (slot_hash, position) = self.slots[slot];
            if position == Self::FREE {
                return Err(slot);
            }
            if slot_hash == hash && entries[position].0 == key {
                return Ok(position);
            }
            slot = (slot + 1) & mask;
        }
    }

    /// Adds a key that the index does not hold. `free` is the slot that
    /// [`KeyIndex::get`] answered for this key, with no insert between the
    /// two calls.
    fn insert(&mut self, free: usize, hash: usize, position: usize) {
        if (self.taken + 1) * 2 > self.slots.len() {
            let slots = (self.slots.len() * 2).max(64);
            let old = std::mem::replace(&mut self.slots, vec![(0, Self::FREE); slots]);
            for (hash, position) in old {
                if position != Self::FREE {
                    self.place(hash, position);
                }
            }
            self.place(hash, position);
        } else {
            debug_assert_eq!(self.slots[free].1, Self::FREE);
            self.slots[free] = (hash, position);
        }
        self.taken += 1;
    }

    /// Puts a key in the first free slot from the slot of its hash.
    fn place(&mut self, hash: usize, position: usize) {
        let mask = self.slots.len() - 1;
        let mut slot = hash & mask;
        while self.slots[slot].1 != Self::FREE {
            slot = (slot + 1) & mask;
        }
        self.slots[slot] = (hash, position);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum JsValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsValue>),
    Object(Vec<(String, JsValue)>),
}

impl JsValue {
    pub fn get(&self, key: &str) -> Option<&JsValue> {
        match self {
            JsValue::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsValue::String(s) => Some(s),
            _ => None,
        }
    }
}

/// Assign like a JS object: a repeated key keeps its first position, last value.
pub fn set(obj: &mut Vec<(String, JsValue)>, key: String, value: JsValue) {
    if let Some(entry) = obj.iter_mut().find(|(k, _)| *k == key) {
        entry.1 = value;
    } else {
        obj.push((key, value));
    }
}

pub fn parse(s: &str) -> Result<JsValue> {
    let mut p = Parser {
        s,
        b: s.as_bytes(),
        i: 0,
    };
    p.ws();
    let v = p.value()?;
    p.ws();
    if p.i != p.b.len() {
        bail!("trailing characters at byte {}", p.i);
    }
    Ok(v)
}

struct Parser<'a> {
    s: &'a str,
    b: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn value(&mut self) -> Result<JsValue> {
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => Ok(JsValue::String(self.string()?)),
            Some(b't') => {
                self.lit("true")?;
                Ok(JsValue::Bool(true))
            }
            Some(b'f') => {
                self.lit("false")?;
                Ok(JsValue::Bool(false))
            }
            Some(b'n') => {
                self.lit("null")?;
                Ok(JsValue::Null)
            }
            Some(c) if c == b'-' || c.is_ascii_digit() => self.number(),
            _ => bail!("unexpected input at byte {}", self.i),
        }
    }

    fn lit(&mut self, word: &str) -> Result<()> {
        if self.b[self.i..].starts_with(word.as_bytes()) {
            self.i += word.len();
            Ok(())
        } else {
            bail!("invalid literal at byte {}", self.i)
        }
    }

    fn object(&mut self) -> Result<JsValue> {
        self.i += 1;
        let mut entries: Vec<(String, JsValue)> = Vec::new();
        let mut index = KeyIndex::default();
        self.ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Ok(JsValue::Object(entries));
        }
        loop {
            self.ws();
            if self.peek() != Some(b'"') {
                bail!("expected object key at byte {}", self.i);
            }
            let key = self.string()?;
            self.ws();
            if self.peek() != Some(b':') {
                bail!("expected ':' at byte {}", self.i);
            }
            self.i += 1;
            self.ws();
            let val = self.value()?;
            // A repeated key keeps its first position and takes its last
            // value, as in a JavaScript object.
            let scanned = entries.len().min(OBJECT_SCAN_KEYS);
            if let Some(entry) = entries[..scanned].iter_mut().find(|(k, _)| *k == key) {
                entry.1 = val;
            } else if entries.len() < OBJECT_SCAN_KEYS {
                entries.push((key, val));
            } else {
                let hash = KeyIndex::hash(&key);
                match index.get(&entries, hash, &key) {
                    Ok(position) => entries[position].1 = val,
                    Err(free) => {
                        index.insert(free, hash, entries.len());
                        entries.push((key, val));
                    }
                }
            }
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    return Ok(JsValue::Object(entries));
                }
                _ => bail!("expected ',' or '}}' at byte {}", self.i),
            }
        }
    }

    fn array(&mut self) -> Result<JsValue> {
        self.i += 1;
        let mut items = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            return Ok(JsValue::Array(items));
        }
        loop {
            self.ws();
            items.push(self.value()?);
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    return Ok(JsValue::Array(items));
                }
                _ => bail!("expected ',' or ']' at byte {}", self.i),
            }
        }
    }

    fn hex4(&mut self) -> Result<u16> {
        if self.i + 4 > self.b.len() {
            bail!("truncated \\u escape");
        }
        let mut v: u16 = 0;
        for _ in 0..4 {
            let c = self.b[self.i];
            let d = match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                b'A'..=b'F' => c - b'A' + 10,
                _ => bail!("bad hex digit in \\u escape at byte {}", self.i),
            };
            v = v * 16 + d as u16;
            self.i += 1;
        }
        Ok(v)
    }

    fn unicode_escape(&mut self) -> Result<char> {
        let u = self.hex4()?;
        if (0xD800..0xDC00).contains(&u) {
            if self.peek() != Some(b'\\') || self.b.get(self.i + 1) != Some(&b'u') {
                bail!("lone surrogate in string (unsupported)");
            }
            self.i += 2;
            let lo = self.hex4()?;
            if !(0xDC00..0xE000).contains(&lo) {
                bail!("lone surrogate in string (unsupported)");
            }
            let cp = 0x10000 + (((u as u32) - 0xD800) << 10) + ((lo as u32) - 0xDC00);
            return Ok(char::from_u32(cp).expect("valid supplementary codepoint"));
        }
        if (0xDC00..0xE000).contains(&u) {
            bail!("lone surrogate in string (unsupported)");
        }
        Ok(char::from_u32(u as u32).expect("valid BMP codepoint"))
    }

    fn string(&mut self) -> Result<String> {
        self.i += 1;
        let run_start = self.i;
        while self.i < self.b.len() {
            let c = self.b[self.i];
            if c == b'"' {
                let s = self.s[run_start..self.i].to_owned();
                self.i += 1;
                return Ok(s);
            }
            if c == b'\\' || c < 0x20 {
                break;
            }
            self.i += 1;
        }
        let mut out = String::from(&self.s[run_start..self.i]);
        loop {
            let Some(c) = self.peek() else {
                bail!("unterminated string");
            };
            match c {
                b'"' => {
                    self.i += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.i += 1;
                    let Some(e) = self.peek() else {
                        bail!("unterminated escape");
                    };
                    self.i += 1;
                    out.push(match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => self.unicode_escape()?,
                        _ => bail!("invalid escape at byte {}", self.i),
                    });
                }
                0x00..=0x1f => bail!("raw control character in string at byte {}", self.i),
                _ => {
                    let start = self.i;
                    while self.i < self.b.len() {
                        let b = self.b[self.i];
                        if b == b'"' || b == b'\\' || b < 0x20 {
                            break;
                        }
                        self.i += 1;
                    }
                    out.push_str(&self.s[start..self.i]);
                }
            }
        }
    }

    fn digits(&mut self) -> bool {
        let start = self.i;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.i += 1;
        }
        self.i > start
    }

    fn number(&mut self) -> Result<JsValue> {
        let start = self.i;
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        match self.peek() {
            Some(b'0') => self.i += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => bail!("invalid number at byte {}", self.i),
        }
        if self.peek() == Some(b'.') {
            self.i += 1;
            if !self.digits() {
                bail!("invalid number at byte {}", self.i);
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if !self.digits() {
                bail!("invalid number at byte {}", self.i);
            }
        }
        let text = &self.s[start..self.i];
        Ok(JsValue::Number(text.parse::<f64>()?))
    }
}

pub fn stringify(v: &JsValue) -> Result<String> {
    let mut out = String::new();
    write_with(v, &mut out, &write_number)?;
    Ok(out)
}

/// `JSON.stringify` layout (no whitespace, `for...in` key order) with the
/// number rendering supplied by `num`.
pub(crate) fn write_with(
    v: &JsValue,
    out: &mut String,
    num: &dyn Fn(f64, &mut String) -> Result<()>,
) -> Result<()> {
    match v {
        JsValue::Null => out.push_str("null"),
        JsValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        JsValue::Number(n) => num(*n, out)?,
        JsValue::String(s) => write_string(s, out),
        JsValue::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_with(item, out, num)?;
            }
            out.push(']');
        }
        JsValue::Object(entries) => {
            out.push('{');
            let mut has_indexed = false;
            for (k, _) in entries {
                if array_index(k).is_some() {
                    has_indexed = true;
                    break;
                }
            }
            if !has_indexed {
                for (idx, (k, val)) in entries.iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    write_string(k, out);
                    out.push(':');
                    write_with(val, out, num)?;
                }
            } else {
                for (idx, (k, val)) in ordered_entries(entries).into_iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    write_string(k, out);
                    out.push(':');
                    write_with(val, out, num)?;
                }
            }
            out.push('}');
        }
    }
    Ok(())
}

/// The canonical array index a key spells, if any (`"0"`..`"4294967294"`,
/// no leading zero, no sign).
pub(crate) fn array_index(k: &str) -> Option<u32> {
    let bytes = k.as_bytes();
    if bytes.is_empty() || bytes.len() > 10 {
        return None;
    }
    if bytes.len() > 1 && bytes[0] == b'0' {
        return None;
    }
    let mut acc: u64 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc * 10 + u64::from(b - b'0');
    }
    u32::try_from(acc).ok().filter(|&n| n != u32::MAX)
}

/// `for...in` order: array indices ascending, then the rest in insertion order.
pub(crate) fn ordered_entries<T>(entries: &[(String, T)]) -> Vec<&(String, T)> {
    let mut indexed: Vec<(u32, &(String, T))> = Vec::new();
    let mut rest: Vec<&(String, T)> = Vec::new();
    for entry in entries {
        match array_index(&entry.0) {
            Some(n) => indexed.push((n, entry)),
            None => rest.push(entry),
        }
    }
    indexed.sort_by_key(|(n, _)| *n);
    indexed.into_iter().map(|(_, e)| e).chain(rest).collect()
}

fn write_number(v: f64, out: &mut String) -> Result<()> {
    if !v.is_finite() {
        out.push_str("null");
        return Ok(());
    }
    if v == 0.0 {
        out.push('0');
        return Ok(());
    }
    let a = v.abs();
    if !(1e-6..1e21).contains(&a) {
        bail!(
            "number {v:e} requires ECMAScript exponent formatting (unsupported for entity parity)"
        );
    }
    use std::fmt::Write as _;
    let _ = write!(out, "{v}");
    Ok(())
}

pub(crate) fn write_string(s: &str, out: &mut String) {
    out.push('"');
    let bytes = s.as_bytes();
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'"' || b == b'\\' || b < 0x20 {
            if i > start {
                out.push_str(&s[start..i]);
            }
            match b {
                b'"' => out.push_str("\\\""),
                b'\\' => out.push_str("\\\\"),
                0x08 => out.push_str("\\b"),
                0x0c => out.push_str("\\f"),
                b'\n' => out.push_str("\\n"),
                b'\r' => out.push_str("\\r"),
                b'\t' => out.push_str("\\t"),
                _ => {
                    use std::fmt::Write as _;
                    let _ = write!(out, "\\u{:04x}", b);
                }
            }
            start = i + 1;
        }
    }
    if start < bytes.len() {
        out.push_str(&s[start..]);
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(v: f64) -> String {
        stringify(&JsValue::Number(v)).unwrap()
    }

    fn roundtrip(input: &str) -> String {
        stringify(&parse(input).unwrap()).unwrap()
    }

    #[test]
    fn numbers_match_js_tostring() {
        assert_eq!(n(8.0), "8");
        assert_eq!(n(-0.0), "0");
        assert_eq!(n(0.1), "0.1");
        assert_eq!(n(1e20), "100000000000000000000");
        assert_eq!(n(5.5), "5.5");
        assert_eq!(n(1e-6), "0.000001");
        assert_eq!(n(123456789012345678000.0), "123456789012345680000");
        assert_eq!(n(9007199254740992.0), "9007199254740992");
        assert_eq!(n(1.75e12), "1750000000000");
        assert_eq!(n(33.333333333333336), "33.333333333333336");
        assert_eq!(n(-12.25), "-12.25");
        assert_eq!(n(16.000000000000004), "16.000000000000004");
    }

    #[test]
    fn numbers_outside_fixed_range_rejected() {
        assert!(stringify(&JsValue::Number(1e21)).is_err());
        assert!(stringify(&JsValue::Number(1e-7)).is_err());
        assert!(stringify(&JsValue::Number(-9.5e-7)).is_err());
    }

    #[test]
    fn integer_like_keys_sort_first() {
        assert_eq!(
            roundtrip(r#"{"b":1,"2":2,"1":3,"a":{"10":true,"x":[1.5,8,0.1],"02":"n"}}"#),
            r#"{"1":3,"2":2,"b":1,"a":{"10":true,"x":[1.5,8,0.1],"02":"n"}}"#
        );
        assert_eq!(
            roundtrip(r#"{"4294967295":1,"4294967294":2,"zz":3}"#),
            r#"{"4294967294":2,"4294967295":1,"zz":3}"#
        );
    }

    #[test]
    fn duplicate_keys_last_value_first_position() {
        assert_eq!(roundtrip(r#"{"a":1,"b":2,"a":3}"#), r#"{"a":3,"b":2}"#);
    }

    #[test]
    fn large_object_preserves_duplicate_key_order_across_index_threshold() {
        let mut parts = Vec::new();
        for i in 0..200 {
            parts.push(format!("\"k{i}\":{i}"));
        }
        // A key among the first `OBJECT_SCAN_KEYS` and one after them, named again.
        parts.push("\"k2\":999".to_string());
        parts.push("\"k150\":888".to_string());
        parts.push("\"k2\":777".to_string());
        let raw = format!("{{{}}}", parts.join(","));
        let parsed = parse(&raw).unwrap();
        let JsValue::Object(entries) = &parsed else {
            panic!("expected object");
        };
        assert_eq!(entries.len(), 200);
        assert_eq!(entries[2], ("k2".to_string(), JsValue::Number(777.0)));
        assert_eq!(entries[150], ("k150".to_string(), JsValue::Number(888.0)));
        assert_eq!(entries[0], ("k0".to_string(), JsValue::Number(0.0)));
        assert_eq!(entries[199], ("k199".to_string(), JsValue::Number(199.0)));
    }

    /// The object that `set` makes from the same members, one assignment
    /// for each member in order.
    fn assigned_values(members: &[(String, JsValue)]) -> JsValue {
        let mut entries = Vec::new();
        for (key, value) in members {
            set(&mut entries, key.clone(), value.clone());
        }
        JsValue::Object(entries)
    }

    /// [`assigned_values`] for members that are numbers.
    fn assigned(members: &[(String, f64)]) -> JsValue {
        let members: Vec<(String, JsValue)> = members
            .iter()
            .map(|(key, value)| (key.clone(), JsValue::Number(*value)))
            .collect();
        assigned_values(&members)
    }

    /// The JSON text of these members with no braces, for keys that need no
    /// escape.
    fn members_text(members: &[(String, f64)]) -> String {
        members
            .iter()
            .map(|(key, value)| format!("\"{key}\":{value}"))
            .collect::<Vec<_>>()
            .join(",")
    }

    /// The JSON text of an object with these members.
    fn object_text(members: &[(String, f64)]) -> String {
        format!("{{{}}}", members_text(members))
    }

    /// `count` different keys `{prefix}0`, `{prefix}1`, ... with their number
    /// as the value.
    fn numbered(prefix: &str, count: u32) -> Vec<(String, f64)> {
        (0..count)
            .map(|i| (format!("{prefix}{i}"), f64::from(i)))
            .collect()
    }

    #[test]
    fn an_object_of_any_size_is_the_object_that_assignment_makes() {
        // Around `OBJECT_SCAN_KEYS`, at the first size of the index (64 slots
        // hold 32 keys) and past several of its growths.
        for unique in [0, 1, 31, 32, 33, 63, 64, 65, 97, 200, 5000] {
            let mut members: Vec<(String, f64)> = Vec::new();
            for i in 0..unique {
                members.push((format!("k{i}"), f64::from(i)));
                // A key named again at once, and one from far before.
                if i % 7 == 3 {
                    members.push((format!("k{i}"), f64::from(i) + 0.5));
                }
                if i % 5 == 4 {
                    members.push((format!("k{}", i / 3), -f64::from(i)));
                }
            }
            // Each third key again after the last new one.
            for i in (0..unique).step_by(3) {
                members.push((format!("k{i}"), f64::from(i) + 0.25));
            }
            let text = members
                .iter()
                .map(|(key, value)| format!("\"{key}\":{value}"))
                .collect::<Vec<_>>()
                .join(",");
            let parsed = parse(&format!("{{{text}}}")).unwrap();
            assert_eq!(parsed, assigned(&members), "{unique} keys");
            let JsValue::Object(entries) = &parsed else {
                panic!("expected object");
            };
            assert_eq!(entries.len(), usize::try_from(unique).unwrap());
        }
    }

    /// Two different keys with one hash where `usize` is 64 bits wide, and
    /// so where it is 32 bits wide: that hash is the low half of the 64-bit
    /// one (`0x97c8a5bd` for both). Found by a collision search on
    /// `KeyIndex::hash` in 64-bit arithmetic over keys of 11 characters of
    /// `A-Za-z0-9-_`: chains of hashes, each hash written as the next key,
    /// run until two chains meet, and the two keys before the meeting point
    /// are the pair.
    const ONE_HASH: (&str, &str) = ("wosmJKEq68O", "u8Q5OgzbPkB");

    #[test]
    fn different_keys_with_one_hash_are_different_members() {
        let (first, second) = ONE_HASH;
        assert_ne!(first, second);
        assert_eq!(KeyIndex::hash(first), KeyIndex::hash(second));
        // Both keys are past the first `OBJECT_SCAN_KEYS`, so the index holds
        // them in two slots with one hash.
        let mut members = numbered("k", 40);
        members.push((first.to_string(), 1.0));
        members.push((second.to_string(), 2.0));
        members.push(("k35".to_string(), 3.0));
        members.push((first.to_string(), 4.0));
        // Enough new keys for the index to grow with the two keys in it.
        members.extend(numbered("m", 40));
        members.push((second.to_string(), 5.0));
        members.push((first.to_string(), 6.0));
        let parsed = parse(&object_text(&members)).unwrap();
        assert_eq!(parsed, assigned(&members));
        let JsValue::Object(entries) = &parsed else {
            panic!("expected object");
        };
        assert_eq!(entries.len(), 82);
        assert_eq!(entries[35], ("k35".to_string(), JsValue::Number(3.0)));
        assert_eq!(entries[40], (first.to_string(), JsValue::Number(6.0)));
        assert_eq!(entries[41], (second.to_string(), JsValue::Number(5.0)));
    }

    #[test]
    fn an_indexed_object_inside_an_indexed_object() {
        // Two objects of more than `OBJECT_SCAN_KEYS` keys, each with a key
        // of the first `OBJECT_SCAN_KEYS` and keys after them named again.
        let mut kept = numbered("i", 50);
        kept.push(("i45".to_string(), 1000.0));
        kept.push(("i3".to_string(), 2000.0));
        kept.push(("i49".to_string(), 3000.0));
        let mut last = numbered("j", 70);
        last.push(("j33".to_string(), -1.0));
        last.push(("j69".to_string(), -2.0));
        last.push(("j0".to_string(), -3.0));

        let mut texts: Vec<String> = Vec::new();
        let mut members: Vec<(String, JsValue)> = Vec::new();
        let mut member = |key: &str, text: String, value: JsValue| {
            texts.push(format!("\"{key}\":{text}"));
            members.push((key.to_string(), value));
        };
        let number = |value: f64| (value.to_string(), JsValue::Number(value));
        for (key, value) in numbered("o", 40) {
            let (text, value) = number(value);
            member(&key, text, value);
        }
        // Past the 32nd key of the outer object: the two inner objects.
        member("inner", object_text(&kept), assigned(&kept));
        member("kept", object_text(&kept), assigned(&kept));
        for (key, value) in [("o35", 350.0), ("o3", 30.0)] {
            let (text, value) = number(value);
            member(key, text, value);
        }
        // New keys after the inner objects, enough for the outer index to grow.
        for (key, value) in numbered("p", 40) {
            let (text, value) = number(value);
            member(&key, text, value);
        }
        member("inner", object_text(&last), assigned(&last));
        let (text, value) = number(360.0);
        member("o36", text, value);

        let parsed = parse(&format!("{{{}}}", texts.join(","))).unwrap();
        assert_eq!(parsed, assigned_values(&members));
        let JsValue::Object(entries) = &parsed else {
            panic!("expected object");
        };
        assert_eq!(entries.len(), 82);
        assert_eq!(entries[3], ("o3".to_string(), JsValue::Number(30.0)));
        assert_eq!(entries[35], ("o35".to_string(), JsValue::Number(350.0)));
        assert_eq!(entries[36], ("o36".to_string(), JsValue::Number(360.0)));
        assert_eq!(entries[81], ("p39".to_string(), JsValue::Number(39.0)));
        let (key, JsValue::Object(inner)) = &entries[40] else {
            panic!("expected object");
        };
        assert_eq!(key, "inner");
        assert_eq!(inner.len(), 70);
        assert_eq!(inner[0], ("j0".to_string(), JsValue::Number(-3.0)));
        assert_eq!(inner[33], ("j33".to_string(), JsValue::Number(-1.0)));
        assert_eq!(inner[69], ("j69".to_string(), JsValue::Number(-2.0)));
        let (key, JsValue::Object(inner)) = &entries[41] else {
            panic!("expected object");
        };
        assert_eq!(key, "kept");
        assert_eq!(inner.len(), 50);
        assert_eq!(inner[3], ("i3".to_string(), JsValue::Number(2000.0)));
        assert_eq!(inner[45], ("i45".to_string(), JsValue::Number(1000.0)));
        assert_eq!(inner[49], ("i49".to_string(), JsValue::Number(3000.0)));
    }

    #[test]
    fn escaped_empty_and_non_ascii_keys_past_the_scanned_keys() {
        // After `OBJECT_SCAN_KEYS` keys: a key with an escape and its `\u`
        // spelling, the empty key, and a key outside ASCII and its `\u`
        // spelling, each one key named two times.
        let first = numbered("k", 32);
        let text = format!(
            "{{{},{}}}",
            members_text(&first),
            r#""a\nb":1,"":2,"é😀":3,"k31":4,"a\u000ab":5,"":6,"é😀":7"#
        );
        let mut members = first;
        for (key, value) in [
            ("a\nb", 1.0),
            ("", 2.0),
            ("é😀", 3.0),
            ("k31", 4.0),
            ("a\nb", 5.0),
            ("", 6.0),
            ("é😀", 7.0),
        ] {
            members.push((key.to_string(), value));
        }
        let parsed = parse(&text).unwrap();
        assert_eq!(parsed, assigned(&members));
        let JsValue::Object(entries) = &parsed else {
            panic!("expected object");
        };
        assert_eq!(entries.len(), 35);
        assert_eq!(entries[31], ("k31".to_string(), JsValue::Number(4.0)));
        assert_eq!(entries[32], ("a\nb".to_string(), JsValue::Number(5.0)));
        assert_eq!(entries[33], (String::new(), JsValue::Number(6.0)));
        assert_eq!(entries[34], ("é😀".to_string(), JsValue::Number(7.0)));
    }

    #[test]
    fn string_escapes_match_js() {
        let s = JsValue::String("q\u{8}w\u{c}e\u{1}z\u{1f}".to_string());
        assert_eq!(stringify(&s).unwrap(), "\"q\\bw\\fe\\u0001z\\u001f\"");
        let u = JsValue::String("é€😀/".to_string());
        assert_eq!(stringify(&u).unwrap(), "\"é€😀/\"");
    }

    #[test]
    fn parse_escapes_and_surrogates() {
        let v = parse(r#""A😀\/\n""#).unwrap();
        assert_eq!(v, JsValue::String("A😀/\n".to_string()));
        let pair = parse("\"\\uD83D\\uDE00\"").unwrap();
        assert_eq!(pair, JsValue::String("😀".to_string()));
        assert!(parse(r#""\uD83D""#).is_err());
        assert!(parse(r#""\uDE00""#).is_err());
    }

    #[test]
    fn strict_json_rejections() {
        assert!(parse("{\"a\":01}").is_err());
        assert!(parse("[1,]").is_err());
        assert!(parse("{}x").is_err());
        assert!(parse("+1").is_err());
    }
}
