//! `~system/SceneStorage.request`: a scene's authoritative server sends the scene's request to its
//! world storage service.
//!
//! The scene names a storage route (`/values...`, `/players...`, `/env...`), never a host. Only a
//! server holding a valid storage delegation for the scene answers: it sends the request to the
//! storage service it is configured with (`Service::Storage`), signed with that delegation, with
//! the client it also sends Credits requests with (no redirects, a timeout), and answers with the
//! response. Anywhere else the answer is `Unavailable`.
//!
//! The storage service is https, or an in-cluster service over http
//! (`http://<name>.<namespace>.svc.cluster.local[:port]`), sent with the same client settings
//! built on the scene client's base with the private network allowed.
//!
//! Compatibility for scenes built before `~system/SceneStorage`, removable once they are rebuilt:
//! on a server, a scene's `signedFetch` to `https://storage.decentraland.org` or
//! `https://storage.decentraland.zone` is sent the same way, its scheme and host dropped, and its
//! response is the `signedFetch` result.

use bevy::{
    platform::collections::HashMap,
    prelude::*,
    tasks::{IoTaskPool, Task},
};
use common::{
    rpc::{
        RpcCall, RpcCallEvent, RpcOrigin, RpcResultSender, SceneStorageAnswer, SceneStorageError,
        SignReply, SignRequest,
    },
    sets::SceneSets,
    structs::server_mode,
    util::{DespawnWith, TaskCompat, TaskExt},
};
use wallet::delegation::{StorageDelegation, StorageDelegations, STORAGE_HOSTS};

/// A scene's storage requests in flight at once; more are refused as `RateLimited`. A backstop:
/// the scene runtime sends each in one of the scene's five request slots.
pub(crate) const MAX_IN_FLIGHT_PER_SCENE: usize = 16;
/// The most a request's body may be, as much as a scene server accepts in a response.
pub(crate) const MAX_REQUEST_BYTES: usize = 10 * 1024 * 1024;
const MAX_PATH_BYTES: usize = 2048;
const MAX_QUERY_BYTES: usize = 8192;
const MAX_CONTENT_TYPE_BYTES: usize = 256;

/// The storage route families a scene may reach.
const ROUTES: [&str; 3] = ["values", "players", "env"];

/// What the scene sent, checked before anything is signed or sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StorageCall {
    /// uppercase
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    pub body: Option<Vec<u8>>,
    pub content_type: Option<String>,
}

/// A URL path or query byte that needs no escaping: unreserved, sub-delims, `:` and `@` (and, in a
/// query, `/` and `?`). `%` is checked apart.
fn plain_url_byte(b: u8, query: bool) -> bool {
    b.is_ascii_alphanumeric()
        || b"-._~!$&'()*+,;=:@".contains(&b)
        || (query && matches!(b, b'/' | b'?'))
}

/// Only plain bytes and well-formed percent escapes.
fn well_escaped(text: &str, query: bool) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if !(i + 2 < bytes.len()
                && bytes[i + 1].is_ascii_hexdigit()
                && bytes[i + 2].is_ascii_hexdigit())
            {
                return false;
            }
            i += 3;
        } else if plain_url_byte(bytes[i], query) {
            i += 1;
        } else {
            return false;
        }
    }
    true
}

/// A storage route path: `/` and segments, the first one a storage route family, none empty, `.`
/// or `..` (escaped or not), each made of URL path bytes.
fn valid_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    if path.len() > MAX_PATH_BYTES {
        return false;
    }
    let mut segments = rest.split('/');
    if !segments.next().is_some_and(|first| ROUTES.contains(&first)) {
        return false;
    }
    rest.split('/').all(|segment| {
        let dots = segment.to_ascii_lowercase().replace("%2e", ".");
        !segment.is_empty() && dots != "." && dots != ".." && well_escaped(segment, false)
    })
}

