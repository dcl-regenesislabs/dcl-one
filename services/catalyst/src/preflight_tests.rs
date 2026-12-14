//! `serve` refuses world writes without the DCL NAME reader, and a mirror's
//! user writes without a score API, before it opens the database; `index`
//! keeps only the shared posture refusals.

use std::collections::HashMap;

use catalyst::config::Config;

fn parsed(pairs: &[(&str, &str)]) -> (Config, HashMap<String, String>) {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    (Config::parse_env_for_tests(map.clone()).unwrap(), map)
}

fn run(pairs: &[(&str, &str)]) -> anyhow::Result<()> {
    let (config, map) = parsed(pairs);
    crate::serve_preflight(&config, &|key: &str| map.get(key).cloned())
}

const DB: (&str, &str) = ("DATABASE_URL", "postgres:///catalyst");
const WRITES: (&str, &str) = ("WORLDS_WRITES_ENABLED", "true");

#[test]
fn serve_refuses_world_writes_without_the_names_reader() {
    let err = run(&[DB, WRITES]).unwrap_err().to_string();
    assert!(err.contains("MARKETPLACE_SUBGRAPH_URL"), "{err}");
}

#[test]
fn serve_starts_with_the_reader_or_without_chain_access() {
    let reader = (
        "MARKETPLACE_SUBGRAPH_URL",
        "https://reader.example/subgraph",
    );
    let skip = ("IGNORE_BLOCKCHAIN_ACCESS_CHECKS", "true");
    let standalone = ("SERVE_STANDALONE", "true");
    for pairs in [
        &[DB, standalone][..],
        &[DB, standalone, WRITES, reader][..],
        &[DB, standalone, WRITES, skip][..],
    ] {
        run(pairs).unwrap_or_else(|e| panic!("{pairs:?}: {e}"));
    }
}

#[test]
fn serve_keeps_the_shared_posture_refusals() {
    let err = run(&[DB, ("NODE_POSTURE", "island"), ("SYNC_ENABLED", "true")])
        .unwrap_err()
        .to_string();
    assert!(err.contains("SYNC_ENABLED=true"), "{err}");
}

/// A single brokerless process, so the messaging check has nothing to refuse.
const STANDALONE: (&str, &str) = ("SERVE_STANDALONE", "true");

/// The environment a mirror process parses: the pairs, then the posture's
/// expansion for the keys they leave unset.
fn run_mirror(pairs: &[(&str, &str)]) -> anyhow::Result<()> {
    let map: HashMap<String, String> = [DB, STANDALONE, ("NODE_POSTURE", "mirror")]
        .iter()
        .chain(pairs)
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let lookup = |key: &str| map.get(key).cloned();
    let mut all = map.clone();
    if let Some((_, vars)) = catalyst_config::posture::resolve(&lookup).unwrap() {
        all.extend(vars.into_iter().map(|(k, v)| (k.to_string(), v)));
    }
    let config = Config::parse_env_for_tests(all).unwrap();
    crate::serve_preflight(&config, &lookup)
}

#[test]
fn serve_refuses_a_mirror_taking_user_writes_without_a_score_api() {
    let writes = ("DATA_WRITES_ENABLED", "true");
    let blank = ("SNAPSHOT_SCORE_URL", "");
    run_mirror(&[]).unwrap();
    run_mirror(&[writes]).unwrap();
    run_mirror(&[blank]).unwrap();
    let err = run_mirror(&[writes, blank]).unwrap_err().to_string();
    assert!(err.contains("SNAPSHOT_SCORE_URL is empty"), "{err}");
    // Off the mirror posture the same pair starts, with the warning.
    let off_mirror = [DB, STANDALONE, writes, blank];
    run(&off_mirror).unwrap();
    let warning = catalyst_config::posture::unscored_votes(&parsed(&off_mirror).0);
    assert!(matches!(warning, Ok(Some(_))), "{warning:?}");
}
