//! The scene pod's metadata, read from the downward API annotations file
//! (`multiplayer-channels.md`, "Scene pod metadata"). The supervisor has no cluster
//! API access; these values only build `add-scene` and label local logs and telemetry.

use std::collections::BTreeMap;
use std::path::Path;

pub const REALM: &str = "multiplayer.decentraland.org/realm";
pub const SCENE_KEY: &str = "multiplayer.decentraland.org/scene-key";
pub const ENTITY_HASH: &str = "multiplayer.decentraland.org/entity-hash";
pub const URN: &str = "multiplayer.decentraland.org/urn";
pub const BASE_PARCEL: &str = "multiplayer.decentraland.org/base-parcel";
pub const EXECUTION_ID: &str = "multiplayer.decentraland.org/execution-id";

/// The annotations the supervisor uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneMeta {
    pub realm: String,
    pub scene_key: String,
    pub entity_hash: String,
    pub urn: String,
    pub base_parcel: Option<String>,
    pub execution_id: String,
}

#[derive(Debug, thiserror::Error)]
pub enum AnnotationsError {
    #[error("reading {path}: {source}")]
    Read {
        path: String,
        source: std::io::Error,
    },
    #[error("line {0}: not key=\"value\"")]
    Syntax(usize),
    #[error("annotation {0} is missing or empty")]
    Missing(&'static str),
    #[error("annotation {0} is malformed")]
    Malformed(&'static str),
}

impl SceneMeta {
    pub fn load(path: &Path) -> Result<Self, AnnotationsError> {
        let text = std::fs::read_to_string(path).map_err(|source| AnnotationsError::Read {
            path: path.display().to_string(),
            source,
        })?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self, AnnotationsError> {
        let all = parse_file(text)?;
        let get = |key: &'static str| -> Result<String, AnnotationsError> {
            all.get(key)
                .filter(|v| !v.is_empty())
                .cloned()
                .ok_or(AnnotationsError::Missing(key))
        };
        let entity_hash = get(ENTITY_HASH)?;
        if entity_hash.len() > 128 || !entity_hash.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(AnnotationsError::Malformed(ENTITY_HASH));
        }
        let urn = get(URN)?;
        if !urn.starts_with(&format!("urn:decentraland:entity:{entity_hash}")) {
            return Err(AnnotationsError::Malformed(URN));
        }
        let base_parcel = all.get(BASE_PARCEL).filter(|v| !v.is_empty()).cloned();
        if let Some(parcel) = &base_parcel
            && !is_parcel(parcel)
        {
            return Err(AnnotationsError::Malformed(BASE_PARCEL));
        }
        Ok(Self {
            realm: get(REALM)?,
            scene_key: get(SCENE_KEY)?,
            entity_hash,
            urn,
            base_parcel,
            execution_id: get(EXECUTION_ID)?,
        })
    }
}

/// `x,y` as the controller writes it: each an optional `-` and 1 to 10 digits (an `i64`).
fn is_parcel(value: &str) -> bool {
    let number = |p: &str| {
        let digits = p.strip_prefix('-').unwrap_or(p);
        (1..=10).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
    };
    value
        .split_once(',')
        .is_some_and(|(x, y)| number(x) && number(y))
}

/// The kubelet writes one `key="value"` per line, the value quoted as Go's `%q`.
fn parse_file(text: &str) -> Result<BTreeMap<String, String>, AnnotationsError> {
    let mut out = BTreeMap::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let (key, raw) = line
            .split_once('=')
            .ok_or(AnnotationsError::Syntax(index + 1))?;
        let value = unquote(raw.trim()).ok_or(AnnotationsError::Syntax(index + 1))?;
        out.insert(key.trim().to_owned(), value);
    }
    Ok(out)
}