/// Checks a storage request. Its path and query go out exactly as given.
pub(crate) fn validate(
    method: &str,
    path: &str,
    query: Option<&str>,
    body: Option<Vec<u8>>,
    content_type: Option<String>,
) -> Result<StorageCall, SceneStorageError> {
    let method = ["GET", "PUT", "POST", "DELETE"]
        .into_iter()
        .find(|allowed| allowed.eq_ignore_ascii_case(method))
        .ok_or(SceneStorageError::InvalidRequest)?;
    let query = query.filter(|query| !query.is_empty());
    let query_ok = query.is_none_or(|q| q.len() <= MAX_QUERY_BYTES && well_escaped(q, true));
    let body_ok = body.as_ref().is_none_or(|b| b.len() <= MAX_REQUEST_BYTES);
    let content_type_ok = content_type.as_deref().is_none_or(|c| {
        (1..=MAX_CONTENT_TYPE_BYTES).contains(&c.len())
            && c.bytes().all(|b| (0x20..0x7f).contains(&b))
    });
    if !(valid_path(path) && query_ok && body_ok && content_type_ok) {
        return Err(SceneStorageError::InvalidRequest);
    }
    Ok(StorageCall {
        method: method.to_owned(),
        path: path.to_owned(),
        query: query.map(str::to_owned),
        body,
        content_type,
    })
}

/// The path and query of a URL at exactly `https://storage.decentraland.org` or
/// `https://storage.decentraland.zone` (any case, default port, no credentials), as the URL
/// carries them (still percent-encoded). Anything else, a preview realm's storage included, is
/// None.
pub(crate) fn hardcoded_storage_route(uri: &str) -> Option<(String, Option<String>)> {
    let url = url::Url::parse(uri).ok()?;
    let exact = url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url
            .host_str()
            .is_some_and(|host| STORAGE_HOSTS.contains(&host));
    exact.then(|| (url.path().to_owned(), url.query().map(str::to_owned)))
}

/// Whether this process sends its scenes' storage requests: a server holding storage delegations.
pub(crate) fn serves(delegations: Option<&StorageDelegations>) -> bool {
    delegations.is_some() && server_mode()
}

/// Whether the engine sends a scene's signing request itself instead of signing it: only where it
/// serves storage (`server`, from [`serves`]), only for a caller that takes the response
/// (`signedFetch`, not `getHeaders`), and only one to a hardcoded storage host. The one rule for
/// both the system that signs and the one that sends, so each request is answered exactly once.
pub(crate) fn diverts(request: &SignRequest, server: bool) -> bool {
    server && request.takes_performed && hardcoded_storage_route(&request.uri).is_some()
}

/// A scene's signed fetch the engine sends itself: one to a hardcoded storage host. Its body
/// crosses only from a server's scenes, and a signed body that did not cross is refused.
pub(crate) fn diverted_signed_fetch(
    request: &SignRequest,
) -> Option<Result<StorageCall, SceneStorageError>> {
    let (path, query) = hardcoded_storage_route(&request.uri)?;
    if request.body_hash.is_some() != request.body.is_some() {
        return Some(Err(SceneStorageError::InvalidRequest));
    }
    Some(validate(
        &request.method,
        &path,
        query.as_deref(),
        request.body.clone().map(String::into_bytes),
        request.content_type.clone(),
    ))
}

/// One RFC 1123 DNS label: lowercase letters, digits and `-`, 1-63 long, no `-` at either end.
fn dns_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !label.starts_with('-')
        && !label.ends_with('-')
}

/// `<name>.<namespace>.svc.cluster.local`, each of name and namespace one DNS label.
pub(crate) fn in_cluster_host(host: &str) -> bool {
    match host.split('.').collect::<Vec<_>>()[..] {
        [name, namespace, "svc", "cluster", "local"] => dns_label(name) && dns_label(namespace),
        _ => false,
    }
}

