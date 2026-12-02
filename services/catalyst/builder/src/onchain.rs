//! Whether the node reads both collections subgraphs (`marketplace::graph`,
//! the ONE guarded client with its retry ladder and body cap).

use crate::chain_index::ChainIndex;

/// The two collections subgraphs a reader of the curation queue needs.
const READERS: [fn(&ChainIndex) -> Option<&str>; 2] = [
    |s| s.settings.eth_collections_subgraph_url.as_deref(),
    |s| s.settings.matic_collections_subgraph_url.as_deref(),
];

/// Whether `market` reads both collections subgraphs. The curation queue
/// merges both networks' rows, so a node with one reader (an operator
/// blanked the other URL) would answer the other network's rows as missing:
/// it answers no queue at all instead.
pub fn configured(market: Option<&ChainIndex>) -> bool {
    market.is_some_and(|m| READERS.iter().all(|url_of| url_of(m).is_some()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_curation_queue_needs_both_collections_readers() {
        let market = crate::tests::support::market_without_db(
            crate::chain_index::IndexSettings::for_tests(),
        );
        assert!(!configured(Some(&market)));
        assert!(!configured(None));
        for (eth, matic) in [(true, false), (false, true)] {
            let one = crate::tests::support::market_without_db(crate::chain_index::IndexSettings {
                eth_collections_subgraph_url: eth.then(|| "https://eth.invalid".to_string()),
                matic_collections_subgraph_url: matic.then(|| "https://matic.invalid".to_string()),
                ..crate::chain_index::IndexSettings::for_tests()
            });
            assert!(
                !configured(Some(&one)),
                "one reader of two: eth {eth}, matic {matic}"
            );
        }
        let both = crate::tests::support::market_without_db(crate::chain_index::IndexSettings {
            eth_collections_subgraph_url: Some("https://eth.invalid".to_string()),
            matic_collections_subgraph_url: Some("https://matic.invalid".to_string()),
            ..crate::chain_index::IndexSettings::for_tests()
        });
        assert!(configured(Some(&both)));
    }
}
