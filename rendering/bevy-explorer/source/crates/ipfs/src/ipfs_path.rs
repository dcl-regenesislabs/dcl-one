// bevy uses `Path`s to uniquely identify assets, and uses the file extension to determine the asset type and asset loader.
// decentraland ipfs locations don't cleanly map to paths with asset-type extensions so we use the isomorphic wrapper type IpfsPath
// which can be encoded as a `Path` with a suitable extension.
// the wrapper can be converted to an http address (given a context containing a default content endpoint and content mappings), and to/from a path.
//
// in path format, the IpfsPath will consist of:
//
// - the initial marker folder (Component) `$ipfs`
// - zero or more pairs of folders (`Component::Normal`), which are key/value property pairs. The key is prefixed with `&`.
// - a single folder designating the type, prefixed with `$`
// the remainder is determined by the type:
// - `$content_file` -> resolves to a `contents/{hash}` http address
//   - a single folder with the parent entity hash
//   - the remainder of the path is interpreted as the "file" within the entity's `content` collection, including the extension
//   - a leading `.` is added to the terminal filename of the path, to aid in mapping extensions to asset loaders
// - `$entity` -> resolves to a `contents/{hash}` http address
//   - a single filename component, made up of the entity hash and type, e.g. `b64-deadbeef.scene`
// - `$url` -> a raw url
//   - a single filename component, made up of the urlencoded url, and type, e.g. `b64-deadbeef.scene`
//
// key value pairs:
// - `&baseUrl`
//   - a urlencoded endpoint where the resulting entity will be sourced. (this replaces the server address as well as `/contents/` or '/entities/`)

// helper to get a url-encoded path
macro_rules! urlpath {
    ($value: expr) => {
        Path::new(urlencoding::encode($value).as_ref())
    };
}

use std::{
    borrow::Cow,
    collections::BTreeMap,
    ffi::OsStr,
    iter::Peekable,
    ops::Deref,
    path::{Path, PathBuf},
    str::FromStr,
};

use base64::{prelude::BASE64_URL_SAFE_NO_PAD, Engine};
use multihash_codetable::MultihashDigest;

use bevy::{
    asset::RenderAssetUsages,
    gltf::GltfImageSettings,
    image::{ImageAddressMode, ImageFilterMode},
    log::error,
};
use urn::Urn;

use crate::ServerAbout;

use super::IpfsContext;

pub trait IpfsAsset: bevy::asset::Asset {
    fn ext() -> &'static str;
}

impl IpfsAsset for bevy::gltf::Gltf {
    fn ext() -> &'static str {
        "gltf"
    }
}

// Loaded via the custom `.audio` AssetLoader in the `av` crate: kira's
// symphonia pipeline already sniffs the container format, so we strip the real
// extension on the wire and pick it back up by MIME on the client.
impl IpfsAsset for bevy_kira_audio::AudioSource {
    fn ext() -> &'static str {
        "audio"
    }
}

/// The SHA-256 of `input` in base64url: the cache name of anything named by a url or path, 43
/// characters whatever its length.
pub(crate) fn digest_name(input: &str) -> String {
    let digest = multihash_codetable::Code::Sha2_256.digest(input.as_bytes());
    BASE64_URL_SAFE_NO_PAD.encode(digest.digest())
}

/// The name an asset is cached under.
#[derive(Debug, Clone)]
pub enum CacheKey {
    /// The content's own hash, taken from data a server gave us. A download whose bytes don't
    /// match it fails, and the cache only takes bytes that match it.
    Content(String),
    /// A digest of the url, made here.
    Url(String),
}

