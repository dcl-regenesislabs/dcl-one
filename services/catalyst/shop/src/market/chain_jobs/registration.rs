//! One enabled job has two consumers. Monitoring needs its identity even
//! without a source. Execution needs a source and a fresh instance per lease.

use std::sync::Arc;

use super::{ChainIndex, Gate};
use crate::jobs::PeriodicCfg;

pub type Factory = Arc<dyn Fn() -> Arc<dyn ChainIndex> + Send + Sync>;

pub(super) struct Registration {
    pub job: &'static str,
    pub url: Option<String>,
    pub make: Factory,
    pub gate: Option<Gate>,
    pub cfg: PeriodicCfg,
}

impl Registration {
    pub fn expected(self) -> (Arc<dyn ChainIndex>, Option<String>) {
        ((self.make)(), self.url)
    }

    /// Resolve the lease name only when the job can run. Keep the factory
    /// dormant until the supervisor acquires that lease.
    pub fn bind(self, lease_name: impl FnOnce(&str) -> String) -> Option<Runnable> {
        Some(Runnable {
            url: self.url?,
            lease: lease_name(self.job),
            make: self.make,
            gate: self.gate,
            cfg: self.cfg,
        })
    }
}

/// An enabled job bound to a source and a lease.
pub struct Runnable {
    pub lease: String,
    pub url: String,
    pub cfg: PeriodicCfg,
    pub make: Factory,
    /// Checked at the start of every attempt.
    pub gate: Option<Gate>,
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::*;

    #[test]
    fn binding_defers_construction_and_keeps_a_fresh_instance_per_acquisition() {
        let count = Arc::new(AtomicUsize::new(0));
        let register = |url: Option<String>| {
            let count = count.clone();
            Registration {
                job: "example",
                url,
                make: Arc::new(move || {
                    count.fetch_add(1, Ordering::SeqCst);
                    Arc::new(crate::market::committee_index::POLYGON)
                }),
                gate: None,
                cfg: PeriodicCfg::every(Duration::from_secs(20)),
            }
        };

        assert!(
            register(None)
                .bind(|_| panic!("missing endpoint"))
                .is_none()
        );
        let job = register(Some("https://rpc.example/".into()))
            .bind(|name| format!("{name}-lease"))
            .unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert_eq!(job.lease, "example-lease");
        assert_eq!(job.cfg.interval, Duration::from_secs(20));
        let a = (job.make)();
        let b = (job.make)();
        assert!(!Arc::ptr_eq(&a, &b));
        assert_eq!(count.load(Ordering::SeqCst), 2);
        assert!(register(None).expected().1.is_none());
        assert_eq!(count.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn monitoring_keeps_missing_sources_and_execution_only_binds_configured_jobs() {
        use crate::market::Settings;
        use crate::market::chain_jobs::{expected_cursors, projections};
        use crate::market::chain_walk::{ChainNet, INDEXER_NFT, INDEXER_THIRD_PARTY_REGISTRY};
        use crate::market::listings::RpcEndpoints;
        use crate::market::tests::support::state_without_db_settings;

        let mut settings = Settings::for_tests();
        settings.market.indexes.committee_enabled = true;
        settings.market.indexes.third_party_registry_enabled = true;
        settings.market.indexes.nft_enabled = true;
        settings.eth_rpc_url = None;
        settings.polygon_rpc_url = None;
        settings.market.trade_rpc_urls =
            RpcEndpoints::from_env(Some("11155111=https://sepolia.example/"));
        let state = state_without_db_settings(settings);
        let expected = |net| {
            expected_cursors(&state, net, Some(true))
                .into_iter()
                .map(|(index, url)| (index.indexer(), url))
                .collect::<Vec<_>>()
        };

        // Committee is enabled by default but has no cursor without its RPC.
        assert_eq!(
            expected(ChainNet::Matic),
            [(INDEXER_NFT, None), (INDEXER_THIRD_PARTY_REGISTRY, None)]
        );
        assert!(projections(&state, ChainNet::Matic, Some(true)).is_empty());

        // A separate Sepolia source cannot supply either mainnet cursor.
        assert_eq!(
            expected(ChainNet::Ethereum),
            [
                (INDEXER_NFT, None),
                ("rentals", None),
                ("rentals_sepolia", Some("https://sepolia.example/".into())),
            ]
        );
        let bound = projections(&state, ChainNet::Ethereum, Some(true));
        assert_eq!(bound.len(), 1);
        assert_eq!(bound[0].lease, "rentals-index-sepolia-ethereum");
        assert_eq!((bound[0].make)().chain_id(), 11_155_111);
        assert!(projections(&state, ChainNet::Ethereum, Some(false)).is_empty());
    }
}
