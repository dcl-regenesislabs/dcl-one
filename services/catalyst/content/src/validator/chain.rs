//! The live access checker: [`Sources`] as the [`BlockchainChecker`]. Every
//! chain-derived check of a local deploy goes to [`OnChainAccess`] (the
//! Checker contract and the item contracts over `ETH_RPC_URL` and
//! `RPC_ENDPOINT_POLYGON`, at the deploy's block or five minutes before it):
//!
//! | check | how |
//! | --- | --- |
//! | LAND rights of a scene | `checkLAND` per parcel (owner, operator, update operator, update manager, approved; of the LAND or its estate) |
//! | claimed names | `checkName` per name |
//! | owned wearables/emotes | `ownerOf` of each item token, `ownerOf`/`balanceOf` of each third-party item's NFT |
//! | collection access of a wearable/emote deploy | `validateWearables` with the ADR-32 hashes of the deployment; L1 items only by the Decentraland address |
//! | third-party items | `validateThirdParty` with the root the entity's merkle proof yields |
//!
//! A check that answers "no" is a rejection with the old text; a source that
//! is unset or fails is a [`ValidatorError`], which the access step turns into
//! `Unavailable`.

use async_trait::async_trait;
use tracing::warn;

use super::Sources;
use super::checker::{BlockchainChecker, BlockchainLayer};
use super::error::{PermissionResult, ValidatorError};
use super::types::*;
use crate::chain_index::graph::normalize_urn;

pub const DECENTRALAND_ADDRESS: &str = "0x1337e0507eb4ab47e08a179573ed4533d9e22a7b";

/// The form a URN is compared in: lowercase, L1 spelled `ethereum`.
pub(super) fn urn_key(urn: &str) -> String {
    normalize_urn(&urn.to_lowercase())
}

#[async_trait]
impl BlockchainChecker for Sources {
    async fn check_land_access(
        &self,
        eth_address: &str,
        parcels: &[(i32, i32)],
        timestamp: Timestamp,
    ) -> Result<Vec<bool>, ValidatorError> {
        self.access.land(eth_address, parcels, timestamp).await
    }

    async fn check_names_ownership(
        &self,
        eth_address: &str,
        names: &[String],
        timestamp: Timestamp,
    ) -> Result<PermissionResult, ValidatorError> {
        let owned = self.access.names(eth_address, names, timestamp).await?;
        Ok(PermissionResult::from_failing(
            names
                .iter()
                .zip(owned)
                .filter(|(_, o)| !o)
                .map(|(n, _)| n.clone())
                .collect(),
        ))
    }

    async fn check_items_ownership(
        &self,
        eth_address: &str,
        urns: &[String],
        timestamp: Timestamp,
    ) -> Result<PermissionResult, ValidatorError> {
        if urns.is_empty() {
            return Ok(PermissionResult::ok());
        }
        let owned = self.access.items(eth_address, urns, timestamp).await?;
        Ok(PermissionResult::from_failing(
            urns.iter()
                .zip(owned)
                .filter(|(_, o)| !o)
                .map(|(u, _)| u.clone())
                .collect(),
        ))
    }

    async fn check_collection_access(
        &self,
        eth_address: &str,
        contract_address: &str,
        item_id: &str,
        deployment: &Deployment<'_>,
        timestamp: Timestamp,
        layer: BlockchainLayer,
    ) -> Result<bool, ValidatorError> {
        // L1 collections are deployed by the Decentraland address only.
        if layer == BlockchainLayer::L1 {
            return Ok(false);
        }
        let hashes = super::item_hash::deployment_hashes(deployment)
            .map(Vec::from)
            .unwrap_or_else(|| vec![String::new()]);
        self.access
            .collection_item(eth_address, contract_address, item_id, &hashes, timestamp)
            .await
    }

    async fn check_third_party_access(
        &self,
        asset_urn: &str,
        entity: &Entity,
        _deployment: &Deployment<'_>,
        timestamp: Timestamp,
    ) -> Result<bool, ValidatorError> {
        let Some(metadata) = &entity.metadata else {
            return Ok(false);
        };
        let tp_props: super::third_party::ThirdPartyProps =
            match serde_json::from_value(metadata.clone()) {
                Ok(p) => p,
                Err(e) => {
                    warn!(asset_urn, error = %e, "could not parse third-party metadata");
                    return Ok(false);
                }
            };
        let Some(tp_id) = super::third_party::get_third_party_id(asset_urn) else {
            warn!(asset_urn, "could not derive third-party id from urn");
            return Ok(false);
        };
        let proof = &tp_props.merkle_proof;
        let Some(siblings) = proof
            .proof
            .iter()
            .map(|p| super::merkle::decode_hash32(p))
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(false);
        };
        let root = super::merkle::generate_root(proof.index, &proof.entity_hash, &siblings);
        self.access.third_party_root(&tp_id, root, timestamp).await
    }

    fn is_address_owned_by_decentraland(&self, address: &str) -> bool {
        let lower = address.to_lowercase();
        lower == DECENTRALAND_ADDRESS
            || self
                .additional_dcl_address
                .as_deref()
                .is_some_and(|a| a.to_lowercase() == lower)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urn_keys_follow_the_stored_spelling() {
        assert_eq!(
            urn_key("urn:decentraland:MAINNET:collections-v1:0xABC:Hat"),
            "urn:decentraland:ethereum:collections-v1:0xabc:hat"
        );
    }
}
