//! A self-preview session's builder collections: the bridge lists a launch collection's
//! unpublished items and mints a read grant; this module checks what it hands over and registers
//! each item as an off-chain `builder-preview` collectible whose files are read under a private
//! prefix and whose entity document is served from memory.

use bevy::prelude::*;
use collectibles::{emotes::Emote, wearables::Wearable, CollectibleType, Collectibles};
use common::{
    base_domain::{self, Service},
    rpc::RpcStreamSender,
    self_preview::{lowercase_uuid, SelfPreview},
};
use ipfs::{ContentMap, IpfsModifier, IpfsResource};
use serde_json::{json, Value};
use system_bridge::{
    PreviewCollection, PreviewItem, PreviewItemKind, SelfPreviewEvent, SelfPreviewEventKind,
    SystemApi,
};

const MAX_ITEMS: usize = 500;
const MAX_FILES: usize = 300;
const MAX_ITEM_METADATA_BYTES: usize = 64 * 1024;
const MAX_GRANT: usize = 1024;
const MAX_HASH: usize = 128;
const MAX_FILE_NAME: usize = 512;

/// The builder collections registered this session, in the order they arrived.
#[derive(Resource, Default)]
pub struct PreviewCollections {
    pub(super) collections: Vec<Registered>,
}

pub(super) struct Registered {
    pub id: String,
    pub base_url: String,
    pub expires_at: Option<f64>,
    pub wearables: usize,
    pub emotes: usize,
    /// A read under `base_url` answered 401 and the bridge was told.
    pub denied: bool,
}

impl Registered {
    pub fn granted(&self) -> bool {
        self.base_url.contains("/v1/storage/preview/")
    }
}

/// The builder service's base URL, without a trailing slash.
pub(super) fn builder_api() -> String {
    base_domain::service(Service::BuilderApi)
        .trim_end_matches('/')
        .to_owned()
}

/// The urn a builder item is equipped and listed by.
fn item_urn(item_id: &str) -> String {
    format!("urn:decentraland:off-chain:builder-preview:{item_id}")
}

fn item_hash(item_id: &str) -> String {
    format!("builder-preview-{item_id}")
}