/// `http://<name>.<namespace>.svc.cluster.local[:port][/]`: a cluster service name, an
/// optional non-zero port and nothing else: the rule of `in_cluster_http_origin` in
/// `services/catalyst/multiplayer/src/config.rs`, applied to the parsed url.
pub(crate) fn in_cluster_http_origin(url: &url::Url) -> bool {
    url.scheme() == "http"
        && matches!(url.host(), Some(url::Host::Domain(host)) if in_cluster_host(host))
        && url.port() != Some(0)
        && matches!(url.path(), "" | "/")
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

/// The storage service a server sends its scenes' storage requests to: an https URL with a host
/// and no credentials, query or fragment, whose path, if any, prefixes every request's; or an
/// in-cluster service over http ([`in_cluster_http_origin`]), which only the in-cluster client
/// reaches (`remote`). Why not, otherwise.
pub(crate) fn storage_base(storage: &str) -> Result<url::Url, &'static str> {
    let url = url::Url::parse(storage).map_err(|_| "the storage service is not a url")?;
    if url.scheme() == "http" {
        return if in_cluster_http_origin(&url) {
            Ok(url)
        } else {
            Err("an http storage service must be http://<name>.<namespace>.svc.cluster.local[:port]")
        };
    }
    if url.scheme() != "https" || url.host_str().is_none() {
        return Err("the storage service must be an https url");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("the storage service must not carry credentials");
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("the storage service must not have a query or fragment");
    }
    Ok(url)
}

/// The URL a storage request goes to: the base's path, then the request's path and query, exactly
/// as given. None if parsing would change them, so what is signed is what is sent.
pub(crate) fn target_url(base: &url::Url, call: &StorageCall) -> Option<url::Url> {
    let prefix = base.path().trim_end_matches('/');
    let mut raw = format!("{}{}", base.as_str().trim_end_matches('/'), call.path);
    if let Some(query) = &call.query {
        raw.push('?');
        raw.push_str(query);
    }
    let url = url::Url::parse(&raw).ok()?;
    (url.path() == format!("{prefix}{}", call.path) && url.query() == call.query.as_deref())
        .then_some(url)
}

/// The delegation a storage request is signed with: only a server's, for this scene, unexpired.
pub(crate) fn delegation_for<'a>(
    delegations: Option<&'a StorageDelegations>,
    server: bool,
    scene: &str,
    now_millis: i64,
) -> Option<&'a StorageDelegation> {
    delegations
        .filter(|_| server)?
        .get(scene)
        .filter(|delegation| !delegation.is_expired(now_millis))
}

/// Everything a storage request needs before it is sent, or the refusal the scene gets.
pub(crate) fn admit(
    call: Result<StorageCall, SceneStorageError>,
    delegation: Option<&StorageDelegation>,
    in_flight: usize,
    storage: &str,
) -> Result<(url::Url, StorageCall, StorageDelegation), SceneStorageError> {
    let delegation = delegation.ok_or(SceneStorageError::Unavailable)?;
    let call = call?;
    if in_flight >= MAX_IN_FLIGHT_PER_SCENE {
        return Err(SceneStorageError::RateLimited);
    }
    let base = storage_base(storage).map_err(|why| {
        // once: every request to a refused storage service ends here
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| warn!("scene storage: {why}; not sending"));
        SceneStorageError::Unavailable
    })?;
    let url = target_url(&base, &call).ok_or(SceneStorageError::InvalidRequest)?;
    Ok((url, call, delegation.clone()))
}

/// Who waits for a storage answer.
#[derive(Debug, Clone)]
pub(crate) enum Reply {
    SceneStorage(RpcResultSender<SceneStorageAnswer>),
    SignedFetch(RpcResultSender<Result<SignReply, String>>),
}

impl Reply {
    fn is_cancelled(&self) -> bool {
        match self {
            Reply::SceneStorage(sender) => sender.is_cancelled(),
            Reply::SignedFetch(sender) => sender.is_cancelled(),
        }
    }

    pub(crate) fn send(&self, answer: SceneStorageAnswer) {
        match self {
            Reply::SceneStorage(sender) => sender.send(answer),
            Reply::SignedFetch(sender) => {
                sender.send(Ok(SignReply::Performed(as_fetch_answer(answer))))
            }
        }
    }
}

