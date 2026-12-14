//! An item's body shows what this node's content holds at the item's URN,
//! read through the router as `serve` mounts it, over a database with the
//! content tables the sync writes.

use std::sync::Arc;

use axum::Router;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::tests::support::{FakeRegistry, address, call, index_without_subgraphs, temp_storage};

const MANAGER_KEY: &str = "0x9101010101010101010101010101010101010101010101010101010101010101";
const OWNER_KEY: &str = "0x9202020202020202020202020202020202020202020202020202020202020202";

struct Node {
    pool: PgPool,
    app: Router,
    state: crate::SharedState,
    denylist: Arc<crate::content::Denylist>,
    provider: String,
}

async fn node() -> Option<Node> {
    let pool = crate::tests::support::own_pool(4).await?;
    let registry = FakeRegistry::up();
    let provider = format!(
        "urn:decentraland:matic:collections-thirdparty:held{}",
        &Uuid::new_v4().simple().to_string()[..8]
    );
    registry.put(&provider, &[&address(MANAGER_KEY)], true, false);
    let denylist: Arc<crate::content::Denylist> = Arc::default();
    let state = crate::State::new(
        pool.clone(),
        temp_storage().await,
        denylist.clone(),
        dcl_http::Outbound::for_tests(),
        dcl_http::Outbound::for_tests(),
        Some(index_without_subgraphs().await),
        None,
        std::sync::Arc::default(),
        crate::Settings {
            writes_enabled: true,
            ..crate::Settings::default()
        },
    )
    .unwrap();
    let state = Arc::new(state);
    Some(Node {
        app: registry.published(&pool, crate::root_router(state.clone())),
        pool,
        state,
        denylist,
        provider,
    })
}

async fn read(node: &Node, key: &str, path: &str) -> Value {
    let (status, body) = call(&node.app, Some(key), "GET", path, None).await;
    assert_eq!(status, 200, "{path}");
    body["data"].clone()
}

/// A third-party collection of the node's provider with one item at `urn`.
async fn third_party_item(node: &Node, item: &str) -> (Uuid, Uuid, String) {
    let collection = Uuid::new_v4();
    let collection_urn = format!("{}:c{}", node.provider, collection.simple());
    sqlx::query(
        "INSERT INTO builder.collections (id, name, eth_address, third_party_id, urn_suffix) VALUES ($1, $2, '', $3, $4)",
    )
    .bind(collection)
    .bind(format!("Held {}", collection.simple()))
    .bind(&node.provider)
    .bind(&collection_urn)
    .execute(&node.pool)
    .await
    .unwrap();
    let id = Uuid::new_v4();
    let urn = format!("{collection_urn}:{item}");
    sqlx::query(
        "INSERT INTO builder.items (id, collection_id, eth_address, name, type, urn_suffix, local_content_hash) \
         VALUES ($1, $2, $3, 'Hat', 'wearable', $4, repeat('cd', 32))",
    )
    .bind(id)
    .bind(collection)
    .bind(address(MANAGER_KEY))
    .bind(&urn)
    .execute(&node.pool)
    .await
    .unwrap();
    (collection, id, urn)
}

/// Deploys an entity of `entity_type` whose metadata names `id` and the
/// merkle proof hash `proof`, active at `pointer` unless `active` is false;
/// answers its entity id.
async fn deploy(
    pool: &PgPool,
    pointer: &str,
    entity_type: &str,
    id: &str,
    proof: &str,
    active: bool,
) -> String {
    let entity = format!("bafkentity{}", Uuid::new_v4().simple());
    let deleter: Option<i32> = if active {
        None
    } else {
        Some(
            sqlx::query_scalar(
                "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, entity_metadata, \
                   entity_timestamp, entity_pointers, local_timestamp, auth_chain) \
                 VALUES ('0x0', 'v3', 'wearable', $1, '{\"v\":{}}'::json, timezone('UTC', now()), ARRAY[$2], \
                   timezone('UTC', now()), '[]'::json) RETURNING id",
            )
            .bind(format!("bafknewer{}", Uuid::new_v4().simple()))
            .bind(pointer)
            .fetch_one(pool)
            .await
            .unwrap(),
        )
    };
    sqlx::query(
        "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, entity_metadata, \
           entity_timestamp, entity_pointers, local_timestamp, auth_chain, deleter_deployment) \
         VALUES ('0x0', 'v3', $1, $2, $3::json, timezone('UTC', now()), ARRAY[$4], timezone('UTC', now()), '[]'::json, $5)",
    )
    .bind(entity_type)
    .bind(&entity)
    .bind(json!({ "v": { "id": id, "merkleProof": { "entityHash": proof } } }))
    .bind(pointer)
    .bind(deleter)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO content.active_pointers (pointer, entity_id, entity_type) VALUES ($1, $2, $3) \
         ON CONFLICT (pointer) DO UPDATE SET entity_id = EXCLUDED.entity_id, entity_type = EXCLUDED.entity_type",
    )
    .bind(pointer)
    .bind(&entity)
    .bind(entity_type)
    .execute(pool)
    .await
    .unwrap();
    entity
}