/// Undoes Go's `strconv.Quote`.
fn unquote(raw: &str) -> Option<String> {
    let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut bytes: Vec<u8> = Vec::new();
    let mut chars = inner.chars();
    let flush = |bytes: &mut Vec<u8>, out: &mut String| -> Option<()> {
        if !bytes.is_empty() {
            out.push_str(std::str::from_utf8(bytes).ok()?);
            bytes.clear();
        }
        Some(())
    };
    while let Some(c) = chars.next() {
        if c != '\\' {
            flush(&mut bytes, &mut out)?;
            out.push(c);
            continue;
        }
        let hex = |chars: &mut std::str::Chars<'_>, n: usize| -> Option<u32> {
            let digits: String = chars.by_ref().take(n).collect();
            (digits.len() == n).then_some(())?;
            u32::from_str_radix(&digits, 16).ok()
        };
        match chars.next()? {
            'x' => bytes.push(u8::try_from(hex(&mut chars, 2)?).ok()?),
            d @ '0'..='7' => {
                let rest: String = chars.by_ref().take(2).collect();
                let value = u32::from_str_radix(&format!("{d}{rest}"), 8).ok()?;
                bytes.push(u8::try_from(value).ok()?);
            }
            other => {
                flush(&mut bytes, &mut out)?;
                out.push(match other {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    'a' => '\u{7}',
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'v' => '\u{b}',
                    '\\' => '\\',
                    '"' => '"',
                    'u' => char::from_u32(hex(&mut chars, 4)?)?,
                    'U' => char::from_u32(hex(&mut chars, 8)?)?,
                    _ => return None,
                });
            }
        }
    }
    flush(&mut bytes, &mut out)?;
    Some(out)
}

#[cfg(test)]
pub(crate) fn sample_file(hash: &str) -> String {
    format!(
        "app.kubernetes.io/other=\"x\"\n\
         {REALM}=\"myworld.dcl.eth\"\n\
         {SCENE_KEY}=\"world:myworld.dcl.eth:0,0\"\n\
         {ENTITY_HASH}=\"{hash}\"\n\
         {URN}=\"urn:decentraland:entity:{hash}?=&baseUrl=https://content.example/contents/\"\n\
         {BASE_PARCEL}=\"0,0\"\n\
         multiplayer.decentraland.org/parcels=\"0,0;0,1\"\n\
         {EXECUTION_ID}=\"6f1c3e9a-0000-4000-8000-000000000001\"\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_downward_api_file() {
        let meta = SceneMeta::parse(&sample_file("bafkreiabc")).unwrap();
        assert_eq!(meta.realm, "myworld.dcl.eth");
        assert_eq!(meta.scene_key, "world:myworld.dcl.eth:0,0");
        assert_eq!(meta.entity_hash, "bafkreiabc");
        assert_eq!(meta.base_parcel.as_deref(), Some("0,0"));
        assert_eq!(meta.execution_id, "6f1c3e9a-0000-4000-8000-000000000001");
    }

    #[test]
    fn undoes_go_quoting() {
        assert_eq!(
            unquote(r#""a\"b\\c\né\xc3\xa9\303\251""#).unwrap(),
            "a\"b\\c\néé\u{e9}"
        );
        assert!(unquote("\"bad\\q\"").is_none());
        assert!(unquote("noquotes").is_none());
    }

    #[test]
    fn refuses_missing_or_malformed_values() {
        let text = sample_file("bafkreiabc").replace(&format!("{EXECUTION_ID}="), "x=");
        assert!(matches!(
            SceneMeta::parse(&text),
            Err(AnnotationsError::Missing(EXECUTION_ID))
        ));
        let text =
            sample_file("bafkreiabc").replace("\"0,0\"\nmultiplayer", "\"zero\"\nmultiplayer");
        assert!(matches!(
            SceneMeta::parse(&text),
            Err(AnnotationsError::Malformed(BASE_PARCEL))
        ));
        assert!(is_parcel("-9999999999,0"));
        assert!(is_parcel("2147483648,-150"));
        for bad in ["12345678901,0", "1,2,3", "1, 2", "+1,2", ",1", "-,1"] {
            assert!(!is_parcel(bad), "{bad}");
        }
        let text = sample_file("bafk/../x");
        assert!(matches!(
            SceneMeta::parse(&text),
            Err(AnnotationsError::Malformed(ENTITY_HASH))
        ));
    }
}