/// A refusal as a signed fetch sees it: a request that is not a storage route is answered as
/// the storage service answers one, 404, and too many in flight as 429. The rest stay errors.
pub(crate) fn as_fetch_answer(answer: SceneStorageAnswer) -> SceneStorageAnswer {
    let status = match answer.error {
        Some(e) if e == SceneStorageError::InvalidRequest as i32 => 404,
        Some(e) if e == SceneStorageError::RateLimited as i32 => 429,
        _ => return answer,
    };
    SceneStorageAnswer::answered(status, Vec::new(), None)
}

/// Signing and sending a storage request, and reading the answer.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod remote {
    use bevy::log::{error, warn};
    use common::rpc::{SceneStorageAnswer, SceneStorageError};
    use wallet::delegation::StorageDelegation;

    use super::StorageCall;

    /// As much as a scene server lets a scene's own fetch receive.
    pub(crate) const MAX_RESPONSE_BYTES: usize = 10 * 1024 * 1024;

    /// The client for an in-cluster storage service: the signed-service client's settings on the
    /// scene client's base with the private network allowed. None if it cannot be built.
    fn in_cluster_client() -> Option<&'static reqwest::Client> {
        static CLIENT: std::sync::OnceLock<Option<reqwest::Client>> = std::sync::OnceLock::new();
        CLIENT
            .get_or_init(|| {
                crate::signed_service::build(common::scene_http::scene_client_builder(true))
                    .map_err(|error| error!("scene storage: cannot build the HTTP client: {error}"))
                    .ok()
            })
            .as_ref()
    }

    /// Whether `url` goes to an in-cluster storage service, through [`in_cluster_client`].
    pub(crate) fn is_in_cluster(url: &url::Url) -> bool {
        url.scheme() == "http" && url.host_str().is_some_and(super::in_cluster_host)
    }

    /// The client [`send`] uses for `url`.
    pub(crate) fn client_for(url: &url::Url) -> Option<&'static reqwest::Client> {
        if is_in_cluster(url) {
            in_cluster_client()
        } else {
            crate::signed_service::http_client()
        }
    }

    /// Sign `call` for `url`'s path with the delegation, send it, and answer the response.
    pub(crate) async fn send(
        url: url::Url,
        call: StorageCall,
        delegation: StorageDelegation,
    ) -> SceneStorageAnswer {
        let Some(client) = client_for(&url) else {
            return SceneStorageAnswer::refused(SceneStorageError::Network);
        };
        send_with(client, url, call, delegation).await
    }

    /// [`send`] with `client`.
    pub(crate) async fn send_with(
        client: &reqwest::Client,
        url: url::Url,
        call: StorageCall,
        delegation: StorageDelegation,
    ) -> SceneStorageAnswer {
        use sha2::{Digest, Sha256};

        let network = || SceneStorageAnswer::refused(SceneStorageError::Network);
        let Ok(method) = reqwest::Method::from_bytes(call.method.as_bytes()) else {
            return SceneStorageAnswer::refused(SceneStorageError::InvalidRequest);
        };
        let Ok(uri) = url.as_str().parse::<http::Uri>() else {
            return SceneStorageAnswer::refused(SceneStorageError::InvalidRequest);
        };
        let body_hash = call
            .body
            .as_ref()
            .map(|body| format!("{:x}", Sha256::digest(body)));
        let headers = match wallet::delegation::sign_delegated(
            &call.method,
            &uri,
            &delegation.wallet,
            &delegation.meta,
            body_hash,
            &delegation.scope_header,
        )
        .await
        {
            Ok(headers) => headers,
            Err(error) => {
                error!("scene storage: signing failed: {error}");
                return SceneStorageAnswer::refused(SceneStorageError::Unavailable);
            }
        };
        let mut request = client.request(method, url);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        if let Some(content_type) = call.content_type {
            request = request.header(reqwest::header::CONTENT_TYPE, content_type);
        }
        if let Some(body) = call.body {
            request = request.body(body);
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                warn!("scene storage: the storage service did not answer: {error}");
                return network();
            }
        };
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        match crate::signed_service::capped_body(response, MAX_RESPONSE_BYTES).await {
            Some(body) => SceneStorageAnswer::answered(status, body, content_type),
            None => network(),
        }
    }
}