impl CacheKey {
    pub fn name(&self) -> &str {
        match self {
            CacheKey::Content(name) | CacheKey::Url(name) => name,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IpfsType {
    ContentFile {
        content_hash: String,
        file_path: String,
    },
    Entity {
        hash: String,
        ext: String,
    },
    // A content hash loaded in the context of a scene. Routes through the
    // scene's registered modifier (e.g. a portable's local content server)
    // rather than falling back to the realm content URL.
    SceneContent {
        scene_hash: String,
        content_hash: String,
        ext: String,
    },
    UrlCached {
        url: String,
        ext: String,
        hash: String,
    },
    UrlUncached {
        url: String,
        ext: String,
    },
    IndexDb {
        file_path: String,
    },
}

impl IpfsType {
    /// The file part takes the content map's key form (relative and lowercase, as
    /// `ContentMap::key` stores it), so every load of one deployed file gets one asset path
    /// whatever case the caller spelled it in: a scene's `GltfContainer` may name
    /// `models/Tree.glb` while the near LOD finds `models/tree.glb` in the content map, and two
    /// paths would download and parse the file twice. The lookup is case-insensitive either way.
    /// A url keeps its case: a content-map miss fetches it as written.
    pub fn new_content_file(content_hash: String, file_path: String) -> Self {
        let file_path = content_file_path(&file_path);
        let file_path = if is_url(&file_path) {
            file_path.into_owned()
        } else {
            file_path.to_lowercase()
        };
        Self::ContentFile {
            content_hash,
            file_path,
        }
    }

    fn base_url_extension(&self) -> &str {
        match self {
            IpfsType::ContentFile { .. }
            | IpfsType::Entity { .. }
            | IpfsType::SceneContent { .. } => "/contents/",
            IpfsType::UrlCached { .. } => "",
            IpfsType::UrlUncached { .. } => "",
            IpfsType::IndexDb { .. } => "",
        }
    }

    fn url_target(&self, context: &IpfsContext, base_url: &str) -> Result<String, anyhow::Error> {
        match self {
            IpfsType::ContentFile {
                content_hash: scene_hash,
                file_path,
                ..
            } => {
                // a url resolves as itself even when the scene's content map is not registered:
                // a far LOD (`scene_lod`) names its mesh under the scene's hash alone, so the
                // download ranks under it
                let collection = context
                    .entities
                    .get(scene_hash)
                    .map(|entity| &entity.collection);
                collection
                    .and_then(|collection| collection.hash(file_path))
                    .map(|hash| format!("{base_url}{hash}"))
                    .or_else(|| {
                        // A server or an offline capture must never fetch a scene-supplied
                        // URL on a miss. Ordinary clients use this for remote LOD meshes.
                        if context.require_content_map || common::structs::server_mode() {
                            None
                        } else {
                            is_url(file_path).then_some(file_path.to_owned())
                        }
                    })
                    .ok_or_else(|| match collection {
                        None => anyhow::anyhow!("required collection hash not found: {scene_hash}"),
                        Some(_) => anyhow::anyhow!(
                            "file not found in content map: {file_path:?} in {scene_hash}"
                        ),
                    })
            }
            IpfsType::Entity { hash, .. } => Ok(format!("{base_url}{hash}")),
            IpfsType::SceneContent { content_hash, .. } => Ok(format!("{base_url}{content_hash}")),
            IpfsType::UrlCached { url, .. } | IpfsType::UrlUncached { url, .. } => {
                Ok(format!("{}", urlencoding::decode(url)?))
            }
            IpfsType::IndexDb { .. } => panic!(),
        }
    }

    // true when `hash` is the content's own id, taken from data a server gave us. The other
    // hashes are digests of the url, made here.
    fn hash_names_content(&self, context: &IpfsContext) -> bool {
        match self {
            IpfsType::ContentFile {
                content_hash: scene_hash,
                file_path,
            } => context
                .entities
                .get(scene_hash)
                .is_some_and(|entity| entity.collection.hash(file_path).is_some()),
            IpfsType::Entity { .. } | IpfsType::SceneContent { .. } => true,
            IpfsType::UrlCached { .. }
            | IpfsType::UrlUncached { .. }
            | IpfsType::IndexDb { .. } => false,
        }
    }

    fn hash<'a>(&'a self, context: &'a IpfsContext) -> Option<Cow<'a, str>> {
        let x: Option<Cow<'a, str>> = match self {
            IpfsType::ContentFile {
                content_hash: scene_hash,
                file_path,
                ..
            } => context
                .entities
                .get(scene_hash)
                .and_then(|entity| entity.collection.hash(file_path))
                .or_else(|| {
                    // not in the content map, or no content map registered: only a url can still
                    // be fetched (see `url_target`)
                    (!context.require_content_map && is_url(file_path))
                        .then(|| Cow::Owned(digest_name(file_path)))
                }),
            IpfsType::UrlCached { hash, .. } => Some(Cow::Borrowed(hash)),
            IpfsType::Entity { hash, .. } => Some(Cow::Borrowed(hash)),
            IpfsType::SceneContent { content_hash, .. } => Some(Cow::Borrowed(content_hash)),
            IpfsType::UrlUncached { .. } | IpfsType::IndexDb { .. } => None,
        };
        x
    }

    // the container hash if this is a container request, or the path hash otherwise
    fn context_hash(&self) -> Option<&str> {
        match self {
            IpfsType::ContentFile { content_hash, .. } => Some(content_hash),
            IpfsType::UrlCached { .. }
            | IpfsType::UrlUncached { .. }
            | IpfsType::IndexDb { .. } => None,
            IpfsType::Entity { hash, .. } => Some(hash),
            IpfsType::SceneContent { scene_hash, .. } => Some(scene_hash),
        }
    }

    fn context_free_hash(&self) -> Result<Option<&str>, anyhow::Error> {
        match self {
            IpfsType::ContentFile { .. } => {
                anyhow::bail!("Can't get hash for content files without context")
            }
            IpfsType::SceneContent { .. } => {
                anyhow::bail!("Can't get hash for scene content without context")
            }
            IpfsType::UrlCached { .. }
            | IpfsType::UrlUncached { .. }
            | IpfsType::IndexDb { .. } => Ok(None),
            IpfsType::Entity { hash, .. } => Ok(Some(hash)),
        }
    }
}

impl From<&IpfsType> for PathBuf {
    fn from(ipfs_type: &IpfsType) -> Self {
        match ipfs_type {
            IpfsType::ContentFile {
                content_hash: scene_hash,
                file_path,
            } => {
                // add leading `.` to the file_path's filename when converting to path format
                let mut file_path = PathBuf::from(file_path);
                let file_name = format!(
                    ".{}",
                    file_path
                        .file_name()
                        .and_then(OsStr::to_str)
                        .unwrap_or_default()
                );
                file_path.pop();
                file_path.push(file_name);

                PathBuf::from("$content_file")
                    .join(scene_hash)
                    .join(file_path)
            }
            IpfsType::Entity { hash, ext } => {
                PathBuf::from("$entity").join(format!("{hash}.{ext}"))
            }
            IpfsType::SceneContent {
                scene_hash,
                content_hash,
                ext,
            } => PathBuf::from("$scene_content")
                .join(scene_hash)
                .join(format!("{content_hash}.{ext}")),
            IpfsType::UrlCached { url, ext, .. } => PathBuf::from("$urlc").join(format!(
                "{}.{}",
                urlencoding::encode(url).into_owned(),
                ext
            )),
            IpfsType::UrlUncached { url, ext } => PathBuf::from("$urlu").join(format!(
                "{}.{}",
                urlencoding::encode(url).into_owned(),
                ext
            )),
            IpfsType::IndexDb { file_path } => PathBuf::from("$indexdb").join(file_path),
        }
    }
}

impl<'a, I> TryFrom<Peekable<I>> for IpfsType
where
    I: Iterator<Item = &'a str> + std::fmt::Debug,
{
    type Error = anyhow::Error;

    fn try_from(mut components: Peekable<I>) -> Result<Self, Self::Error> {
        let ty = &components
            .next()
            .ok_or(anyhow::anyhow!("missing ipfs type"))?;

        match *ty {
            "$content_file" => {
                let content_hash = components
                    .next()
                    .ok_or(anyhow::anyhow!("content file specifier missing scene hash"))?
                    .to_owned();

                let mut file_path = String::default();
                let mut file_component = components
                    .next()
                    .ok_or(anyhow::anyhow!("content file specifier missing file path"))?;
                // pass through folders
                while components.peek().is_some() {
                    file_path.push_str(file_component);
                    file_path.push('/');
                    file_component = components.next().unwrap();
                }
                // remove the leading '.' from the last component (the file name)
                let stripped_file_name = if let Some(stripped) = file_component.strip_prefix('.') {
                    stripped
                } else {
                    file_component
                };
                file_path.push_str(stripped_file_name);
                Ok(IpfsType::ContentFile {
                    content_hash,
                    file_path: content_file_path(&file_path).into_owned(),
                })
            }
            "$entity" => {
                let hash_ext: &str = components
                    .next()
                    .ok_or(anyhow::anyhow!("entity specifier missing"))?;
                let (hash, ext) = hash_ext
                    .split_once('.')
                    .ok_or(anyhow::anyhow!("entity specified malformed (no '.')"))?;
                Ok(IpfsType::Entity {
                    hash: hash.to_owned(),
                    ext: ext.to_owned(),
                })
            }
            "$scene_content" => {
                let scene_hash = components
                    .next()
                    .ok_or(anyhow::anyhow!(
                        "scene content specifier missing scene hash"
                    ))?
                    .to_owned();
                let hash_ext: &str = components.next().ok_or(anyhow::anyhow!(
                    "scene content specifier missing content hash"
                ))?;
                let (content_hash, ext) = hash_ext.split_once('.').ok_or(anyhow::anyhow!(
                    "scene content specified malformed (no '.')"
                ))?;
                Ok(IpfsType::SceneContent {
                    scene_hash,
                    content_hash: content_hash.to_owned(),
                    ext: ext.to_owned(),
                })
            }
            "$urlc" => {
                let url_ext: &str = components
                    .next()
                    .ok_or(anyhow::anyhow!("url specifier missing"))?;
                let (url, ext) = url_ext
                    .rsplit_once('.')
                    .ok_or(anyhow::anyhow!("url specified malformed (no '.')"))?;

                let hash = digest_name(url);

                Ok(IpfsType::UrlCached {
                    url: url.to_owned(),
                    ext: ext.to_owned(),
                    hash,
                })
            }
            "$urlu" => {
                let url_ext: &str = components
                    .next()
                    .ok_or(anyhow::anyhow!("url specifier missing"))?;
                let (url, ext) = url_ext
                    .rsplit_once('.')
                    .ok_or(anyhow::anyhow!("url specified malformed (no '.')"))?;

                Ok(IpfsType::UrlUncached {
                    url: url.to_owned(),
                    ext: ext.to_owned(),
                })
            }
            "$indexdb" => Ok(IpfsType::IndexDb {
                file_path: components
                    .map(ToOwned::to_owned)
                    .collect::<Vec<_>>()
                    .join("/"),
            }),
            _ => anyhow::bail!("invalid ipfs type {ty:?}"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum IpfsKey {
    BaseUrl,
    /// Names nothing to fetch: one file has an asset path for each set of loader settings it is
    /// loaded with. An image's is [`image_variant`].
    Variant,
    /// What part of a file the load takes, when not all of it: [`COLLIDERS_PART`]. The file
    /// resolves, downloads and caches as without it; only the asset path differs, so the part
    /// loads with its own settings beside the whole file's asset.
    Part,
    /// How many of a file's first bytes the load takes, in decimal, when it needs no more: an NFT
    /// telling its media from the bytes it starts with. A cached whole file answers it; otherwise
    /// only those bytes are fetched, asked for as a range, and never cached or shared with a
    /// download of the whole file.
    Prefix,
}

/// The [`IpfsKey::Variant`] of an image loaded with `settings`: its wrap along u and v, its
/// magnification, minification and mip filters, `s` for sRGB or `l` for linear data, then `m`
/// for the main world and `r` for the render world (`0` for neither), as in `rc-lln-s-r`.
/// Loads that agree on these share one asset and loads that differ in one do not. The
/// sampler's other fields are not named and must be at their defaults.
pub fn image_variant(settings: &GltfImageSettings) -> String {
    let GltfImageSettings {
        is_srgb,
        sampler,
        asset_usage: usage,
    } = settings;
    common::dcl_assert!(
        matches!(sampler.address_mode_w, ImageAddressMode::ClampToEdge)
            && sampler.lod_min_clamp == 0.0
            && sampler.lod_max_clamp == 32.0
            && sampler.compare.is_none()
            && sampler.anisotropy_clamp == 1
            && sampler.border_color.is_none(),
        "an image variant does not name this sampler setting: {sampler:?}"
    );
    let wrap = |mode: ImageAddressMode| match mode {
        ImageAddressMode::ClampToEdge => 'c',
        ImageAddressMode::Repeat => 'r',
        ImageAddressMode::MirrorRepeat => 'm',
        ImageAddressMode::ClampToBorder => 'b',
    };
    let filter = |mode: ImageFilterMode| match mode {
        ImageFilterMode::Nearest => 'n',
        ImageFilterMode::Linear => 'l',
    };
    [
        wrap(sampler.address_mode_u),
        wrap(sampler.address_mode_v),
        '-',
        filter(sampler.mag_filter),
        filter(sampler.min_filter),
        filter(sampler.mipmap_filter),
        '-',
        if *is_srgb { 's' } else { 'l' },
        '-',
    ]
    .into_iter()
    .chain(
        [
            (RenderAssetUsages::MAIN_WORLD, 'm'),
            (RenderAssetUsages::RENDER_WORLD, 'r'),
        ]
        .into_iter()
        .filter_map(|(world, letter)| usage.contains(world).then_some(letter)),
    )
    .chain(usage.is_empty().then_some('0'))
    .collect()
}

/// For [`bevy::gltf::GltfPlugin::with_image_path`]: an image a glTF references by uri loads on
/// the path `IpfsAssetServer::load_content_file_variant` gives its file under the
/// [`image_variant`] of the glTF's settings, so a scene material with the same settings shares
/// the asset. A colliders part's placeholder is never sampled and keeps its path.
pub fn gltf_image_path(path: PathBuf, settings: &GltfImageSettings) -> PathBuf {
    let Ok(Some(ipfs_path)) = IpfsPath::new_from_path(&path) else {
        return path;
    };
    if ipfs_path.content_path().is_none() || ipfs_path.is_collider_texture() {
        return path;
    }
    let variant = image_variant(settings);
    PathBuf::from(&ipfs_path.with_keyvalue(IpfsKey::Variant, variant))
}

/// The [`IpfsKey::Part`] of a glTF loaded for its colliders only (`scene_lod`).
pub const COLLIDERS_PART: &str = "colliders";

/// The file name every image a colliders-part glTF references by uri resolves to
/// ([`ContentPathExt::resolve_content_uri`]), answered with [`COLLIDER_TEXTURE_PNG`] and never
/// fetched.
const COLLIDER_TEXTURE: &str = "collider-texture.png";

/// A 1x1 white PNG.
pub const COLLIDER_TEXTURE_PNG: [u8; 68] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0b, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0x0f, 0x04, 0x00,
    0x09, 0xfb, 0x03, 0xfd, 0xfb, 0x5e, 0x6b, 0x2b, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44,
    0xae, 0x42, 0x60, 0x82,
];

/// Image extensions a glTF may reference by uri.
const IMAGE_EXTENSIONS: [&str; 9] = [
    "png", "jpg", "jpeg", "webp", "ktx2", "basis", "dds", "gif", "bmp",
];

impl AsRef<Path> for IpfsKey {
    fn as_ref(&self) -> &Path {
        match self {
            IpfsKey::BaseUrl => Path::new("&baseUrl"),
            IpfsKey::Variant => Path::new("&variant"),
            IpfsKey::Part => Path::new("&part"),
            IpfsKey::Prefix => Path::new("&prefix"),
        }
    }
}

impl TryFrom<&str> for IpfsKey {
    type Error = anyhow::Error;

    fn try_from(key: &str) -> Result<Self, Self::Error> {
        match key {
            "&baseUrl" => Ok(Self::BaseUrl),
            "&variant" => Ok(Self::Variant),
            "&part" => Ok(Self::Part),
            "&prefix" => Ok(Self::Prefix),
            other => anyhow::bail!("unrecognised ipfs key `{other}`"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IpfsPath {
    key_values: BTreeMap<IpfsKey, String>,
    ipfs_type: IpfsType,
}

impl IpfsPath {
    pub fn new(ipfs_type: IpfsType) -> Self {
        Self {
            ipfs_type,
            key_values: Default::default(),
        }
    }

    pub fn new_indexdb(path: PathBuf) -> Self {
        Self {
            ipfs_type: IpfsType::IndexDb {
                file_path: path.to_string_lossy().into_owned(),
            },
            key_values: Default::default(),
        }
    }

    pub fn new_from_urn<T: IpfsAsset>(urn: &str) -> Result<Self, anyhow::Error> {
        let urn = Urn::from_str(urn)?;
        anyhow::ensure!(
            urn.nid() == "decentraland",
            "unrecognised nid {}",
            urn.nid()
        );

        let (lhs, rhs) = urn
            .nss()
            .split_once(':')
            .ok_or_else(|| anyhow::anyhow!("invalid nss `{}`", urn.nss()))?;

        let hash = match lhs {
            "entity" => rhs.to_owned(),
            _ => anyhow::bail!("unrecognised nss lhs: `{lhs}`"),
        };

        let key_values = BTreeMap::from_iter(
            urn.q_component()
                .unwrap_or("")
                .split('&')
                .flat_map(|piece| piece.split_once('='))
                .flat_map(|(key, value)| match key {
                    "baseUrl" => Some((IpfsKey::BaseUrl, value.to_owned())),
                    _ => None,
                }),
        );

        Ok(Self {
            ipfs_type: IpfsType::Entity {
                hash,
                ext: T::ext().to_owned(),
            },
            key_values,
        })
    }

    pub fn new_from_path(path: &Path) -> Result<Option<Self>, anyhow::Error> {
        let Some(path_str) = path.as_os_str().to_str() else {
            return Ok(None);
        };

        let normalized_path = path_str.replace('\\', "/");
        let mut components = normalized_path.split('/').peekable();

        if components.peek() != Some(&"$ipfs") {
            // not an ipfs path
            return Ok(None);
        }
        components.next();

        let mut key_values = BTreeMap::default();
        while components
            .peek()
            .map(|c| c.starts_with('&'))
            .unwrap_or_default()
        {
            let key: IpfsKey = components.next().unwrap().try_into()?;
            let value = components
                .next()
                .and_then(|value| urlencoding::decode(value).ok())
                .map(|value| value.into_owned())
                .ok_or(anyhow::anyhow!("missing value for {key:?}"))?;
            key_values.insert(key, value.to_owned());
        }

        let ipfs_type = components.try_into()?;
        Ok(Some(Self {
            key_values,
            ipfs_type,
        }))
    }

    pub fn new_from_url(url: &str, ext: &str) -> Self {
        let hash = digest_name(url);
        Self {
            key_values: Default::default(),
            ipfs_type: {
                IpfsType::UrlCached {
                    url: url.to_owned(),
                    ext: ext.to_owned(),
                    hash,
                }
            },
        }
    }

    pub fn new_from_url_uncached(url: &str, ext: &str) -> Self {
        Self {
            key_values: Default::default(),
            ipfs_type: {
                IpfsType::UrlUncached {
                    url: url.to_owned(),
                    ext: ext.to_owned(),
                }
            },
        }
    }

    pub fn with_keyvalue(mut self, key: IpfsKey, value: String) -> Self {
        self.key_values.insert(key, value);
        self
    }

    pub fn to_indexdb(&self) -> Option<String> {
        match &self.ipfs_type {
            IpfsType::IndexDb { file_path } => Some(file_path.clone()),
            _ => None,
        }
    }

    pub fn to_url(&self, context: &IpfsContext) -> Result<String, anyhow::Error> {
        let base_url = self
            // check the embedded base url first
            .key_values
            .get(&IpfsKey::BaseUrl)
            .cloned()
            .or_else(|| {
                // if nothing, check the context modifiers for the hash
                self.ipfs_type.context_hash().and_then(|hash| {
                    context
                        .modifiers
                        .get(hash)
                        .and_then(|modifier| modifier.base_url.to_owned())
                })
            })
            .or_else(|| {
                // fall back to the context base url
                context
                    .about
                    .as_ref()
                    .and_then(ServerAbout::content_url)
                    .map(|base_url| format!("{}{}", base_url, self.ipfs_type.base_url_extension()))
            })
            .ok_or_else(|| anyhow::anyhow!("base url not specified in asset path or context"))?;

        // self.ipfs_type.url_target(context, &base_url)

        let url_str = self.ipfs_type.url_target(context, &base_url)?;
        let url = url::Url::parse(&url_str).map_err(|e| {
            error!("failed to parse as url: {self:?}");
            anyhow::anyhow!(e)
        })?;
        Ok(url.to_string())
    }

    pub fn hash<'a>(&'a self, context: &'a IpfsContext) -> Option<String> {
        self.ipfs_type.hash(context).map(|h| h.into_owned())
    }

    pub fn cache_key(&self, context: &IpfsContext) -> Option<CacheKey> {
        let hash = self.hash(context)?;
        if !self.should_cache(&hash) {
            return None;
        }
        Some(if self.ipfs_type.hash_names_content(context) {
            CacheKey::Content(hash)
        } else {
            CacheKey::Url(hash)
        })
    }

    pub fn context_free_hash(&self) -> Result<Option<String>, anyhow::Error> {
        Ok(self.ipfs_type.context_free_hash()?.map(ToOwned::to_owned))
    }

    /// Preview `b64-` ids and full urls (an entity registered inline maps its files to urls, which
    /// may be `data:` or `blob:`) name no content, so nothing is cached under them.
    pub fn should_cache(&self, hash: &str) -> bool {
        !hash.starts_with("b64-") && !is_url(hash)
    }

    pub fn base_url(&self) -> Option<&str> {
        self.key_values.get(&IpfsKey::BaseUrl).map(String::as_str)
    }

    pub fn filename(&self) -> Option<Cow<'_, str>> {
        if let IpfsType::ContentFile { file_path, .. } = &self.ipfs_type {
            Path::new(file_path).file_name().map(OsStr::to_string_lossy)
        } else {
            None
        }
    }

    /// The scene the file belongs to, when the path names one: a scene's content file or
    /// scene content, or the scene's own entity definition.
    pub fn scene_hash(&self) -> Option<&str> {
        match &self.ipfs_type {
            IpfsType::ContentFile { content_hash, .. } => Some(content_hash),
            IpfsType::Entity { hash, .. } => Some(hash),
            IpfsType::SceneContent { scene_hash, .. } => Some(scene_hash),
            IpfsType::UrlCached { .. }
            | IpfsType::UrlUncached { .. }
            | IpfsType::IndexDb { .. } => None,
        }
    }

    pub fn content_path(&self) -> Option<&str> {
        if let IpfsType::ContentFile { file_path, .. } = &self.ipfs_type {
            Some(file_path)
        } else {
            None
        }
    }

    pub fn get(&self, key: &IpfsKey) -> Option<&str> {
        self.key_values.get(key).map(Deref::deref)
    }

    /// The number of first bytes an [`IpfsKey::Prefix`] load takes.
    pub fn prefix_len(&self) -> Option<usize> {
        self.get(&IpfsKey::Prefix)?
            .parse()
            .ok()
            .filter(|len| *len > 0)
    }

    /// An image a colliders-part glTF references: answered with [`COLLIDER_TEXTURE_PNG`], never
    /// fetched.
    pub fn is_collider_texture(&self) -> bool {
        self.get(&IpfsKey::Part) == Some(COLLIDERS_PART)
            && self.content_path() == Some(COLLIDER_TEXTURE)
    }
}

impl From<&IpfsPath> for PathBuf {
    fn from(ipfs_path: &IpfsPath) -> Self {
        let mut pb = PathBuf::from("$ipfs");
        for (key, value) in ipfs_path.key_values.iter() {
            pb.push(key);
            pb.push(urlpath!(value));
        }

        pb.join(PathBuf::from(&ipfs_path.ipfs_type))
    }
}

// must be a better way to do this
pub(crate) fn normalize_path(path: &str) -> String {
    path.replace('\\', "/")
}

/// A content file is always addressed relative to its entity's root: `From<&IpfsType> for PathBuf`
/// assembles the `$ipfs/$content_file/<hash>` prefix with `join`s, which an absolute path (or a
/// windows drive prefix) would discard.
///
/// Both `ContentFile` constructors funnel through here, so the invariant holds by construction.
pub fn content_file_path(file_path: &str) -> Cow<'_, str> {
    if is_http_url(file_path) {
        return Cow::Borrowed(file_path);
    }

    // bytes to drop from the front: a windows drive prefix (`c:/..`), then any root separator,
    // repeated until neither is left - stripping once would let `/c:/x` or `c:/c:/x` keep a drive.
    // a single-letter prefix can't be a scheme we accept, so it is always a drive
    let cut = |s: &str| {
        let mut cut = 0;
        loop {
            let rest = &s[cut..];
            let after_drive = match rest.as_bytes() {
                [drive, b':', ..] if drive.is_ascii_alphabetic() => 2,
                _ => 0,
            };
            let after_root = rest.len() - rest[after_drive..].trim_start_matches('/').len();
            if after_root == 0 {
                return cut;
            }
            cut += after_root;
        }
    };

    if file_path.contains('\\') {
        let mut normalized = normalize_path(file_path);
        normalized.drain(..cut(&normalized));
        Cow::Owned(normalized)
    } else {
        Cow::Borrowed(&file_path[cut(file_path)..])
    }
}

/// True when `file_path` is an http(s) url. A content-map miss hands the file path to the fetcher
/// verbatim, so a url must survive byte-for-byte rather than be rewritten as a path.
///
/// Deliberately not `Url::parse`, and deliberately only http(s): those are the only schemes the
/// fetcher can use, and the wider syntax admits shapes that are better treated as paths.
pub(crate) fn is_http_url(file_path: &str) -> bool {
    let Some((scheme, _)) = file_path.split_once("://") else {
        return false;
    };
    scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
}

/// True when a content-map miss can fall through to fetching `file_path` as a url. `url_target`
/// and `hash` must agree, so a path with no url to fetch gets no hash either.
fn is_url(file_path: &str) -> bool {
    url::Url::try_from(file_path).is_ok()
}

/// Number of leading segments that address the entity rather than a file within it, i.e.
/// everything up to and including the `<hash>` of `$ipfs/../$content_file/<hash>/..`.
fn content_prefix_len(segments: &[&str]) -> Option<usize> {
    segments
        .iter()
        .position(|segment| *segment == "$content_file")
        .map(|idx| idx + 2)
        .filter(|len| *len <= segments.len())
}

/// Path helpers for resolving references made from *inside* an entity's content, where the path
/// carries the `$ipfs/../$content_file/<hash>` prefix.
pub trait ContentPathExt {
    /// Resolve a relative `uri` against this directory, keeping the result inside the entity's own
    /// content collection.
    fn resolve_content_uri(&self, uri: &str) -> PathBuf;
}

impl ContentPathExt for Path {
    fn resolve_content_uri(&self, uri: &str) -> PathBuf {
        let Some(parent) = self.to_str() else {
            return self.join(uri);
        };
        // split the way [`IpfsPath::new_from_path`] does rather than walking [`Path::components`],
        // which drops the empty segment of a `//`. A content-map miss falls through to fetching the
        // file path as a url, so the entity-relative part may itself be one - and rewriting
        // `https://host/x` to `https:/host/x` is exactly what we are here to avoid.
        let parent = if parent.contains('\\') {
            Cow::Owned(normalize_path(parent))
        } else {
            Cow::Borrowed(parent)
        };
        let segments = parent.split('/').collect::<Vec<_>>();

        let Some(prefix_len) = content_prefix_len(&segments) else {
            // not a content-file path - leave the default behaviour alone
            return self.join(uri);
        };

        // a glTF loaded for its colliders samples no texture: every image it references by uri
        // resolves to one placeholder the reader answers without a request. Images embedded in
        // the file are the glTF loader's: empty material usages register them as placeholders
        let prefix = &segments[..prefix_len];
        if prefix
            .windows(2)
            .any(|pair| pair == ["&part", COLLIDERS_PART])
            && is_image(uri)
        {
            let mut placeholder = prefix.to_vec();
            placeholder.push(COLLIDER_TEXTURE);
            return PathBuf::from(placeholder.join("/"));
        }

        // force the uri relative first - an absolute one would otherwise discard the prefix
        let uri = content_file_path(uri);

        let mut resolved: Vec<&str> = Vec::new();
        for segment in segments.iter().copied().chain(uri.split('/')) {
            match segment {
                // `.` is noise, but an empty segment carries the `//` of a url, so it is kept
                "." => (),
                ".." if resolved.len() > prefix_len
                    && resolved.last() != Some(&"..")
                    // `prefix_len >= 2`, so the guard above puts this index in range. an empty
                    // segment two back means the last one is a url authority (`https:`, ``,
                    // `host`) rather than a directory, and `..` may not eat that either - a url
                    // resolves its own overshooting `..` against the host
                    && !resolved[resolved.len() - 2].is_empty() =>
                {
                    resolved.pop();
                }
                segment => resolved.push(segment),
            }
        }
        PathBuf::from(resolved.join("/"))
    }
}

/// True when `uri`'s extension names an image ([`IMAGE_EXTENSIONS`]), ignoring case and any
/// query or fragment.
fn is_image(uri: &str) -> bool {
    let path = uri.split(['?', '#']).next().unwrap_or_default();
    Path::new(path)
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| {
            IMAGE_EXTENSIONS
                .iter()
                .any(|image| image.eq_ignore_ascii_case(ext))
        })
}

/// Fn-pointer form of [`ContentPathExt::resolve_content_uri`], for
/// [`bevy::gltf::GltfPlugin::with_uri_resolver`].
pub fn resolve_content_uri(parent_path: &Path, uri: &str) -> PathBuf {
    parent_path.resolve_content_uri(uri)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use bevy::{
        asset::RenderAssetUsages,
        gltf::GltfImageSettings,
        image::{ImageAddressMode, ImageFilterMode, ImageSamplerDescriptor},
    };

    use super::{
        content_file_path, gltf_image_path, image_variant, is_http_url, resolve_content_uri,
        CacheKey, ContentPathExt, IpfsKey, IpfsPath, IpfsType, COLLIDERS_PART,
    };
    use crate::{ContentMap, IpfsContext, IpfsEntity};

    #[test]
    fn content_paths_are_forced_relative() {
        assert_eq!(
            content_file_path("models/tree.glb").as_ref(),
            "models/tree.glb"
        );
        assert_eq!(
            content_file_path("/windows/x.png").as_ref(),
            "windows/x.png"
        );
        assert_eq!(
            content_file_path("//host/share/x.png").as_ref(),
            "host/share/x.png"
        );
        assert_eq!(
            content_file_path(r"\windows\x.png").as_ref(),
            "windows/x.png"
        );
        assert_eq!(
            content_file_path("c:/windows/x.png").as_ref(),
            "windows/x.png"
        );
        assert_eq!(
            content_file_path(r"C:\windows\x.png").as_ref(),
            "windows/x.png"
        );
    }

    #[test]
    fn content_paths_leave_urls_alone() {
        // a content-map miss falls through to fetching the file_path as a url, so it must survive
        for url in [
            "https://example.com/a/b.png",
            "http://example.com/v.mp4",
            "https://example.com/a/b.png?x=1&y=2",
            // the `..` belongs to the url, not to us - collapsing it would eat the host
            "https://example.com/a/../b.png",
            // a `\\` in a query or fragment is not a separator - the url parser keeps it
            r"https://example.com/a?x=a\b",
            r"https://example.com/a#frag\ment",
        ] {
            assert_eq!(content_file_path(url).as_ref(), url);
        }
    }

    #[test]
    fn path_shapes_are_never_mistaken_for_urls() {
        // every shape that lets `join` discard its base must fail the url guard and so still be
        // forced relative. only an http(s) scheme is exempt, which none of these have.
        for src in [
            r"c:\passwords.txt://",
            "/windows/x.png://",
            r"\windows\x.png://",
            r"\\host\share://x",
            r"\\?\c:\windows\x.png://",
            "c:/windows/x.png",
            // `c:` is a windows drive plus a root separator, not a scheme
            "c://windows/x.png",
            // a drive behind a root, or behind another drive, is still a drive
            "/c:/windows/x.png",
            "//c:/windows/x.png",
            r"\c:\windows\x.png",
            "c:/c:/windows/x.png",
            "c:/d:/e:/windows/x.png",
            // only http(s) reaches the fetcher, so every other scheme is handled as a path.
            // the transforms happen to leave these untouched - that is asserted, not assumed.
            "file:///windows/x.png",
            "git+ssh://example.com/x.png",
            "chrome-extension://abc/x.png",
            "soap.beep://example.com/x",
        ] {
            assert!(!is_http_url(src), "{src} must not pass as a url");
            let out = content_file_path(src);
            assert!(
                !out.starts_with('/') && !out.starts_with('\\'),
                "{src} -> {out} is still root-relative"
            );
            assert!(
                !matches!(out.as_bytes(), [d, b':', ..] if d.is_ascii_alphabetic()),
                "{src} -> {out} still carries a drive prefix"
            );
        }
    }

    #[test]
    fn an_absolute_src_cannot_shed_the_ipfs_prefix() {
        let ipfs_path = IpfsPath::new(IpfsType::new_content_file(
            "bafyhash".to_owned(),
            "/windows/textures/bark.png".to_owned(),
        ));
        let as_path = PathBuf::from(&ipfs_path);
        assert_eq!(
            as_path,
            Path::new("$ipfs/$content_file/bafyhash/windows/textures/.bark.png")
        );
        assert!(IpfsPath::new_from_path(&as_path).unwrap().is_some());
    }

    #[test]
    fn an_image_variant_names_its_settings() {
        let variant = |sampler: &ImageSamplerDescriptor, is_srgb, asset_usage| {
            image_variant(&GltfImageSettings {
                is_srgb,
                sampler: sampler.clone(),
                asset_usage,
            })
        };
        let render = RenderAssetUsages::RENDER_WORLD;
        let clamped = ImageSamplerDescriptor::linear();
        assert_eq!(variant(&clamped, true, render), "cc-lll-s-r");
        assert_eq!(variant(&clamped, false, render), "cc-lll-l-r");
        assert_eq!(
            variant(&clamped, true, RenderAssetUsages::all()),
            "cc-lll-s-mr"
        );
        assert_eq!(
            variant(&clamped, true, RenderAssetUsages::MAIN_WORLD),
            "cc-lll-s-m"
        );
        assert_eq!(
            variant(&clamped, true, RenderAssetUsages::empty()),
            "cc-lll-s-0"
        );
        let panorama = ImageSamplerDescriptor {
            address_mode_u: ImageAddressMode::Repeat,
            ..ImageSamplerDescriptor::linear()
        };
        assert_eq!(variant(&panorama, true, render), "rc-lll-s-r");
        let blocky = ImageSamplerDescriptor {
            address_mode_u: ImageAddressMode::MirrorRepeat,
            address_mode_v: ImageAddressMode::MirrorRepeat,
            mag_filter: ImageFilterMode::Nearest,
            min_filter: ImageFilterMode::Linear,
            mipmap_filter: ImageFilterMode::Nearest,
            ..Default::default()
        };
        assert_eq!(variant(&blocky, true, render), "mm-nln-s-r");
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "does not name this sampler setting")]
    fn an_image_variant_refuses_a_setting_it_does_not_name() {
        image_variant(&gltf_settings(ImageSamplerDescriptor {
            address_mode_w: ImageAddressMode::Repeat,
            ..ImageSamplerDescriptor::linear()
        }));
    }

    fn gltf_settings(sampler: ImageSamplerDescriptor) -> GltfImageSettings {
        GltfImageSettings {
            is_srgb: true,
            sampler,
            asset_usage: RenderAssetUsages::RENDER_WORLD,
        }
    }

    /// The glTF resolver builds an image's path by string and `IpfsPath` writes a content file
    /// its own way; under a variant both name one asset path.
    #[test]
    fn a_gltf_image_loads_on_the_variant_path_of_its_file() {
        let parent = Path::new("$ipfs/$content_file/bafyhash/models");
        let resolved = resolve_content_uri(parent, "../images/lava.jpg");
        let clamped = gltf_image_path(
            resolved.clone(),
            &gltf_settings(ImageSamplerDescriptor::linear()),
        );
        let by_file = IpfsPath::new(IpfsType::new_content_file(
            "bafyhash".to_owned(),
            "images/lava.jpg".to_owned(),
        ))
        .with_keyvalue(IpfsKey::Variant, "cc-lll-s-r".to_owned());
        assert_eq!(clamped, PathBuf::from(&by_file));

        let repeated = gltf_image_path(
            resolved.clone(),
            &gltf_settings(ImageSamplerDescriptor {
                address_mode_u: ImageAddressMode::Repeat,
                address_mode_v: ImageAddressMode::Repeat,
                ..ImageSamplerDescriptor::linear()
            }),
        );
        assert_ne!(clamped, repeated);
        assert_ne!(clamped, resolved);
        for path in [&clamped, &repeated] {
            let parsed = IpfsPath::new_from_path(path).unwrap().unwrap();
            assert_eq!(parsed.content_path(), Some("images/lava.jpg"));
        }
    }

    #[test]
    fn a_gltf_image_sourced_from_a_url_keeps_its_url() {
        let parent = Path::new("$ipfs/$content_file/bafyhash/https://example.com/models");
        for (uri, url) in [
            ("tex.png", "https://example.com/models/tex.png"),
            ("../shared/tex.png", "https://example.com/shared/tex.png"),
            ("../../tex.png", "https://example.com/../tex.png"),
        ] {
            let path = gltf_image_path(
                resolve_content_uri(parent, uri),
                &gltf_settings(ImageSamplerDescriptor::linear()),
            );
            let parsed = IpfsPath::new_from_path(&path).unwrap().unwrap();
            assert_eq!(parsed.content_path(), Some(url));
            assert_eq!(parsed.get(&IpfsKey::Variant), Some("cc-lll-s-r"));
        }
    }

    #[test]
    fn a_path_with_no_image_file_to_vary_is_left_alone() {
        let settings = gltf_settings(ImageSamplerDescriptor::linear());
        let placeholder = resolve_content_uri(
            Path::new("$ipfs/&part/colliders/$content_file/bafyhash/models"),
            "tex.png",
        );
        assert!(IpfsPath::new_from_path(&placeholder)
            .unwrap()
            .unwrap()
            .is_collider_texture());
        assert_eq!(gltf_image_path(placeholder.clone(), &settings), placeholder);

        let bundled = PathBuf::from("models/tex.png");
        assert_eq!(gltf_image_path(bundled.clone(), &settings), bundled);
    }

    #[test]
    fn a_variant_is_another_asset_path_of_the_same_file() {
        let plain = IpfsPath::new(IpfsType::new_content_file(
            "bafyhash".to_owned(),
            "images/lava.jpg".to_owned(),
        ));
        let variant = plain
            .clone()
            .with_keyvalue(IpfsKey::Variant, "rr-lll-s".to_owned());
        let (plain_path, variant_path) = (PathBuf::from(&plain), PathBuf::from(&variant));
        assert_ne!(plain_path, variant_path);

        let parsed = IpfsPath::new_from_path(&variant_path).unwrap().unwrap();
        assert_eq!(parsed.get(&IpfsKey::Variant), Some("rr-lll-s"));
        assert_eq!(parsed.content_path(), Some("images/lava.jpg"));
        assert_eq!(parsed.content_path(), plain.content_path());
    }

    #[test]
    fn gltf_uris_resolve_within_the_entity() {
        let parent = Path::new("$ipfs/$content_file/bafyhash/assets/asset-packs/admin_tools");

        assert_eq!(
            resolve_content_uri(parent, "Image_2.png"),
            Path::new("$ipfs/$content_file/bafyhash/assets/asset-packs/admin_tools/Image_2.png")
        );
        // the case that never resolved: a texture shared from outside the model's own folder
        assert_eq!(
            resolve_content_uri(parent, "../../optimized-textures/Image_2.png"),
            Path::new("$ipfs/$content_file/bafyhash/assets/optimized-textures/Image_2.png")
        );
    }

    /// A colliders-part glTF keeps its part in every uri it resolves, so its buffers download as
    /// the whole file's do, while each image it references becomes the one placeholder the
    /// reader answers.
    #[test]
    fn a_colliders_part_resolves_its_images_to_the_placeholder() {
        let model = IpfsPath::new(IpfsType::new_content_file(
            "bafyhash".to_owned(),
            "models/Tree.gltf".to_owned(),
        ))
        .with_keyvalue(IpfsKey::Part, COLLIDERS_PART.to_owned());
        let path = PathBuf::from(&model);
        assert_eq!(
            path,
            Path::new("$ipfs/&part/colliders/$content_file/bafyhash/models/.tree.gltf")
        );
        assert_eq!(IpfsPath::new_from_path(&path).unwrap(), Some(model));

        let parent = path.parent().unwrap();
        assert_eq!(
            resolve_content_uri(parent, "tree.bin"),
            Path::new("$ipfs/&part/colliders/$content_file/bafyhash/models/tree.bin")
        );
        for image in ["bark.png", "../textures/Leaf.JPG", "leaf.ktx2?v=2"] {
            let resolved = resolve_content_uri(parent, image);
            assert_eq!(
                resolved,
                Path::new("$ipfs/&part/colliders/$content_file/bafyhash/collider-texture.png")
            );
            assert!(IpfsPath::new_from_path(&resolved)
                .unwrap()
                .unwrap()
                .is_collider_texture());
        }

        // the whole file's images still resolve as before
        let whole = Path::new("$ipfs/$content_file/bafyhash/models");
        let resolved = resolve_content_uri(whole, "bark.png");
        assert_eq!(
            resolved,
            Path::new("$ipfs/$content_file/bafyhash/models/bark.png")
        );
        assert!(!IpfsPath::new_from_path(&resolved)
            .unwrap()
            .unwrap()
            .is_collider_texture());
    }

    #[test]
    fn a_uri_can_climb_to_the_entity_root() {
        // pins the prefix length: the first folder below the entity root must still be poppable,
        // otherwise a one-level-up reference resolves to a path that isn't in the content map
        assert_eq!(
            Path::new("$ipfs/$content_file/bafyhash/assets").resolve_content_uri("../x.png"),
            Path::new("$ipfs/$content_file/bafyhash/x.png")
        );
    }

    #[test]
    fn url_sourced_gltf_uris_keep_their_url() {
        // a content-map miss falls through to fetching the file path as a url, so a gltf can be
        // sourced from one - and its own relative uris must still resolve against it
        let parent = Path::new("$ipfs/$content_file/bafyhash/https://example.com/models");

        assert_eq!(
            resolve_content_uri(parent, "tex.png"),
            Path::new("$ipfs/$content_file/bafyhash/https://example.com/models/tex.png")
        );
        assert_eq!(
            resolve_content_uri(parent, "../shared/tex.png"),
            Path::new("$ipfs/$content_file/bafyhash/https://example.com/shared/tex.png")
        );
        // the host is not a directory: `..` past the url root is left for the url parser to
        // resolve (it collapses against the host) rather than eating `example.com`
        assert_eq!(
            resolve_content_uri(parent, "../../tex.png"),
            Path::new("$ipfs/$content_file/bafyhash/https://example.com/../tex.png")
        );
        // an absolute url uri survives byte-for-byte, `//` included
        assert_eq!(
            resolve_content_uri(Path::new("$ipfs/$content_file/bafyhash/models"), URL),
            Path::new("$ipfs/$content_file/bafyhash/models").join(URL)
        );
        const URL: &str = "https://example.com/a/x.png";
    }

    #[test]
    fn gltf_uris_cannot_leave_the_entity() {
        let parent = Path::new("$ipfs/$content_file/bafyhash/assets/models");

        // `..` cannot pop the `$ipfs/$content_file/<hash>` prefix, so a uri can never address
        // another entity's collection or fall out of the ipfs asset source
        for uri in [
            "../../../otherhash/x.png",
            "../../../../../../otherhash/x.png",
            "/windows/x.png",
            "../../../../",
        ] {
            let resolved = resolve_content_uri(parent, uri);
            assert!(
                resolved.starts_with("$ipfs/$content_file/bafyhash"),
                "`{uri}` resolved out of the entity: {resolved:?}"
            );
        }
    }

    #[test]
    fn collectible_metadata_stays_inside_the_entity() {
        // the wearable/emote loaders resolve metadata strings against the entity root itself
        let parent = Path::new("$ipfs/$content_file/bafyhash");
        assert_eq!(
            parent.resolve_content_uri("thumbnail.png"),
            Path::new("$ipfs/$content_file/bafyhash/thumbnail.png")
        );
        for uri in [
            "/windows/x.png",
            r"\windows\x.png",
            "c:/windows/x.png",
            "../otherhash/x.png",
        ] {
            let resolved = parent.resolve_content_uri(uri);
            assert!(
                resolved.starts_with("$ipfs/$content_file/bafyhash"),
                "`{uri}` resolved out of the entity: {resolved:?}"
            );
        }
    }

    #[test]
    fn non_content_paths_keep_the_default_join() {
        let parent = Path::new("some/local/folder");
        assert_eq!(
            resolve_content_uri(parent, "../tex.png"),
            parent.join("../tex.png")
        );
    }

    #[test]
    fn a_parsed_path_cannot_shed_the_ipfs_prefix() {
        // an empty leading component would otherwise assemble an absolute `file_path`
        let ipfs_path = IpfsPath::new_from_path(Path::new("$ipfs/$content_file/bafyhash//x.png"))
            .unwrap()
            .unwrap();
        assert_eq!(ipfs_path.content_path(), Some("x.png"));
        assert!(PathBuf::from(&ipfs_path).starts_with("$ipfs"));
    }

    #[test]
    fn a_content_map_miss_is_only_hashed_as_a_url() {
        let mut context = crate::IpfsContext::default();
        context.entities.insert(
            "scenehash".to_owned(),
            crate::IpfsEntity {
                collection: crate::ContentMap::new_single(
                    "models/emotes/foo.glb".to_owned(),
                    "bafyfoo".to_owned(),
                ),
                metadata: None,
            },
        );
        let hash = |scene: &str, file: &str| {
            IpfsPath::new(IpfsType::new_content_file(
                scene.to_owned(),
                file.to_owned(),
            ))
            .hash(&context)
        };

        assert_eq!(
            hash("scenehash", "models/emotes/foo.glb").as_deref(),
            Some("bafyfoo")
        );
        // a bare name (e.g. a base emote) can't be fetched, so it must not resolve as a scene file
        assert_eq!(hash("scenehash", "dance"), None);
        assert!(hash("scenehash", "https://example.com/foo.glb").is_some());
        assert_eq!(hash("otherhash", "models/emotes/foo.glb"), None);
        // a url under a scene with no registered content map (a far LOD's mesh) still resolves
        assert!(hash("otherhash", "https://example.com/foo.glb").is_some());
    }

    #[test]
    fn pinned_scene_files_cannot_fall_back_to_a_url_or_its_cached_bytes() {
        let mut context = crate::IpfsContext::default();
        context.entities.insert(
            "scene".to_owned(),
            crate::IpfsEntity {
                collection: crate::ContentMap::new_single("ok.glb".to_owned(), "bafyok".to_owned()),
                metadata: None,
            },
        );
        let base = "https://peer/contents/";
        let url = "https://unlisted.example/probe.glb";
        let file = |scene: &str, path: &str| IpfsType::new_content_file(scene.into(), path.into());
        assert_eq!(file("scene", url).url_target(&context, base).unwrap(), url);
        context.require_content_map = true;
        for owner in ["scene", "unregistered"] {
            let item = file(owner, url);
            assert!(item.url_target(&context, base).is_err());
            assert!(item.hash(&context).is_none());
        }
        assert_eq!(
            file("scene", "ok.glb").url_target(&context, base).unwrap(),
            "https://peer/contents/bafyok"
        );
    }

    #[test]
    fn a_url_resolves_under_a_scene_with_no_content_map() {
        let context = crate::IpfsContext::default();
        let target = |file: &str| {
            IpfsType::new_content_file("bafyscene".to_owned(), file.to_owned())
                .url_target(&context, "https://peer/contents/")
        };
        assert_eq!(
            target("https://cdn.example/lods/bafyscene_1.glb").unwrap(),
            "https://cdn.example/lods/bafyscene_1.glb"
        );
        assert!(target("models/foo.glb")
            .unwrap_err()
            .to_string()
            .contains("required collection hash not found"));
    }

    #[test]
    fn content_files_share_one_path_across_case() {
        let path = |file: &str| {
            PathBuf::from(&IpfsPath::new(IpfsType::new_content_file(
                "bafyscene".to_owned(),
                file.to_owned(),
            )))
        };
        assert_eq!(path("models/Tree.glb"), path("models/tree.glb"));
        let url = "https://example.com/Tree.glb";
        assert!(matches!(
            IpfsType::new_content_file("bafyscene".to_owned(), url.to_owned()),
            IpfsType::ContentFile { file_path, .. } if file_path == url
        ));
    }

    #[test]
    fn scene_hash_names_the_owning_scene() {
        let content = IpfsPath::new(IpfsType::new_content_file(
            "bafyscene".to_owned(),
            "a.glb".to_owned(),
        ));
        assert_eq!(content.scene_hash(), Some("bafyscene"));

        let entity = IpfsPath::new(IpfsType::Entity {
            hash: "bafyscene".to_owned(),
            ext: "scene_entity".to_owned(),
        });
        assert_eq!(entity.scene_hash(), Some("bafyscene"));

        let scene_content = IpfsPath::new(IpfsType::SceneContent {
            scene_hash: "bafyscene".to_owned(),
            content_hash: "bafyfile".to_owned(),
            ext: "png".to_owned(),
        });
        assert_eq!(scene_content.scene_hash(), Some("bafyscene"));

        let url = IpfsPath::new(IpfsType::UrlUncached {
            url: "https://example.com/a.png".to_owned(),
            ext: "png".to_owned(),
        });
        assert_eq!(url.scene_hash(), None);
    }

    #[test]
    fn content_reads_are_keyed_by_hash_and_url_reads_by_url() {
        let mut context = IpfsContext::default();
        context.entities.insert(
            "scene".to_owned(),
            IpfsEntity {
                collection: ContentMap::new_single("a.png".to_owned(), "filehash".to_owned()),
                metadata: None,
            },
        );

        // a content file found in the scene's content map is named by its own hash
        let found = IpfsPath::new(IpfsType::new_content_file(
            "scene".to_owned(),
            "a.png".to_owned(),
        ));
        assert!(matches!(
            found.cache_key(&context),
            Some(CacheKey::Content(hash)) if hash == "filehash"
        ));

        // a file that is not in the map has no hash of its own to name it by
        let missing = IpfsPath::new(IpfsType::new_content_file(
            "scene".to_owned(),
            "b.png".to_owned(),
        ));
        assert!(missing.cache_key(&context).is_none());

        // a url inside the content map's miss path is named by a digest of the url
        let remote = IpfsPath::new(IpfsType::new_content_file(
            "scene".to_owned(),
            "https://example.com/b.png".to_owned(),
        ));
        assert!(matches!(remote.cache_key(&context), Some(CacheKey::Url(_))));

        let entity = IpfsPath::new(IpfsType::Entity {
            hash: "entityhash".to_owned(),
            ext: "json".to_owned(),
        });
        assert!(matches!(
            entity.cache_key(&context),
            Some(CacheKey::Content(hash)) if hash == "entityhash"
        ));

        let scene_content = IpfsPath::new(IpfsType::SceneContent {
            scene_hash: "scene".to_owned(),
            content_hash: "contenthash".to_owned(),
            ext: "png".to_owned(),
        });
        assert!(matches!(
            scene_content.cache_key(&context),
            Some(CacheKey::Content(hash)) if hash == "contenthash"
        ));

        let by_url = IpfsPath::new_from_url("https://example.com/a.png", "png");
        assert!(matches!(by_url.cache_key(&context), Some(CacheKey::Url(_))));
    }
}