fn held(body: &Value) -> (bool, bool, bool, Value) {
    (
        body["in_catalyst"] == true,
        body["is_approved"] == true,
        body["is_published"] == true,
        body["catalyst_content_hash"].clone(),
    )
}

#[tokio::test]
async fn a_manager_sees_its_deployed_third_party_item_approved_with_its_proof_hash() {
    let Some(node) = node().await else { return };
    let (collection, id, urn) = third_party_item(&node, "Hat").await;
    let proof = "ef".repeat(32);
    deploy(
        &node.pool,
        &urn.to_lowercase(),
        "wearable",
        &urn,
        &proof,
        true,
    )
    .await;
    let by_id = read(&node, MANAGER_KEY, &format!("/v1/items/{id}")).await;
    assert_eq!(held(&by_id), (true, true, true, json!(proof)));
    assert_eq!(by_id["content_hash"], Value::Null);
    let listed = read(
        &node,
        MANAGER_KEY,
        &format!("/v1/collections/{collection}/items"),
    )
    .await;
    assert_eq!(held(&listed[0]), (true, true, true, json!(proof)));
}

#[tokio::test]
async fn an_entity_of_another_urn_case_type_or_state_or_one_the_node_withholds_is_not_the_item() {
    let Some(node) = node().await else { return };
    let proof = "ef".repeat(32);
    let none = (false, false, false, Value::Null);
    let (_, recased, urn) = third_party_item(&node, "Cap").await;
    deploy(
        &node.pool,
        &urn.to_lowercase(),
        "wearable",
        &urn.to_lowercase(),
        &proof,
        true,
    )
    .await;
    assert_eq!(
        held(&read(&node, MANAGER_KEY, &format!("/v1/items/{recased}")).await),
        none
    );
    let (_, scene, urn) = third_party_item(&node, "scene").await;
    deploy(&node.pool, &urn, "scene", &urn, &proof, true).await;
    assert_eq!(
        held(&read(&node, MANAGER_KEY, &format!("/v1/items/{scene}")).await),
        none
    );
    let (_, superseded, urn) = third_party_item(&node, "old").await;
    deploy(&node.pool, &urn, "wearable", &urn, &proof, false).await;
    assert_eq!(
        held(&read(&node, MANAGER_KEY, &format!("/v1/items/{superseded}")).await),
        none
    );
    let (_, withheld, urn) = third_party_item(&node, "denied").await;
    let entity = deploy(&node.pool, &urn, "emote", &urn, &proof, true).await;
    assert_eq!(
        held(&read(&node, MANAGER_KEY, &format!("/v1/items/{withheld}")).await),
        (true, true, true, json!(proof))
    );
    node.denylist.operator_insert(&entity);
    assert_eq!(
        held(&read(&node, MANAGER_KEY, &format!("/v1/items/{withheld}")).await),
        none
    );
}