/// `~system/SceneStorage`, and a server's signed fetches to the hardcoded storage hosts.
pub struct SceneStoragePlugin;

impl Plugin for SceneStoragePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (handle_scene_storage, answer_scene_storage)
                .chain()
                .in_set(SceneSets::RestrictedActions),
        );
    }
}

/// One storage request on its way, despawned with the scene that asked (`DespawnWith`).
#[derive(Component)]
pub(crate) struct PendingSceneStorage {
    scene: Entity,
    reply: Reply,
    task: Task<SceneStorageAnswer>,
}

/// A scene's storage request in `call`, if any, and who waits for its answer. A signing request
/// is one only where [`diverts`] says so (`server`: server mode, holding storage delegations);
/// any other is signed by `handle_sign_request`.
pub(crate) fn storage_request(
    call: &RpcCall,
    server: bool,
) -> Option<(Reply, Result<StorageCall, SceneStorageError>)> {
    match call {
        RpcCall::SceneStorage(request) => Some((
            Reply::SceneStorage(request.response.clone()),
            validate(
                &request.method,
                &request.path,
                request.query.as_deref(),
                request.body.clone(),
                request.content_type.clone(),
            ),
        )),
        RpcCall::SignRequest(request) if diverts(request, server) => Some((
            Reply::SignedFetch(request.response.clone()),
            diverted_signed_fetch(request)?,
        )),
        _ => None,
    }
}

pub(crate) fn handle_scene_storage(
    mut commands: Commands,
    mut events: EventReader<RpcCallEvent>,
    delegations: Option<Res<StorageDelegations>>,
    pending: Query<&PendingSceneStorage>,
) {
    // requests this pass starts, which `pending` cannot see yet: spawning is deferred
    let mut started: HashMap<Entity, usize> = HashMap::default();
    let now_millis = web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(i64::MAX);
    let storage = common::base_domain::service(common::base_domain::Service::Storage);

    for ev in events.read() {
        let Some((reply, call)) = storage_request(&ev.call, serves(delegations.as_deref())) else {
            continue;
        };
        if reply.is_cancelled() {
            continue;
        }
        let RpcOrigin::Scene { entity, hash } = &ev.origin else {
            reply.send(SceneStorageAnswer::refused(SceneStorageError::Unavailable));
            continue;
        };
        let delegation = delegation_for(delegations.as_deref(), server_mode(), hash, now_millis);
        let in_flight = pending.iter().filter(|p| p.scene == *entity).count()
            + started.get(entity).copied().unwrap_or(0);
        let (url, call, delegation) = match admit(call, delegation, in_flight, &storage) {
            Ok(admitted) => admitted,
            Err(error) => {
                reply.send(SceneStorageAnswer::refused(error));
                continue;
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        let task = IoTaskPool::get().spawn_compat(remote::send(url, call, delegation));
        // the web build holds no storage delegation, so nothing gets here
        #[cfg(target_arch = "wasm32")]
        let task = {
            let _ = (url, call, delegation);
            IoTaskPool::get()
                .spawn_compat(async { SceneStorageAnswer::refused(SceneStorageError::Unavailable) })
        };
        commands.spawn((
            PendingSceneStorage {
                scene: *entity,
                reply,
                task,
            },
            DespawnWith(*entity),
        ));
        *started.entry(*entity).or_default() += 1;
    }
}

/// Answers each request the storage service has settled, and despawns it.
pub(crate) fn answer_scene_storage(
    mut commands: Commands,
    mut pending: Query<(Entity, &mut PendingSceneStorage)>,
) {
    for (entity, mut request) in &mut pending {
        if let Some(answer) = request.task.complete() {
            request.reply.send(answer);
            commands.entity(entity).try_despawn();
        }
    }
}

#[cfg(test)]
mod tests;