fn single_segment(value: &str, max: usize) -> bool {
    (1..=max).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Whether `base_url` is one of the builder's own file routes: the unsigned contents route, or
/// the granted one with a token that is a single path segment.
fn valid_base(base_url: &str, builder_api: &str) -> bool {
    if base_url == format!("{builder_api}/v1/storage/contents/") {
        return true;
    }
    base_url
        .strip_prefix(&format!("{builder_api}/v1/storage/preview/"))
        .and_then(|rest| rest.strip_suffix("/contents/"))
        .is_some_and(|grant| single_segment(grant, MAX_GRANT))
}

/// Checks a collection the bridge hands over, failing closed: the session launched with it, its
/// files sit under the resolved builder service, and every item is within bounds.
pub(super) fn validate(
    collection: &PreviewCollection,
    session: &SelfPreview,
    builder_api: &str,
) -> Result<(), String> {
    if !session.active {
        return Err("not a self-preview session".to_owned());
    }
    if !session
        .builder_collections
        .contains(&collection.collection_id)
    {
        return Err("the session did not launch with this collection".to_owned());
    }
    if !valid_base(&collection.base_url, builder_api) {
        return Err("the file prefix is not one of the builder service's file routes".to_owned());
    }
    let Some(items) = &collection.items else {
        return Ok(());
    };
    if items.len() > MAX_ITEMS {
        return Err(format!("more than {MAX_ITEMS} items"));
    }
    for item in items {
        if lowercase_uuid(&item.id).as_deref() != Some(item.id.as_str()) {
            return Err(format!("item id `{}` is not a lowercase UUID", item.id));
        }
        if item.metadata.len() > MAX_ITEM_METADATA_BYTES {
            return Err(format!(
                "item {} has more than {MAX_ITEM_METADATA_BYTES} bytes of metadata",
                item.id
            ));
        }
        if item.contents.len() > MAX_FILES {
            return Err(format!("item {} has more than {MAX_FILES} files", item.id));
        }
        for (file, hash) in &item.contents {
            if file.is_empty() || file.len() > MAX_FILE_NAME {
                return Err(format!("item {} names an empty or overlong file", item.id));
            }
            if !(1..=MAX_HASH).contains(&hash.len())
                || !hash.bytes().all(|b| b.is_ascii_alphanumeric())
            {
                return Err(format!("item {} has a malformed file hash", item.id));
            }
        }
    }
    Ok(())
}

/// The entity document of an item, as a catalyst would serve it, its metadata's `id` the urn.
fn entity_document(item: &PreviewItem, hash: &str, urn: &str) -> Result<Vec<u8>, String> {
    let mut metadata: Value = serde_json::from_str(&item.metadata)
        .map_err(|e| format!("item {}: metadata is not JSON: {e}", item.id))?;
    let Some(object) = metadata.as_object_mut() else {
        return Err(format!("item {}: metadata is not an object", item.id));
    };
    object.insert("id".to_owned(), Value::String(urn.to_owned()));
    let content: Vec<Value> = item
        .contents
        .iter()
        .map(|(file, hash)| json!({ "file": file, "hash": hash }))
        .collect();
    serde_json::to_vec(&json!({
        "id": hash,
        "pointers": [urn],
        "content": content,
        "metadata": metadata,
    }))
    .map_err(|e| e.to_string())
}

fn register_item<T: CollectibleType>(
    ipfs: &IpfsResource,
    collectibles: &mut Collectibles<T>,
    item: &PreviewItem,
    base_url: &str,
) -> Result<(), String> {
    let urn = item_urn(&item.id);
    let hash = item_hash(&item.id);
    let document = format!("inline-doc-{hash}");
    let bytes = entity_document(item, &hash, &urn)?;
    let parsed = collectibles::urn::CollectibleUrn::<T>::new_quiet(&urn)
        .map_err(|e| format!("{urn}: {e:?}"))?;
    let collection = T::with_content_aliases(ContentMap::from_content(item.contents.clone()))
        .with(format!("collectible.{}", T::extension()), document.clone())
        .with(
            format!("collectible.{}", T::data_extension()),
            document.clone(),
        );
    ipfs.add_inline_document(hash.clone(), document, bytes);
    ipfs.add_collection(
        hash.clone(),
        collection,
        Some(IpfsModifier {
            base_url: Some(base_url.to_owned()),
        }),
        None,
    );
    collectibles.insert_inline(parsed, hash);
    Ok(())
}

pub(super) fn set_preview_collection(
    mut events: EventReader<SystemApi>,
    preview: Res<SelfPreview>,
    ipfs: Res<IpfsResource>,
    mut wearables: ResMut<Collectibles<Wearable>>,
    mut emotes: ResMut<Collectibles<Emote>>,
    mut state: ResMut<PreviewCollections>,
) {
    for event in events.read() {
        let SystemApi::SetPreviewCollection(collection, sender) = event else {
            continue;
        };
        let builder_api = builder_api();
        let result = validate(collection, &preview, &builder_api).and_then(|()| {
            apply(
                collection,
                &builder_api,
                &ipfs,
                &mut wearables,
                &mut emotes,
                &mut state,
            )
        });
        if let Err(e) = &result {
            warn!(
                "self preview: collection {} refused: {e}",
                collection.collection_id
            );
        }
        sender.send(result);
    }
}

fn apply(
    collection: &PreviewCollection,
    builder_api: &str,
    ipfs: &IpfsResource,
    wearables: &mut Collectibles<Wearable>,
    emotes: &mut Collectibles<Emote>,
    state: &mut PreviewCollections,
) -> Result<(), String> {
    let at = state
        .collections
        .iter()
        .position(|c| c.id == collection.collection_id);
    // files already registered, and any smart wearable scene derived from them, follow the new
    // prefix
    if let Some(at) = at {
        let old = &state.collections[at].base_url;
        if *old != collection.base_url {
            ipfs.rebase(old, &collection.base_url);
        }
    }
    let Some(items) = &collection.items else {
        let at = at.ok_or("nothing registered to move")?;
        let entry = &mut state.collections[at];
        entry.base_url = collection.base_url.clone();
        entry.expires_at = collection.expires_at;
        entry.denied = false;
        return Ok(());
    };
    ipfs.add_private_prefix(&format!("{builder_api}/v1/storage/"));
    let (mut wearable_count, mut emote_count) = (0, 0);
    for item in items {
        let registered = match item.kind {
            PreviewItemKind::Wearable => register_item(ipfs, wearables, item, &collection.base_url)
                .map(|()| wearable_count += 1),
            PreviewItemKind::Emote => {
                register_item(ipfs, emotes, item, &collection.base_url).map(|()| emote_count += 1)
            }
        };
        if let Err(e) = registered {
            warn!("self preview: {e}");
        }
    }
    let entry = Registered {
        id: collection.collection_id.clone(),
        base_url: collection.base_url.clone(),
        expires_at: collection.expires_at,
        wearables: wearable_count,
        emotes: emote_count,
        denied: false,
    };
    match at {
        Some(at) => state.collections[at] = entry,
        None => state.collections.push(entry),
    }
    Ok(())
}

/// The collections whose file prefix is one of `denied_bases`, each marked so it is reported
/// once until it is registered or moved again.
fn newly_denied(state: &mut PreviewCollections, denied_bases: &[String]) -> Vec<String> {
    state
        .collections
        .iter_mut()
        .filter(|c| !c.denied && denied_bases.contains(&c.base_url))
        .map(|c| {
            c.denied = true;
            c.id.clone()
        })
        .collect()
}

#[derive(Resource, Default)]
pub(super) struct EventSenders(Vec<RpcStreamSender<SelfPreviewEvent>>);

impl EventSenders {
    pub fn send(&mut self, kind: SelfPreviewEventKind, collection_id: &str) {
        self.0.retain(|s| !s.is_closed());
        for sender in &self.0 {
            let _ = sender.send(SelfPreviewEvent {
                kind,
                collection_id: collection_id.to_owned(),
            });
        }
    }
}

pub(super) fn report_denied(
    mut events: EventReader<SystemApi>,
    mut senders: ResMut<EventSenders>,
    ipfs: Res<IpfsResource>,
    mut state: ResMut<PreviewCollections>,
) {
    senders
        .0
        .extend(events.read().filter_map(|event| match event {
            SystemApi::GetSelfPreviewEventStream(sender) => Some(sender.clone()),
            _ => None,
        }));
    if state.collections.is_empty() {
        return;
    }
    let denied = ipfs.take_private_denied();
    if denied.is_empty() {
        return;
    }
    for id in newly_denied(&mut state, &denied) {
        senders.send(SelfPreviewEventKind::Denied, &id);
    }
}

/// The grants to renew now: every granted collection's id.
pub(super) fn renewable(state: &PreviewCollections) -> Vec<String> {
    state
        .collections
        .iter()
        .filter(|c| c.granted())
        .map(|c| c.id.clone())
        .collect()
}

/// The debug panel's builder readings, added to `out`: each launch collection as
/// `[id, state, items]` (`registered`, `waiting` or `denied`), the seconds each grant has left, the
/// file host (scheme and host only), and why a reading is null. No grant or full URL is in them.
pub(super) fn diagnostics(
    state: &PreviewCollections,
    session: &SelfPreview,
    now_ms: f64,
    out: &mut serde_json::Map<String, Value>,
) {
    let mut collections = Vec::new();
    let mut seconds_left = serde_json::Map::new();
    let mut unavailable = serde_json::Map::new();
    for id in &session.builder_collections {
        let Some(c) = state.collections.iter().find(|c| c.id == *id) else {
            collections.push(json!([id, "waiting", 0]));
            continue;
        };
        let status = if c.denied { "denied" } else { "registered" };
        collections.push(json!([id, status, c.wearables + c.emotes]));
        match c.expires_at {
            Some(at) if c.granted() => {
                seconds_left.insert(id.clone(), json!(((at - now_ms) / 1000.0).floor()));
            }
            _ => {
                seconds_left.insert(id.clone(), Value::Null);
                unavailable.insert(
                    id.clone(),
                    json!("the builder has no read grants: files are read unsigned"),
                );
            }
        }
    }
    let file_host = state.collections.first().and_then(|c| {
        url::Url::parse(&c.base_url)
            .ok()
            .map(|url| url.origin().ascii_serialization())
    });
    if file_host.is_none() {
        unavailable.insert(
            "fileHost".to_owned(),
            json!("no builder collection is registered"),
        );
    }
    out.insert("collections".to_owned(), Value::Array(collections));
    out.insert("grantSecondsLeft".to_owned(), Value::Object(seconds_left));
    out.insert(
        "fileHost".to_owned(),
        file_host.map_or(Value::Null, Value::String),
    );
    out.insert("unavailable".to_owned(), Value::Object(unavailable));
}

/// Item counts for diagnostics, by kind.
pub(super) fn registered_items(state: &PreviewCollections) -> [usize; 2] {
    state
        .collections
        .iter()
        .fold([0, 0], |[w, e], c| [w + c.wearables, e + c.emotes])
}

#[cfg(test)]
mod tests {
    use super::*;

    const API: &str = "https://builder-api.example.test";
    const COLLECTION: &str = "0f5e3c8a-1b2c-4d5e-8f90-a1b2c3d4e5f6";
    const ITEM: &str = "11111111-2222-4333-8444-555555555555";

    fn session() -> SelfPreview {
        SelfPreview {
            active: true,
            builder_collections: vec![COLLECTION.to_owned()],
            ..Default::default()
        }
    }

    fn item() -> PreviewItem {
        PreviewItem {
            kind: PreviewItemKind::Wearable,
            id: ITEM.to_owned(),
            metadata: r#"{"id":"x","name":"Hat"}"#.to_owned(),
            contents: vec![("model.glb".to_owned(), "bafkreimodel".to_owned())],
        }
    }

    fn collection(base: &str, items: Option<Vec<PreviewItem>>) -> PreviewCollection {
        PreviewCollection {
            collection_id: COLLECTION.to_owned(),
            base_url: base.to_owned(),
            expires_at: None,
            items,
        }
    }

    fn granted() -> String {
        format!("{API}/v1/storage/preview/v1.payload.mac/contents/")
    }

    fn check(collection: &PreviewCollection) -> Result<(), String> {
        validate(collection, &session(), API)
    }

    #[test]
    fn the_builders_own_file_routes_are_accepted() {
        assert!(check(&collection(&granted(), Some(vec![item()]))).is_ok());
        assert!(check(&collection(&format!("{API}/v1/storage/contents/"), None)).is_ok());
    }

    #[test]
    fn a_prefix_elsewhere_is_refused() {
        for base in [
            "https://elsewhere.example.test/v1/storage/contents/".to_owned(),
            format!("{API}/v1/storage/contents"),
            format!("{API}/v1/collections/x/contents/"),
            format!("{API}/v1/storage/preview/a/b/contents/"),
            format!("{API}/v1/storage/preview/a?b/contents/"),
            format!("{API}/v1/storage/preview//contents/"),
            format!(
                "{API}/v1/storage/preview/{}/contents/",
                "g".repeat(MAX_GRANT + 1)
            ),
        ] {
            assert!(check(&collection(&base, None)).is_err(), "{base}");
        }
    }

    #[test]
    fn a_collection_outside_the_launch_list_or_session_is_refused() {
        let mut other = collection(&granted(), None);
        other.collection_id = ITEM.to_owned();
        assert!(check(&other).is_err());
        assert!(validate(&collection(&granted(), None), &SelfPreview::default(), API).is_err());
        let inactive = SelfPreview {
            active: false,
            ..session()
        };
        assert!(validate(&collection(&granted(), None), &inactive, API).is_err());
    }

    #[test]
    fn items_out_of_bounds_are_refused() {
        let refused = |change: &dyn Fn(&mut PreviewItem)| {
            let mut bad = item();
            change(&mut bad);
            check(&collection(&granted(), Some(vec![bad]))).is_err()
        };
        assert!(refused(&|i| i.id = "not-a-uuid".to_owned()));
        assert!(refused(
            &|i| i.id = "AAAAAAAA-2222-4333-8444-555555555555".to_owned()
        ));
        assert!(refused(
            &|i| i.contents = vec![("a".into(), "bafk/../x".into())]
        ));
        assert!(refused(
            &|i| i.contents = vec![("a".into(), "bafk?x".into())]
        ));
        assert!(refused(
            &|i| i.contents = vec![(String::new(), "bafk".into())]
        ));
        assert!(refused(&|i| {
            i.contents = (0..=MAX_FILES)
                .map(|n| (format!("f{n}"), "h".into()))
                .collect()
        }));
        assert!(refused(
            &|i| i.metadata = "x".repeat(MAX_ITEM_METADATA_BYTES + 1)
        ));
        assert!(refused(
            &|i| i.contents = vec![("é".repeat(257), "bafk".into())]
        ));
        let many = (0..=MAX_ITEMS).map(|_| item()).collect();
        assert!(check(&collection(&granted(), Some(many))).is_err());
    }

    #[test]
    fn a_full_collection_of_ordinary_items_is_accepted() {
        let ordinary = |_| PreviewItem {
            metadata: format!("{{\"name\":\"{}\"}}", "x".repeat(2 * 1024)),
            ..item()
        };
        let items = (0..MAX_ITEMS).map(ordinary).collect();
        assert_eq!(check(&collection(&granted(), Some(items))), Ok(()));
    }

    #[test]
    fn the_document_names_the_draft_urn() {
        let urn = item_urn(ITEM);
        let doc: Value =
            serde_json::from_slice(&entity_document(&item(), &item_hash(ITEM), &urn).unwrap())
                .unwrap();
        assert_eq!(doc["metadata"]["id"], urn.as_str());
        assert_eq!(doc["metadata"]["name"], "Hat");
        assert_eq!(doc["pointers"][0], urn.as_str());
        assert_eq!(doc["content"][0]["hash"], "bafkreimodel");
        assert!(entity_document(
            &PreviewItem {
                metadata: "[]".into(),
                ..item()
            },
            "h",
            &urn
        )
        .is_err());
    }

    #[test]
    fn a_denied_prefix_is_reported_once_per_registration() {
        let mut state = PreviewCollections {
            collections: vec![Registered {
                id: COLLECTION.to_owned(),
                base_url: granted(),
                expires_at: None,
                wearables: 1,
                emotes: 0,
                denied: false,
            }],
        };
        let other = vec!["https://elsewhere.example.test/x/".to_owned()];
        assert!(newly_denied(&mut state, &other).is_empty());
        assert_eq!(newly_denied(&mut state, &[granted()]), [COLLECTION]);
        assert!(newly_denied(&mut state, &[granted()]).is_empty());
        assert_eq!(renewable(&state), [COLLECTION]);
        assert_eq!(registered_items(&state), [1, 0]);
    }

    fn ipfs() -> IpfsResource {
        use bevy::asset::io::memory::{Dir, MemoryAssetReader};
        IpfsResource {
            inner: std::sync::Arc::new(ipfs::IpfsIo::new(
                false,
                Box::new(MemoryAssetReader {
                    root: Dir::default(),
                }),
                None,
                Default::default(),
                1,
                tokio::sync::mpsc::unbounded_channel().0,
            )),
        }
    }

    #[test]
    fn registration_puts_the_files_under_the_prefix_and_renewal_moves_them() {
        let ipfs = ipfs();
        let (mut wearables, mut emotes) = (Collectibles::default(), Collectibles::default());
        let mut state = PreviewCollections::default();
        let mut emote = item();
        emote.kind = PreviewItemKind::Emote;
        emote.id = "22222222-3333-4444-8555-666666666666".to_owned();
        apply(
            &collection(&granted(), Some(vec![item(), emote])),
            API,
            &ipfs,
            &mut wearables,
            &mut emotes,
            &mut state,
        )
        .unwrap();
        assert_eq!(registered_items(&state), [1, 1]);
        assert_eq!(
            ipfs.display_url(&format!("{}bafkreimodel", granted())),
            format!("{API}/v1/storage/…/bafkreimodel"),
            "the prefix is private"
        );

        let renewed = format!("{API}/v1/storage/preview/v2.payload.mac/contents/");
        let mut moved = collection(&renewed, None);
        moved.expires_at = Some(1.0);
        apply(&moved, API, &ipfs, &mut wearables, &mut emotes, &mut state).unwrap();
        assert_eq!(state.collections[0].base_url, renewed);
        assert_eq!(state.collections[0].expires_at, Some(1.0));
        assert_eq!(
            ipfs.rebase(&granted(), "x"),
            0,
            "nothing is left on the old grant"
        );
        assert_eq!(ipfs.rebase(&renewed, &granted()), 2);
    }

    #[test]
    fn a_renewal_of_nothing_registered_is_refused() {
        let ipfs = ipfs();
        let result = apply(
            &collection(&granted(), None),
            API,
            &ipfs,
            &mut Collectibles::default(),
            &mut Collectibles::default(),
            &mut PreviewCollections::default(),
        );
        assert!(result.is_err());
    }

    #[test]
    fn diagnostics_hold_no_grant() {
        let state = PreviewCollections {
            collections: vec![Registered {
                id: COLLECTION.to_owned(),
                base_url: granted(),
                expires_at: Some(61_000.0),
                wearables: 2,
                emotes: 1,
                denied: false,
            }],
        };
        let mut session = session();
        session.builder_collections.push(ITEM.to_owned());
        let mut out = serde_json::Map::new();
        diagnostics(&state, &session, 1_000.0, &mut out);
        let text = Value::Object(out.clone()).to_string();
        assert!(!text.contains("payload"), "{text}");
        assert_eq!(
            out["collections"],
            json!([[COLLECTION, "registered", 3], [ITEM, "waiting", 0]])
        );
        assert_eq!(out["grantSecondsLeft"][COLLECTION], 60.0);
        assert_eq!(out["fileHost"], API);
    }
}