#[tokio::test]
async fn an_owner_sees_its_deployed_minted_item_in_catalyst_under_the_entity_urn_without_a_proof_hash()
 {
    let Some(node) = node().await else { return };
    let owner = address(OWNER_KEY);
    let collection = Uuid::new_v4();
    let contract = format!("0x{}", Uuid::new_v4().simple().to_string()[..20].repeat(2));
    sqlx::query(
        "INSERT INTO builder.collections (id, name, eth_address, contract_address) VALUES ($1, $2, $3, $4)",
    )
    .bind(collection)
    .bind(format!("Minted {}", collection.simple()))
    .bind(&owner)
    .bind(&contract)
    .execute(&node.pool)
    .await
    .unwrap();
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO builder.items (id, collection_id, eth_address, name, type, blockchain_item_id) \
         VALUES ($1, $2, $3, 'Hat', 'wearable', '0')",
    )
    .bind(id)
    .bind(collection)
    .bind(&owner)
    .execute(&node.pool)
    .await
    .unwrap();
    let urn = format!("urn:decentraland:matic:collections-v2:{contract}:0");
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, \
           is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('matic', $1, 137, 'Minted', $2, $2, 'urn:c', true, true, true, 1, 1, 1, timezone('UTC', now()))",
    )
    .bind(&contract)
    .bind(&owner)
    .execute(&node.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, \
           total_supply, max_supply, available, price, name, category, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('matic', $1, 0, 137, 'wearable_v2', $2, $3, 'common', 0, 100, 100, 0, 'Hat', 'hat', 1, 1, 1, timezone('UTC', now()))",
    )
    .bind(&contract)
    .bind(&urn)
    .bind(&owner)
    .execute(&node.pool)
    .await
    .unwrap();
    let before = read(&node, OWNER_KEY, &format!("/v1/items/{id}")).await;
    assert_eq!(before["in_catalyst"], false);
    let entity_urn = urn.replace("collections-v2", "COLLECTIONS-V2");
    deploy(
        &node.pool,
        &urn,
        "wearable",
        &entity_urn,
        &"ef".repeat(32),
        true,
    )
    .await;
    let after = read(&node, OWNER_KEY, &format!("/v1/items/{id}")).await;
    assert_eq!(after["in_catalyst"], true);
    assert_eq!(after["urn"], json!(entity_urn));
    assert_eq!(after["catalyst_content_hash"], Value::Null);
    assert_eq!(after["is_approved"], true);
}

async fn save(node: &Node, collection: Uuid, id: Uuid, urn: &str) -> (u16, Value) {
    let path = format!("/v1/items/{id}");
    let body = crate::tests::support::item_body(
        &node.state.items,
        &address(MANAGER_KEY),
        &json!({ "id": id, "name": "Held helmet", "collection_id": collection, "rarity": null, "urn": urn,
            "contents": { "model.glb": dcl_auth::hash_bytes_v1(b"held helmet") } }),
    )
    .await;
    call(&node.app, Some(MANAGER_KEY), "PUT", &path, Some(body)).await
}

async fn stored(pool: &PgPool, id: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM builder.items WHERE id = $1)")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A node that syncs from peers never holds every deployment, and the save
/// doesn't wait for one: a URN no item of the provider holds is free.
#[tokio::test]
async fn a_syncing_node_saves_an_item_under_a_urn_no_item_of_the_provider_holds() {
    let Some(node) = node().await else { return };
    let (collection, existing, existing_urn) = third_party_item(&node, "kept").await;
    let collection_urn = format!("{}:c{}", node.provider, collection.simple());
    let id = Uuid::new_v4();
    let (status, body) = save(&node, collection, id, &format!("{collection_urn}:new")).await;
    assert_eq!(status, 200, "{body}");
    assert!(stored(&node.pool, id).await);
    assert_eq!(
        save(&node, collection, existing, &existing_urn).await.0,
        200
    );
}

/// The provider's own items decide a third-party URN, whatever their case,
/// and an entity the node's content serves doesn't.
#[tokio::test]
async fn a_manager_takes_a_urn_the_content_holds_but_never_another_items() {
    let Some(node) = node().await else { return };
    let (collection, _, kept) = third_party_item(&node, "kept").await;
    let collection_urn = format!("{}:c{}", node.provider, collection.simple());
    let held = format!("{collection_urn}:held");
    deploy(&node.pool, &held, "wearable", &held, &"ef".repeat(32), true).await;
    let id = Uuid::new_v4();
    let (status, body) = save(&node, collection, id, &held).await;
    assert_eq!(status, 200, "{body}");
    let other = Uuid::new_v4();
    let (status, body) = save(&node, collection, other, &kept).await;
    assert_eq!(
        (status, body["error"].as_str().unwrap_or_default()),
        (
            409,
            "The URN provided already belong to another item. The item can't be inserted."
        )
    );
    assert_eq!(body["data"], json!({ "id": other, "urn": kept }));
    assert!(!stored(&node.pool, other).await);
    let shouted = format!("{collection_urn}:KEPT");
    assert_eq!(save(&node, collection, other, &shouted).await.0, 409);
    assert!(!stored(&node.pool, other).await);
    let (status, body) = save(&node, collection, id, &kept).await;
    assert_eq!(
        (status, body["error"].as_str().unwrap_or_default()),
        (
            409,
            "The URN provided already belong to another item. The item can't be inserted or updated."
        )
    );
}
