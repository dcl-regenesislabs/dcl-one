//! The creator setup calls the relay's network gas-price ceiling does not hold
//! back: publishing a collection through the chain's CollectionManager with its
//! CollectionFactoryV3, approving that CollectionManager to spend the creator's
//! MANA, and granting or revoking the CollectionStore minter permission on a collection.
//! Each is recognized from the signed inner call alone, decoded strictly; any
//! other call, or one that does not decode, keeps the ceiling. Nothing else is
//! relaxed: signature, allowlist, quota, simulation and the direct signer's
//! fee cap (`RELAYER_MAX_FEE_PER_GAS_WEI`) still apply.

use alloy_primitives::{Address, address};
use alloy_sol_types::{SolCall, sol};

use crate::credits::publication::createCollectionCall;
use crate::policy_entry::manager_routes;
use crate::types::ChainId;

sol! {
    function approve(address spender, uint256 value);
    function setMinters(address[] _minters, bool[] _values);
}

/// A creator setup call ([`setup_call`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CreatorSetup {
    /// `CollectionManager.createCollection` through the CollectionFactoryV3.
    CreateCollection,
    /// `MANA.approve` of the CollectionManager.
    ApproveManager,
    /// `setMinters([CollectionStore], [active])`, on a target that must still
    /// be proven a collection ([`CreatorSetup::needs_collection`]).
    StoreMinter,
}

impl CreatorSetup {
    pub(super) fn needs_collection(self) -> bool {
        self == Self::StoreMinter
    }
}

/// The CollectionFactoryV3 a `createCollection` must name (as the builder's
/// `Network` and `decentraland-transactions` record it).
fn collection_factory_v3(chain_id: ChainId) -> Option<Address> {
    match chain_id {
        ChainId::POLYGON => Some(address!("0x3195e88ae10704b359764cb38e429d24f1c2f781")),
        ChainId::AMOY => Some(address!("0x802de0c509add2ee29de24de7225daaff4741c43")),
        _ => None,
    }
}

/// The setup call `inner`, the signed call of a meta-transaction to
/// `contract`, is on `chain_id`; `None` for anything else.
pub(super) fn setup_call(chain_id: u64, contract: Address, inner: &[u8]) -> Option<CreatorSetup> {
    let chain_id = ChainId(chain_id);
    let routes = manager_routes(chain_id)?;
    let selector: [u8; 4] = inner.get(..4)?.try_into().ok()?;
    if contract == routes.collection_manager && selector == createCollectionCall::SELECTOR {
        let call = createCollectionCall::abi_decode_validate(inner).ok()?;
        return (Some(call.factory) == collection_factory_v3(chain_id))
            .then_some(CreatorSetup::CreateCollection);
    }
    if contract == routes.mana && selector == approveCall::SELECTOR {
        let call = approveCall::abi_decode_validate(inner).ok()?;
        return (call.spender == routes.collection_manager).then_some(CreatorSetup::ApproveManager);
    }
    if selector == setMintersCall::SELECTOR {
        let call = setMintersCall::abi_decode_validate(inner).ok()?;
        return (call._minters == [routes.collection_store] && call._values.len() == 1)
            .then_some(CreatorSetup::StoreMinter);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_primitives::{B256, U256};

    const POLYGON: u64 = 137;
    const MANAGER: Address = address!("0x9d32aac179153a991e832550d9f96441ea27763a");
    const MANA: Address = address!("0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4");
    const STORE: Address = address!("0x214ffc0f0103735728dc66b61a22e4f163e275ae");
    const FACTORY: Address = address!("0x3195e88ae10704b359764cb38e429d24f1c2f781");
    const OTHER: Address = address!("0x00000000000000000000000000000000000b0b00");

    fn create(factory: Address) -> Vec<u8> {
        createCollectionCall {
            forwarder: OTHER,
            factory,
            salt: B256::ZERO,
            name: "name".into(),
            symbol: "SYM".into(),
            baseURI: "https://example.com/".into(),
            creator: OTHER,
            items: vec![],
        }
        .abi_encode()
    }

    fn approve(spender: Address) -> Vec<u8> {
        approveCall {
            spender,
            value: U256::MAX,
        }
        .abi_encode()
    }

    fn minters(minters: Vec<Address>, values: Vec<bool>) -> Vec<u8> {
        setMintersCall {
            _minters: minters,
            _values: values,
        }
        .abi_encode()
    }

    #[test]
    fn only_genuine_creator_setup_calls_are_recognized() {
        assert_eq!(
            setup_call(POLYGON, MANAGER, &create(FACTORY)),
            Some(CreatorSetup::CreateCollection)
        );
        assert_eq!(
            setup_call(POLYGON, MANAGER, &create(OTHER)),
            None,
            "other factory"
        );
        assert_eq!(
            setup_call(POLYGON, OTHER, &create(FACTORY)),
            None,
            "not the manager"
        );
        assert_eq!(
            setup_call(POLYGON, MANA, &approve(MANAGER)),
            Some(CreatorSetup::ApproveManager)
        );
        assert_eq!(
            setup_call(POLYGON, MANA, &approve(OTHER)),
            None,
            "other spender"
        );
        assert_eq!(
            setup_call(POLYGON, OTHER, &approve(MANAGER)),
            None,
            "not MANA"
        );
        assert_eq!(
            setup_call(POLYGON, OTHER, &minters(vec![STORE], vec![true])),
            Some(CreatorSetup::StoreMinter)
        );
        assert_eq!(
            setup_call(POLYGON, OTHER, &minters(vec![STORE], vec![false])),
            Some(CreatorSetup::StoreMinter),
            "revoking the configured store remains a creator setup call"
        );
        for (who, values) in [
            (vec![STORE, OTHER], vec![true, true]),
            (vec![OTHER, STORE], vec![true, true]),
            (vec![STORE], vec![true, true]),
            (vec![], vec![]),
        ] {
            assert_eq!(setup_call(POLYGON, OTHER, &minters(who, values)), None);
        }
        assert_eq!(
            setup_call(80_002, MANAGER, &create(FACTORY)),
            None,
            "another chain's manager"
        );
        assert_eq!(
            setup_call(1, MANA, &approve(MANAGER)),
            None,
            "uncovered chain"
        );
        let mut truncated = create(FACTORY);
        truncated.truncate(truncated.len() - 1);
        assert_eq!(setup_call(POLYGON, MANAGER, &truncated), None);
        assert_eq!(setup_call(POLYGON, MANAGER, &[]), None);
    }
}
