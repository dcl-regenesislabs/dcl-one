//! `POST /v1/profiles/faces` (the marketplace API): a batch of profiles for
//! callers that show a name and a face, such as creator by-lines, member
//! lists and Places' creators. It answers as `/lambdas/profiles` does for up
//! to 50 ids (above 50, it answers in request order, each id once, where
//! that route answers in entity order and can repeat an address),
//! lamb2's `[{ timestamp, avatars }]`, from the same entities
//! ([`active_entities`]: the read-through and the denylist), the same
//! preparation ([`prepare_profile`]), the same NAME source and the same
//! claimed-name check. It reads no item ownership: every avatar's
//! `avatar.wearables` and `avatar.emotes` are empty, so the answer never
//! presents an item nobody checked. On a node that reads NAMEs from the nft
//! index, the read needs Ethereum's publication only. Nothing is cached: each
//! call reads the current denylist and publications.

use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use super::super::owned_items::{self, Rule};
use super::super::{MarketplaceState, SharedState, lambdas_internal_error};
use super::{
    Failure, active_entities, apply_claimed_name, authority_names, count_lookup_failure,
    early_profiles_response, is_default_pointer, names_from_index, prepare_profile, string_ids,
    unique_pointers, validate_profile_ids,
};

/// The route, under the marketplace API's prefixes.
pub const PATH: &str = "/v1/profiles/faces";

/// The body and its ids are checked as `/lambdas/profiles` checks them, and a
/// failed read answers `[]` as it does.
pub async fn profile_faces(State(state): State<SharedState>, body: axum::body::Bytes) -> Response {
    let body: Value = match serde_json::from_slice(&body) {
        Ok(Value::Null) | Err(_) => return lambdas_internal_error(),
        Ok(b) => b,
    };
    let ids = body.get("ids").and_then(Value::as_array).map(Vec::as_slice);
    if let Some(resp) = early_profiles_response(validate_profile_ids(ids)) {
        return resp;
    }
    let Some(ids) = string_ids(ids.unwrap_or_default()) else {
        return Json(json!([])).into_response();
    };
    match faces(&state, &unique_pointers(&ids)).await {
        Ok(profiles) => Json(profiles).into_response(),
        Err(failure) => {
            failure.log("profiles/faces");
            count_lookup_failure("profiles_faces", failure.layer());
            Json(json!([])).into_response()
        }
    }
}

/// The profiles of `pointers` (lowercased, each once), in their order, each
/// `{ timestamp, avatars }` with its claimed name checked and no item. A
/// pointer without a profile is left out.
pub(crate) async fn faces(
    state: &MarketplaceState,
    pointers: &[String],
) -> Result<Vec<Value>, Failure> {
    let entities = active_entities(state, pointers)
        .await
        .map_err(|()| Failure::Db)?;
    let from_index = names_from_index(state);
    state.warm_faces(
        entities
            .iter()
            .filter_map(|e| e.get("id").and_then(Value::as_str).map(str::to_string)),
    );
    let mut by_pointer: HashMap<String, Value> = HashMap::with_capacity(entities.len());
    for chunk in entities.chunks(128) {
        let mut prepared: Vec<Option<(String, Value)>> = chunk
            .iter()
            .map(|entity| prepare_profile(state, entity))
            .collect();
        let mut addresses: Vec<String> = Vec::new();
        for (address, _) in prepared.iter().flatten() {
            if !is_default_pointer(address) && !addresses.contains(address) {
                addresses.push(address.clone());
            }
        }
        let names = display_names(state, from_index, &addresses)
            .await
            .map_err(Failure::Reader)?;
        for (address, metadata) in prepared.iter_mut().flatten() {
            if let Some(avatars) = metadata.get_mut("avatars").and_then(Value::as_array_mut) {
                for avatar in avatars
                    .iter_mut()
                    .filter_map(|a| a.get_mut("avatar"))
                    .filter_map(Value::as_object_mut)
                {
                    avatar.insert("wearables".into(), json!([]));
                    avatar.insert("emotes".into(), json!([]));
                }
            }
            // A default profile claims no name (lamb2: nothing owned).
            let names = names
                .get(address.as_str())
                .filter(|_| !is_default_pointer(address))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            apply_claimed_name(metadata, names);
        }
        for (entity, prepared) in chunk.iter().zip(prepared) {
            let Some((address, mut metadata)) = prepared else {
                continue;
            };
            by_pointer.entry(address).or_insert_with(|| {
                json!({
                    "timestamp": entity.get("timestamp").cloned().unwrap_or(Value::Null),
                    "avatars": metadata
                        .get_mut("avatars")
                        .filter(|a| a.is_array())
                        .map(Value::take)
                        .unwrap_or_else(|| json!([])),
                })
            });
        }
    }
    Ok(pointers
        .iter()
        .filter_map(|pointer| by_pointer.remove(pointer))
        .collect())
}

/// The display NAMEs of `addresses` from the source `/lambdas/profiles`
/// reads them from: the nft index when this node reads them there (the
/// configured registrar, in a snapshot that admits Ethereum's publication,
/// with no item to read), else [`authority_names`].
async fn display_names(
    state: &MarketplaceState,
    from_index: bool,
    addresses: &[String],
) -> Result<HashMap<String, Vec<String>>, String> {
    if addresses.is_empty() {
        return Ok(HashMap::new());
    }
    if from_index {
        let (_, mut names, _) = owned_items::owned_tokens_and_names(
            &state.pool,
            state.settings.catalogue(),
            &HashSet::new(),
            addresses,
            Rule::Complete,
        )
        .await
        .map_err(|e| e.to_string())?;
        return Ok(addresses
            .iter()
            .map(|address| {
                let names = names.remove(address.as_str()).unwrap_or_default();
                (address.clone(), names.into_iter().map(|n| n.name).collect())
            })
            .collect());
    }
    addresses
        .iter()
        .zip(authority_names(state, addresses).await)
        .map(|(address, names)| names.map(|names| (address.clone(), names)))
        .collect()
}
