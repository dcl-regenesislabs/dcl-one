use std::collections::HashMap;

use super::*;

fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn lookup(map: &HashMap<String, String>) -> impl Fn(&str) -> Option<String> + '_ {
    |key| map.get(key).cloned()
}

fn expanded(posture: Posture, pairs: &[(&str, &str)]) -> HashMap<&'static str, String> {
    let map = env(pairs);
    expand(posture, &lookup(&map)).into_iter().collect()
}

/// The config a process would parse: the explicit pairs, then the
/// posture's expansion for the keys they leave unset.
fn parsed(pairs: &[(&str, &str)]) -> Config {
    parsed_with_flags(pairs, &[])
}

fn parsed_with_flags(pairs: &[(&str, &str)], flags: &[&str]) -> Config {
    let map = env(pairs);
    let mut all = map.clone();
    if let Some((_, vars)) = resolve(&lookup(&map)).unwrap() {
        for (k, v) in vars {
            all.insert(k.to_string(), v);
        }
    }
    Config::parse_env_with_flags_for_tests(all, flags).unwrap()
}

#[test]
fn translation_requires_explicit_settings_under_every_posture() {
    let db = ("DATABASE_URL", "postgres:///catalyst");
    for pairs in [
        vec![db],
        vec![db, (ENV, "mirror")],
        vec![db, (ENV, "island")],
        vec![db, (ENV, "journey")],
    ] {
        let config = parsed(&pairs).social;
        assert!(config.translate_backend.is_empty(), "{pairs:?}");
        assert!(config.translate_backend_url.is_empty(), "{pairs:?}");
    }
}

#[test]
fn translation_explicit_settings_override_posture_defaults() {
    for posture in Posture::ALL {
        for (backend, url) in [
            ("http", "https://translate.example.org"),
            ("", "https://translate.example.org"),
            ("disabled", "https://translate.example.org"),
            ("disabled", ""),
            ("", ""),
        ] {
            let config = parsed(&[
                ("DATABASE_URL", "postgres:///catalyst"),
                (ENV, posture.name()),
                ("TRANSLATE_BACKEND", backend),
                ("TRANSLATE_BACKEND_URL", url),
            ])
            .social;
            assert_eq!(config.translate_backend, backend);
            assert_eq!(config.translate_backend_url, url);
        }
    }
}

#[test]
fn worlds_mirror_filters_are_opt_in() {
    let db = ("DATABASE_URL", "postgres:///catalyst");
    let defaults = parsed(&[db, (ENV, "mirror")]).worlds_content;
    assert!(defaults.worlds_content_mirror_scheduled_names.is_empty());
    assert!(!defaults.worlds_content_mirror_public_only);
    let configured = parsed(&[
        db,
        (ENV, "mirror"),
        (
            "WORLDS_CONTENT_MIRROR_SCHEDULED_NAMES",
            "a.dcl.eth,b.dcl.eth",
        ),
        ("WORLDS_CONTENT_MIRROR_PUBLIC_ONLY", "true"),
    ])
    .worlds_content;
    assert_eq!(
        configured.worlds_content_mirror_scheduled_names,
        "a.dcl.eth,b.dcl.eth"
    );
    assert!(configured.worlds_content_mirror_public_only);
}

/// The posture expands from the environment before the arguments are
/// parsed. A command-line override that hands a network back to the mirror
/// after the posture took it as owned (its mirror left off; on mainnet its
/// source stays set for the catalogue's fallback) would leave that catalogue with
/// no writer: refused, naming the way out. The same hand-back in the
/// environment keeps the mirror, as does passing the mirror switch with it,
/// the effective source being set already.
#[test]
fn a_cli_hand_back_without_its_mirror_is_refused() {
    let env_pairs = [(ENV, "mirror"), ("DATABASE_URL", "postgres:///catalyst")];
    for (flag, ownership, index_enabled) in [
        ("--marketplace-collections-index-owns=matic", "matic", true),
        ("--marketplace-collections-index-owns=", "", true),
        (
            "--marketplace-collections-index-enabled=false",
            "matic,ethereum",
            false,
        ),
    ] {
        let config = parsed_with_flags(&env_pairs, &[flag]);
        let market = &config.marketplace;
        assert_eq!(
            market.marketplace_collections_index_owns, ownership,
            "{flag}"
        );
        assert_eq!(
            market.marketplace_collections_index_enabled, index_enabled,
            "{flag}"
        );
        assert!(!market.marketplace_mirrors_enabled, "{flag}");
        let error = check(&config, &lookup(&env(&env_pairs)))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("nothing would fill its catalogue"),
            "{flag}: {error}"
        );
        assert!(
            error.contains("ETH_COLLECTIONS_SUBGRAPH_URL"),
            "{flag}: {error}"
        );
        let config = parsed_with_flags(
            &env_pairs,
            &[
                flag,
                "--marketplace-mirrors-enabled=true",
                "--eth-collections-subgraph-url=https://subgraph.decentraland.org/collections-ethereum-mainnet",
                "--matic-collections-subgraph-url=https://subgraph.decentraland.org/collections-matic-mainnet",
            ],
        );
        check(&config, &lookup(&env(&env_pairs))).unwrap();
        // The mirror switch alone is enough: the effective sources are set.
        let config = parsed_with_flags(&env_pairs, &[flag, "--marketplace-mirrors-enabled=true"]);
        check(&config, &lookup(&env(&env_pairs))).unwrap();
    }
    for owns in ["matic", ""] {
        let pairs = [
            (ENV, "mirror"),
            ("DATABASE_URL", "postgres:///catalyst"),
            ("MARKETPLACE_COLLECTIONS_INDEX_OWNS", owns),
        ];
        let config = parsed(&pairs);
        assert!(config.marketplace.marketplace_mirrors_enabled, "{owns:?}");
        assert!(
            Config::non_empty(&config.market_upstreams.eth_collections_subgraph_url).is_some(),
            "{owns:?}"
        );
        check(&config, &lookup(&env(&pairs))).unwrap();
    }
}

#[test]
fn a_bounded_mainnet_walk_retains_its_mirror() {
    for (chain, owned, mirrored_url, owned_url) in [
        (
            "MATIC",
            "ethereum",
            "MATIC_COLLECTIONS_SUBGRAPH_URL",
            "ETH_COLLECTIONS_SUBGRAPH_URL",
        ),
        (
            "ETHEREUM",
            "matic",
            "ETH_COLLECTIONS_SUBGRAPH_URL",
            "MATIC_COLLECTIONS_SUBGRAPH_URL",
        ),
    ] {
        for bound in ["START", "STOP"] {
            let key = format!("MARKETPLACE_INDEX_{bound}_BLOCK_{chain}");
            let values = [
                (ENV, "mirror"),
                ("DATABASE_URL", "postgres:///catalyst"),
                (key.as_str(), "26000000"),
            ];
            let vars = expanded(Posture::Mirror, &values);
            assert_eq!(vars["MARKETPLACE_COLLECTIONS_INDEX_OWNS"], owned, "{key}");
            assert_eq!(vars["MARKETPLACE_MIRRORS_ENABLED"], "true", "{key}");
            assert!(
                vars.contains_key(mirrored_url),
                "the bounded network keeps its mirror's source ({key})"
            );
            assert!(
                vars.contains_key(owned_url),
                "the owned one keeps its own for the catalogue's fallback ({key})"
            );
            check(&parsed(&values), &lookup(&env(&values))).unwrap();
            // Both networks listed explicitly: the bounded one still keeps its
            // mirror and source, so the posture's own defaults start.
            let explicit = [
                (ENV, "mirror"),
                ("DATABASE_URL", "postgres:///catalyst"),
                ("MARKETPLACE_COLLECTIONS_INDEX_OWNS", "matic,ethereum"),
                (key.as_str(), "26000000"),
            ];
            let vars = expanded(Posture::Mirror, &explicit);
            assert_eq!(
                vars["MARKETPLACE_MIRRORS_ENABLED"], "true",
                "explicit {key}"
            );
            assert!(vars.contains_key(mirrored_url), "explicit {key}");
            assert!(vars.contains_key(owned_url), "explicit {key}");
            check(&parsed(&explicit), &lookup(&env(&explicit))).unwrap();
        }
    }
}

#[test]
fn a_parsed_replay_bound_with_ownership_and_no_mirror_is_refused() {
    let values = [
        (ENV, "mirror"),
        ("DATABASE_URL", "postgres:///catalyst"),
        ("MARKETPLACE_MIRRORS_ENABLED", "false"),
    ];
    let flag = "--marketplace-index-stop-block-matic=16000000";
    let config = parsed_with_flags(&values, &[flag]);
    let error = check(&config, &lookup(&env(&values))).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("MARKETPLACE_INDEX_STOP_BLOCK_MATIC"),
        "{error}"
    );
    assert!(
        error
            .to_string()
            .contains("MARKETPLACE_COLLECTIONS_INDEX_OWNS"),
        "{error}"
    );
}

/// On mainnet the collections index owns both networks by default, so the
/// mirror posture runs no mirror, but it keeps both collections subgraphs
/// for the lambdas catalogue's fallback. A network handed back to
/// the mirror (in the environment) gets the mirror too, as does a disabled
/// projection. A testnet chain pair reads its own subgraphs and mirrors them.
#[test]
fn the_mirror_sources_follow_the_catalogue_chain_pair() {
    const ETH_MAIN: &str = "https://subgraph.decentraland.org/collections-ethereum-mainnet";
    const MATIC_MAIN: &str = "https://subgraph.decentraland.org/collections-matic-mainnet";
    let main = expanded(Posture::Mirror, &[]);
    assert_eq!(main["MARKETPLACE_COLLECTIONS_INDEX_OWNS"], "matic,ethereum");
    assert_eq!(main["MARKETPLACE_MIRRORS_ENABLED"], "false");
    assert_eq!(main["ETH_COLLECTIONS_SUBGRAPH_URL"], ETH_MAIN);
    assert_eq!(main["MATIC_COLLECTIONS_SUBGRAPH_URL"], MATIC_MAIN);
    let pairs = [(ENV, "mirror"), ("DATABASE_URL", "postgres:///catalyst")];
    check(&parsed(&pairs), &lookup(&env(&pairs))).unwrap();

    let hand_back = expanded(
        Posture::Mirror,
        &[("MARKETPLACE_COLLECTIONS_INDEX_OWNS", "")],
    );
    assert_eq!(hand_back["MARKETPLACE_MIRRORS_ENABLED"], "true");
    assert_eq!(hand_back["ETH_COLLECTIONS_SUBGRAPH_URL"], ETH_MAIN);
    assert_eq!(hand_back["MATIC_COLLECTIONS_SUBGRAPH_URL"], MATIC_MAIN);
    let partial = expanded(
        Posture::Mirror,
        &[("MARKETPLACE_COLLECTIONS_INDEX_OWNS", " polygon ")],
    );
    assert_eq!(partial["MARKETPLACE_MIRRORS_ENABLED"], "true");
    assert_eq!(partial["ETH_COLLECTIONS_SUBGRAPH_URL"], ETH_MAIN);
    assert_eq!(partial["MATIC_COLLECTIONS_SUBGRAPH_URL"], MATIC_MAIN);
    let disabled = expanded(
        Posture::Mirror,
        &[("MARKETPLACE_COLLECTIONS_INDEX_ENABLED", "false")],
    );
    assert_eq!(disabled["MARKETPLACE_COLLECTIONS_INDEX_OWNS"], "");
    assert_eq!(disabled["MARKETPLACE_MIRRORS_ENABLED"], "true");
    assert_eq!(disabled["ETH_COLLECTIONS_SUBGRAPH_URL"], ETH_MAIN);
    assert_eq!(disabled["MATIC_COLLECTIONS_SUBGRAPH_URL"], MATIC_MAIN);

    // An explicit value wins: the fallback turned back on.
    let fallback = expanded(
        Posture::Mirror,
        &[
            ("MATIC_COLLECTIONS_SUBGRAPH_URL", MATIC_MAIN),
            ("MARKETPLACE_MIRRORS_ENABLED", "true"),
        ],
    );
    assert!(!fallback.contains_key("MATIC_COLLECTIONS_SUBGRAPH_URL"));
    assert!(!fallback.contains_key("MARKETPLACE_MIRRORS_ENABLED"));

    for posture in [Posture::Island, Posture::Journey] {
        let local = expanded(posture, &[]);
        assert_eq!(local["MARKETPLACE_COLLECTIONS_INDEX_OWNS"], "");
        assert_eq!(local["MARKETPLACE_MIRRORS_ENABLED"], "false");
    }
    let cfg = expanded(
        Posture::Mirror,
        &[
            ("MARKETPLACE_INDEX_CHAIN_ID_ETHEREUM", "11155111"),
            ("MARKETPLACE_INDEX_CHAIN_ID_MATIC", "80002"),
        ],
    );
    assert_eq!(cfg["MARKETPLACE_COLLECTIONS_INDEX_OWNS"], "");
    assert_eq!(cfg["MARKETPLACE_MIRRORS_ENABLED"], "true");
    assert_eq!(
        cfg["ETH_COLLECTIONS_SUBGRAPH_URL"],
        "https://subgraph.decentraland.org/collections-ethereum-sepolia"
    );
    assert_eq!(
        cfg["MATIC_COLLECTIONS_SUBGRAPH_URL"],
        "https://subgraph.decentraland.org/collections-matic-amoy"
    );
    let unknown = expanded(Posture::Mirror, &[("ETH_NETWORK", "goerli")]);
    assert_eq!(
        unknown["MARKETPLACE_COLLECTIONS_INDEX_OWNS"], "matic,ethereum",
        "only sepolia takes the testnet pair: an unknown ETH_NETWORK walks the mainnet chains \
         index_chain_ids resolves it to"
    );
    assert_eq!(unknown["ETH_COLLECTIONS_SUBGRAPH_URL"], ETH_MAIN);
    assert_eq!(unknown["MATIC_COLLECTIONS_SUBGRAPH_URL"], MATIC_MAIN);
}

/// The startup line names each mainnet subgraph fallback still on and why:
/// both collections subgraphs for the catalogue's fallback by default,
/// the mirror's for a network handed back, and "set explicitly" for anything
/// the posture would leave off. Off mainnet there is no such line.
#[test]
fn the_startup_line_names_each_subgraph_fallback_and_why() {
    let line = |pairs: &[(&str, &str)]| {
        let mut all = vec![(ENV, "mirror"), ("DATABASE_URL", "postgres:///catalyst")];
        all.extend_from_slice(pairs);
        subgraph_fallbacks_line(&parsed(&all))
    };
    let default = line(&[]).unwrap();
    for key in [
        "ETH_COLLECTIONS_SUBGRAPH_URL",
        "MATIC_COLLECTIONS_SUBGRAPH_URL",
    ] {
        assert!(
            default.contains(&format!("{key} ({CATALOGUE_FALLBACK_READS})")),
            "{default}"
        );
    }
    assert!(!default.contains("MARKETPLACE_SUBGRAPH_URL"), "{default}");
    assert!(
        !default.contains("MARKETPLACE_MIRRORS_ENABLED"),
        "{default}"
    );
    let handed = line(&[("MARKETPLACE_COLLECTIONS_INDEX_OWNS", "matic")]).unwrap();
    assert!(
        handed.contains(
            "ETH_COLLECTIONS_SUBGRAPH_URL (the collections mirror fills the ethereum catalogue)"
        ),
        "{handed}"
    );
    assert!(
        handed.contains(&format!(
            "MATIC_COLLECTIONS_SUBGRAPH_URL ({CATALOGUE_FALLBACK_READS})"
        )),
        "{handed}"
    );
    let inherited = line(&[
        (
            "MARKETPLACE_SUBGRAPH_URL",
            "https://subgraph.decentraland.org/marketplace",
        ),
        ("MARKETPLACE_MIRRORS_ENABLED", "true"),
        (
            "MATIC_COLLECTIONS_SUBGRAPH_URL",
            "https://subgraph.decentraland.org/collections-matic-mainnet",
        ),
    ])
    .unwrap();
    for named in [
        "MARKETPLACE_SUBGRAPH_URL (set explicitly (environment or arguments))",
        "MARKETPLACE_MIRRORS_ENABLED (set explicitly (environment or arguments)",
    ] {
        assert!(inherited.contains(named), "{inherited}");
    }
    // A read-only node: Ethereum handed back, its mirror off here.
    let reader = line(&[
        ("MARKETPLACE_COLLECTIONS_INDEX_OWNS", "matic"),
        ("MARKETPLACE_MIRRORS_ENABLED", "false"),
    ])
    .unwrap();
    assert!(
        reader.contains(
            "ETH_COLLECTIONS_SUBGRAPH_URL (the collections index leaves the ethereum catalogue to a \
             mirror, which is off on this node (MARKETPLACE_MIRRORS_ENABLED=false))"
        ),
        "{reader}"
    );
    assert!(!reader.contains("the collections mirror fills"), "{reader}");
    let registry = line(&[(
        "THIRD_PARTY_REGISTRY_L2_SUBGRAPH_URL",
        "https://subgraph.decentraland.org/tpr-matic-mainnet",
    )])
    .unwrap();
    assert!(
        registry.contains(
            "THIRD_PARTY_REGISTRY_L2_SUBGRAPH_URL (set explicitly (environment or arguments))"
        ),
        "{registry}"
    );
    // An explicitly owned network with a replay bound keeps its mirror.
    let bounded = line(&[
        ("MARKETPLACE_COLLECTIONS_INDEX_OWNS", "matic,ethereum"),
        ("MARKETPLACE_INDEX_START_BLOCK_ETHEREUM", "26000000"),
    ])
    .unwrap();
    assert!(
        bounded.contains(
            "ETH_COLLECTIONS_SUBGRAPH_URL (the collections mirror fills the ethereum catalogue)"
        ),
        "{bounded}"
    );
    // A mainnet node that projects no catalogue doesn't claim it reads its
    // own indexes.
    let island = subgraph_fallbacks_line(&parsed(&[
        (ENV, "island"),
        ("DATABASE_URL", "postgres:///catalyst"),
    ]))
    .unwrap();
    assert!(
        island.starts_with("mainnet subgraph fallbacks: none set;"),
        "{island}"
    );
    assert!(!island.contains("reads its own indexes"), "{island}");
    assert!(line(&[("ETH_NETWORK", "sepolia")]).is_none());
}

/// An explicit `MARKETPLACE_MIRRORS_ENABLED=true` on a mainnet node whose
/// index owns both networks wins over the posture and starts: the mirrors
/// skip the owned networks, and the startup line names the switch.
#[test]
fn explicit_mirrors_on_both_networks_owned_still_start() {
    let pairs = [
        (ENV, "mirror"),
        ("DATABASE_URL", "postgres:///catalyst"),
        ("MARKETPLACE_MIRRORS_ENABLED", "true"),
    ];
    let config = parsed(&pairs);
    assert!(config.marketplace.marketplace_mirrors_enabled);
    assert_eq!(
        config.marketplace.marketplace_collections_index_owns,
        "matic,ethereum"
    );
    check(&config, &lookup(&env(&pairs))).unwrap();
    let line = subgraph_fallbacks_line(&config).unwrap();
    assert!(
        line.contains("MARKETPLACE_MIRRORS_ENABLED (set explicitly (environment or arguments)"),
        "{line}"
    );
}

/// Island and journey refuse the mirrors switched on, although the mirror
/// posture now computes it.
#[test]
fn the_computed_mirrors_switch_is_still_a_follower() {
    assert!(followers().any(|key| key == "MARKETPLACE_MIRRORS_ENABLED"));
    for posture in ["island", "journey"] {
        let map = env(&[(ENV, posture), ("MARKETPLACE_MIRRORS_ENABLED", "true")]);
        let error = refuse_followers(Posture::parse(posture).unwrap(), &lookup(&map))
            .unwrap_err()
            .to_string();
        assert!(error.contains("MARKETPLACE_MIRRORS_ENABLED"), "{error}");
    }
}

#[test]
fn every_key_is_one_the_binary_reads_and_appears_once() {
    let known = Config::env_names_for_tests();
    let mut seen = std::collections::HashSet::new();
    for key in keys() {
        assert!(known.contains(key), "{key} is not a serve variable");
        assert!(seen.insert(key), "{key} appears twice");
    }
}

#[test]
fn unknown_or_absent_posture() {
    let map = env(&[]);
    assert!(resolve(&lookup(&map)).unwrap().is_none());
    let map = env(&[(ENV, "archipelago")]);
    let err = resolve(&lookup(&map)).unwrap_err().to_string();
    assert!(err.contains("not one of mirror, island, journey"), "{err}");
}

#[test]
fn an_explicit_variable_or_its_file_wins_even_empty() {
    let got = expanded(
        Posture::Mirror,
        &[
            ("SYNC_ENABLED", "false"),
            ("OPENSEA_FALLBACK_URL", ""),
            ("TRADE_RPC_URLS_FILE", "/run/credentials/x"),
        ],
    );
    assert!(!got.contains_key("SYNC_ENABLED"));
    assert!(!got.contains_key("OPENSEA_FALLBACK_URL"));
    assert!(!got.contains_key("TRADE_RPC_URLS"));
    assert_eq!(got["EXPLORER_MIRRORS_ENABLED"], "true");
}

/// A testnet mirror reads the marketplace subgraph lamb2 defaults to; a
/// mainnet one reads LAND and DCL NAMEs from its own indexes, the subgraph a
/// settable fallback.
#[test]
fn a_mirror_reads_the_subgraphs_lamb2_defaults_to() {
    let testnet = expanded(Posture::Mirror, &[("ETH_NETWORK", "sepolia")]);
    assert_eq!(
        testnet["MARKETPLACE_SUBGRAPH_URL"].as_str(),
        "https://subgraph.decentraland.org/marketplace"
    );
    assert!(!expanded(Posture::Mirror, &[]).contains_key("MARKETPLACE_SUBGRAPH_URL"));
    // LAND rights read the land-authz index alone: no posture names the
    // land-manager subgraph (a value left in an environment is no Config
    // variable, so the process never reads it).
    for posture in [Posture::Mirror, Posture::Island, Posture::Journey] {
        assert!(
            !expanded(posture, &[]).contains_key("LAND_SUBGRAPH_URL"),
            "{posture:?}"
        );
    }
}

#[test]
fn badge_catalog_keeps_a_working_base_before_art_is_mounted() {
    for posture in Posture::ALL {
        let c = parsed(&[
            ("DATABASE_URL", "postgres:///catalyst"),
            (ENV, posture.name()),
            ("PUBLIC_URL", "https://node.example/"),
        ]);
        assert_eq!(
            c.badges_asset_base_url(),
            "https://assets-cdn.decentraland.org"
        );
    }
}

#[test]
fn every_posture_links_images_on_the_node() {
    for posture in Posture::ALL {
        let c = parsed(&[
            ("BADGES_ASSETS_DIR", "/shared/badge-art"),
            ("DATABASE_URL", "postgres:///catalyst"),
            (ENV, posture.name()),
            ("PUBLIC_URL", "https://node.example/"),
        ]);
        assert!(
            c.market_upstreams.profile_cdn_base_url.is_none(),
            "{posture:?}"
        );
        assert_eq!(
            c.community_thumbnail_base_url(),
            "https://node.example/social-api"
        );
        assert_eq!(
            c.badges_asset_base_url(),
            "https://node.example/badges/assets"
        );
        let urls = c.map_urls();
        assert_eq!(urls.parcel_view, "https://node.example/api/v1/minimap.png");
        assert_eq!(
            urls.estate_view,
            "https://node.example/api/v1/estatemap.png"
        );
        assert_eq!(urls.land_image_base, "https://node.example/api");
        if posture == Posture::Mirror {
            assert_eq!(
                c.social.profile_images_origin_url,
                "https://profile-images.decentraland.org"
            );
            assert_eq!(
                urls.satellite_base.as_deref(),
                Some("https://genesis.city/map/latest")
            );
        }
    }
}

#[test]
fn blank_community_cdn_keeps_the_public_node_prefix() {
    let c = parsed(&[
        ("DATABASE_URL", "postgres:///catalyst"),
        (ENV, "mirror"),
        ("PUBLIC_URL", "https://node.example/prefix/"),
        ("COMMUNITIES_CDN_URL", " "),
    ]);
    assert_eq!(
        c.community_thumbnail_base_url(),
        "https://node.example/prefix/social-api"
    );
}

#[test]
fn a_mirror_respects_explicit_image_hosts() {
    let c = parsed(&[
        ("DATABASE_URL", "postgres:///catalyst"),
        (ENV, "mirror"),
        ("PROFILE_CDN_BASE_URL", "https://faces.example"),
        ("COMMUNITIES_CDN_URL", "https://images.example/assets-cdn/"),
        ("MAP_PARCEL_VIEW_URL", "https://maps.example/parcel.png"),
        ("LAND_IMAGE_BASE_URL", "https://maps.example/land/"),
    ]);
    assert_eq!(
        c.market_upstreams.profile_cdn_base_url.as_deref(),
        Some("https://faces.example")
    );
    assert_eq!(
        c.community_thumbnail_base_url(),
        "https://images.example/assets-cdn"
    );
    assert_eq!(c.map_urls().parcel_view, "https://maps.example/parcel.png");
    assert_eq!(c.map_urls().land_image_base, "https://maps.example/land");
}

/// A mirror may not blank the readers that filter its profiles; an island
/// has none and serves the items as deployed.
#[test]
fn a_mirror_refuses_blank_profile_ownership_readers() {
    let db = ("DATABASE_URL", "postgres:///catalyst");
    let check_of = |pairs: &[(&str, &str)]| {
        let c = parsed(pairs);
        let map = env(pairs);
        check(&c, &lookup(&map))
    };
    check_of(&[db, (ENV, "mirror")]).unwrap();
    // On mainnet the names read the nft index the mirror walks: the
    // marketplace subgraph is no profile ownership source there.
    check_of(&[db, (ENV, "mirror"), ("MARKETPLACE_SUBGRAPH_URL", "")]).unwrap();
    // A Sepolia mirror also reads its local index. A non-walker needs the graph.
    let sepolia = ("ETH_NETWORK", "sepolia");
    check_of(&[db, (ENV, "mirror"), sepolia]).unwrap();
    check_of(&[
        db,
        (ENV, "mirror"),
        sepolia,
        ("MARKETPLACE_SUBGRAPH_URL", ""),
    ])
    .unwrap();
    let err = check_of(&[
        db,
        (ENV, "mirror"),
        sepolia,
        ("MARKETPLACE_NFT_INDEX_ENABLED", "false"),
        ("MARKETPLACE_SUBGRAPH_URL", ""),
    ])
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("MARKETPLACE_SUBGRAPH_URL is empty: unset it"),
        "{err}"
    );
    // A mirrored network needs a source URL. The native catalogue and a
    // catalogue another process fills can both serve without one.
    check_of(&[
        db,
        (ENV, "mirror"),
        ("ETH_COLLECTIONS_SUBGRAPH_URL", " "),
        ("MATIC_COLLECTIONS_SUBGRAPH_URL", ""),
    ])
    .unwrap();
    check_of(&[
        db,
        (ENV, "mirror"),
        ("MARKETPLACE_COLLECTIONS_INDEX_OWNS", "matic"),
        ("MATIC_COLLECTIONS_SUBGRAPH_URL", ""),
    ])
    .unwrap();
    for (key, blank) in [
        ("ETH_COLLECTIONS_SUBGRAPH_URL", " "),
        ("MATIC_COLLECTIONS_SUBGRAPH_URL", ""),
    ] {
        let err = check_of(&[
            db,
            (ENV, "mirror"),
            ("MARKETPLACE_COLLECTIONS_INDEX_OWNS", ""),
            (key, blank),
        ])
        .unwrap_err()
        .to_string();
        assert!(
            err.contains(&format!("{key} is empty")) && err.contains("never publishes"),
            "{err}"
        );
    }
    check_of(&[
        db,
        (ENV, "mirror"),
        ("ETH_COLLECTIONS_SUBGRAPH_URL", " "),
        ("MATIC_COLLECTIONS_SUBGRAPH_URL", ""),
        ("MARKETPLACE_COLLECTIONS_INDEX_OWNS", ""),
        ("MARKETPLACE_MIRRORS_ENABLED", "false"),
    ])
    .unwrap();
    let err = check_of(&[
        db,
        (ENV, "mirror"),
        ("MARKETPLACE_NFT_INDEX_ENABLED", "false"),
    ])
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("MARKETPLACE_NFT_INDEX_ENABLED is off"),
        "{err}"
    );
    let err = check_of(&[
        db,
        (ENV, "mirror"),
        ("TRADE_RPC_URLS", "1=https://eth.example"),
    ])
    .unwrap_err()
    .to_string();
    assert!(err.contains("names no 137= endpoint"), "{err}");
    let err = check_of(&[db, (ENV, "mirror"), ("TRADE_RPC_URLS", "")])
        .unwrap_err()
        .to_string();
    assert!(err.contains("names no 137= endpoint"), "{err}");
    check_of(&[
        db,
        (ENV, "mirror"),
        ("TRADE_RPC_URLS", "137=https://polygon.example"),
    ])
    .unwrap();
    // A file is read after the check, and the list it held is checked
    // once the secrets are resolved (`refuse_remote_secrets`, the last step
    // of `Config::resolve_secret_files`).
    let with_file = [
        db,
        (ENV, "mirror"),
        ("TRADE_RPC_URLS_FILE", "/run/credentials/trade"),
    ];
    check(&parsed_with_files(&with_file), &lookup(&env(&with_file))).unwrap();
    for (held, refused) in [
        ("1=https://eth.example", true),
        ("1=https://eth.example,137=", true),
        ("1=https://eth.example,137=https://polygon.example", false),
    ] {
        let mut c = parsed_with_files(&with_file);
        // What `resolve_secret_files` reads from the file, then the defaults.
        c.marketplace.trade_rpc_urls = Some(held.into());
        c.default_rpc_urls();
        c.derive_trade_rpc_urls();
        let result = refuse_remote_secrets(&mut c);
        assert_eq!(result.is_err(), refused, "{held}: {result:?}");
        if let Err(e) = result {
            assert!(e.to_string().contains("names no 137= endpoint"), "{e}");
        }
    }
    // ETH_NETWORK and NODE_POSTURE are read trimmed everywhere: padded
    // values still derive the node's own 1= and 137= list, which passes; a
    // list that never derived is refused, as an empty one is.
    for padded in [("ETH_NETWORK", "mainnet "), (ENV, "mirror ")] {
        let mut c = parsed(&[db, (ENV, "mirror"), padded]);
        c.default_rpc_urls();
        c.derive_trade_rpc_urls();
        assert!(
            c.marketplace
                .trade_rpc_urls
                .as_deref()
                .is_some_and(|l| l.contains("137=")),
            "{padded:?}: {:?}",
            c.marketplace.trade_rpc_urls
        );
        refuse_remote_secrets(&mut c).unwrap();
    }
    let mut c = parsed(&[db, (ENV, "mirror"), ("ETH_NETWORK", "mainnet ")]);
    c.default_rpc_urls();
    c.derive_trade_rpc_urls();
    c.marketplace.trade_rpc_urls = None;
    let err = refuse_remote_secrets(&mut c).unwrap_err().to_string();
    assert!(err.contains("names no 137= endpoint"), "{err}");
    // A testnet mirror serves the items as deployed until its chains are walked.
    check_of(&[
        db,
        (ENV, "mirror"),
        ("ETH_NETWORK", "sepolia"),
        ("MARKETPLACE_NFT_INDEX_ENABLED", "false"),
    ])
    .unwrap();
    check_of(&[db, (ENV, "island")]).unwrap();
}

#[test]
fn a_testnet_catalogue_mirror_accepts_amoy_endpoints() {
    let vars = [
        ("DATABASE_URL", "postgres:///catalyst"),
        (ENV, "mirror"),
        ("ETH_NETWORK", "sepolia"),
        ("MARKETPLACE_INDEX_CHAIN_ID_ETHEREUM", "11155111"),
        ("MARKETPLACE_INDEX_CHAIN_ID_MATIC", "80002"),
        ("MARKETPLACE_NFT_INDEX_ENABLED", "true"),
        ("TRADE_RPC_URLS", "80002=https://amoy.example"),
        ("MARKETPLACE_SUBGRAPH_URL", ""),
    ];
    let mut c = parsed(&vars);
    c.node.eth_network = " Ethereum-Sepolia ".into();
    let values = env(&vars);
    refuse_unfiltered_profiles(&c, &lookup(&values)).unwrap();
    refuse_unwalkable_polygon(&c).unwrap();
    c.marketplace.trade_rpc_urls = Some("137=https://polygon.example".into());
    c.economy.rpc_endpoint_polygon = None;
    assert!(refuse_unwalkable_polygon(&c).is_err());
    c.economy.rpc_endpoint_polygon = Some("https://amoy.example".into());
    refuse_unwalkable_polygon(&c).unwrap();
}

#[test]
fn a_mirror_reads_third_party_holdings_from_the_nft_worker() {
    assert_eq!(
        expanded(Posture::Mirror, &[])["NFT_WORKER_BASE_URL"],
        "https://nfts.decentraland.org"
    );
    for posture in [Posture::Island, Posture::Journey] {
        assert_eq!(expanded(posture, &[])["NFT_WORKER_BASE_URL"], "");
    }
    let c = parsed(&[("DATABASE_URL", "postgres:///catalyst"), (ENV, "mirror")]);
    assert_eq!(
        c.market_upstreams.nft_worker_base_url.as_deref(),
        Some("https://nfts.decentraland.org")
    );
}

/// A mirror weighs place likes by the voter's Snapshot voting power; island
/// and journey ask no third party, so every local vote there scores 0.
#[test]
fn a_mirror_weighs_place_likes_with_snapshot_scores() {
    assert_eq!(
        expanded(Posture::Mirror, &[])["SNAPSHOT_SCORE_URL"],
        "https://score.snapshot.org/"
    );
    for posture in [Posture::Island, Posture::Journey] {
        assert_eq!(
            expanded(posture, &[])["SNAPSHOT_SCORE_URL"],
            "",
            "{posture:?}"
        );
    }
    let mirror = parsed(&[("DATABASE_URL", "postgres:///catalyst"), (ENV, "mirror")]);
    assert_eq!(
        mirror.explore.snapshot_score_url,
        "https://score.snapshot.org/"
    );
    let bare = Config::parse_env_for_tests([("DATABASE_URL", "postgres:///catalyst")]).unwrap();
    assert_eq!(bare.explore.snapshot_score_url, "");
}

/// A node that takes user writes without a score API is warned about at
/// startup, off the mirror posture; a stock mirror (writes off) and a node
/// with the URL set are not.
#[test]
fn user_writes_without_a_score_api_are_warned_about() {
    let db = ("DATABASE_URL", "postgres:///catalyst");
    let writes = ("DATA_WRITES_ENABLED", "true");
    let mirror = (ENV, "mirror");
    let run = |pairs: &[(&str, &str)]| unscored_votes(&parsed(pairs)).unwrap();

    for pairs in [
        &[db, writes][..],
        &[db, writes, ("SNAPSHOT_SCORE_URL", " ")][..],
        &[db, writes, (ENV, "island")][..],
        &[db, (ENV, "journey")][..],
    ] {
        let warning = run(pairs).unwrap_or_else(|| panic!("{pairs:?}"));
        assert!(warning.contains("SNAPSHOT_SCORE_URL"), "{warning}");
    }
    for pairs in [
        &[db][..],
        &[db, mirror][..],
        &[db, mirror, ("SNAPSHOT_SCORE_URL", "")][..],
        &[db, (ENV, "island")][..],
        &[db, writes, mirror][..],
        &[db, writes, ("SNAPSHOT_SCORE_URL", "https://score.example/")][..],
    ] {
        assert_eq!(run(pairs), None, "{pairs:?}");
    }
}

/// A mirror's score API is its default, so one that takes user writes with
/// the URL blanked would store every local vote unweighted: refused, naming
/// the three ways out. Another score API starts.
#[test]
fn a_mirror_refuses_user_writes_without_a_score_api() {
    let db = ("DATABASE_URL", "postgres:///catalyst");
    let writes = ("DATA_WRITES_ENABLED", "true");
    let mirror = (ENV, "mirror");
    let run = |pairs: &[(&str, &str)]| unscored_votes(&parsed(pairs));

    assert_eq!(run(&[db, writes, mirror]).unwrap(), None);
    for blank in ["", " "] {
        let err = run(&[db, writes, mirror, ("SNAPSHOT_SCORE_URL", blank)])
            .unwrap_err()
            .to_string();
        for part in [
            "NODE_POSTURE=mirror",
            "SNAPSHOT_SCORE_URL is empty",
            "0 voting power",
            "Unset it",
            "a placeholder URL",
            "DATA_WRITES_ENABLED off",
            "whole data-plane write switch",
            "among others",
            "DATA_WRITES_ENABLED in `catalyst serve --help`",
        ] {
            assert!(err.contains(part), "{blank:?} lacks {part:?}: {err}");
        }
    }
    let own = ("SNAPSHOT_SCORE_URL", "https://score.example/");
    assert_eq!(run(&[db, writes, mirror, own]).unwrap(), None);
    // The flag reaches the same refusal as the variable.
    let flagged = parsed_with_flags(&[db, writes, mirror], &["--snapshot-score-url="]);
    assert!(unscored_votes(&flagged).is_err());
    // The indexer shares this environment and records no vote: the shared
    // check leaves the refusal to serve.
    let blank = [db, writes, mirror, ("SNAPSHOT_SCORE_URL", "")];
    check(&parsed(&blank), &lookup(&env(&blank))).unwrap();
}

/// A named world manifest copy with the explorer mirrors off leaves the
/// route unavailable, so it is warned about at startup; a stock mirror, a
/// node with no copy named and one that runs the mirrors are not.
#[test]
fn a_world_manifest_copy_without_the_explorer_mirrors_is_warned_about() {
    let db = ("DATABASE_URL", "postgres:///catalyst");
    let url = (
        "WORLD_MANIFEST_UPSTREAM_URL",
        "https://manifest.example/WorldManifest.json",
    );
    let off = ("EXPLORER_MIRRORS_ENABLED", "false");
    let on = ("EXPLORER_MIRRORS_ENABLED", "true");
    let mirror = (ENV, "mirror");
    let run = |pairs: &[(&str, &str)]| unmirrored_world_manifest(&parsed(pairs));

    for pairs in [&[db, url][..], &[db, url, off][..], &[db, mirror, off][..]] {
        let warning = run(pairs).unwrap_or_else(|| panic!("{pairs:?}"));
        assert!(
            warning.contains("EXPLORER_MIRRORS_ENABLED") && warning.contains("503"),
            "{warning}"
        );
    }
    for pairs in [
        &[db][..],
        &[db, mirror][..],
        &[db, (ENV, "island")][..],
        &[db, (ENV, "journey")][..],
        &[db, url, on][..],
        &[db, mirror, off, ("WORLD_MANIFEST_UPSTREAM_URL", " ")][..],
        // The route reads a bare `/` as no copy and serves the computed manifest.
        &[db, mirror, off, ("WORLD_MANIFEST_UPSTREAM_URL", "/")][..],
        &[db, mirror, off, ("WORLD_MANIFEST_UPSTREAM_URL", " / ")][..],
    ] {
        assert_eq!(run(pairs), None, "{pairs:?}");
    }
}

/// LI-9: a mirror's third-party routes are public, so it may not fall back
/// to the chain path; island and journey keep it without a worker.
#[test]
fn a_mirror_refuses_a_blank_nft_worker() {
    let db = ("DATABASE_URL", "postgres:///catalyst");
    let check_of = |pairs: &[(&str, &str)]| {
        let c = parsed(pairs);
        let map = env(pairs);
        check(&c, &lookup(&map))
    };
    check_of(&[db, (ENV, "mirror")]).unwrap();
    for blank in ["", " "] {
        let err = check_of(&[db, (ENV, "mirror"), ("NFT_WORKER_BASE_URL", blank)])
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("NFT_WORKER_BASE_URL is empty: unset it"),
            "{err}"
        );
    }
    check_of(&[db, (ENV, "island")]).unwrap();
    check_of(&[db, (ENV, "journey")]).unwrap();
}

/// A mirror walks the chain every 30 s and keeps tracking open MANA
/// executions every 5 s; island and journey keep the binary's pace.
#[test]
fn a_mirror_walks_the_chain_every_30_seconds() {
    let db = ("DATABASE_URL", "postgres:///catalyst");
    let mirror = parsed(&[db, (ENV, "mirror")]);
    assert_eq!(
        (
            mirror.marketplace.marketplace_index_interval_secs,
            mirror
                .marketplace
                .marketplace_executions_track_interval_secs
        ),
        (30, 5)
    );
    for posture in [Posture::Island, Posture::Journey] {
        assert!(!expanded(posture, &[]).contains_key("MARKETPLACE_INDEX_INTERVAL_SECS"));
    }
    let own = parsed(&[
        db,
        (ENV, "mirror"),
        ("MARKETPLACE_INDEX_INTERVAL_SECS", "5"),
    ]);
    assert_eq!(own.marketplace.marketplace_index_interval_secs, 5);
}

#[test]
fn a_mirror_indexes_the_third_party_registry_without_a_subgraph() {
    const SWITCH: &str = "MARKETPLACE_THIRD_PARTY_REGISTRY_INDEX_ENABLED";
    const URL: &str = "THIRD_PARTY_REGISTRY_L2_SUBGRAPH_URL";
    let db = ("DATABASE_URL", "postgres:///catalyst");
    let c = parsed(&[db, (ENV, "mirror")]);
    assert!(c.marketplace.marketplace_third_party_registry_index_enabled);
    assert_eq!(c.validator.third_party_registry_l2_subgraph_url, None);
    for posture in [Posture::Island, Posture::Journey] {
        assert_eq!(expanded(posture, &[])[SWITCH], "false");
    }
    for blank in ["", " "] {
        let pairs = [db, (ENV, "mirror"), (URL, blank)];
        check(&parsed(&pairs), &lookup(&env(&pairs))).unwrap();
    }
    let pairs = [
        db,
        (ENV, "mirror"),
        (
            "THIRD_PARTY_REGISTRY_L2_SUBGRAPH_URL_FILE",
            "/run/credentials/tpr",
        ),
    ];
    let mut c = parsed_with_files(&pairs);
    assert_eq!(c.validator.third_party_registry_l2_subgraph_url, None);
    // `resolve_secret_files`'s steps before its last one: a mirror's
    // effective TRADE_RPC_URLS must name chain 137 (`refuse_unwalkable_polygon`).
    c.default_rpc_urls();
    c.derive_trade_rpc_urls();
    refuse_remote_secrets(&mut c).unwrap();
}

#[test]
fn a_sepolia_mirror_keeps_its_amoy_registry_subgraph_during_index_catch_up() {
    const URL: &str = "THIRD_PARTY_REGISTRY_L2_SUBGRAPH_URL";
    let pairs = [
        ("DATABASE_URL", "postgres:///catalyst"),
        (ENV, "mirror"),
        ("ETH_NETWORK", "sepolia"),
    ];
    let config = parsed(&pairs);
    assert!(
        config
            .marketplace
            .marketplace_third_party_registry_index_enabled
    );
    assert_eq!(
        config
            .validator
            .third_party_registry_l2_subgraph_url
            .as_deref(),
        Some("https://subgraph.decentraland.org/tpr-matic-amoy")
    );
    let custom = parsed(&[
        pairs[0],
        pairs[1],
        pairs[2],
        (URL, "https://registry.example"),
    ]);
    assert_eq!(
        custom
            .validator
            .third_party_registry_l2_subgraph_url
            .as_deref(),
        Some("https://registry.example")
    );
}

/// The escrow lease overlay, the server cart and the escrow broker are gone:
/// no posture sets their variables, the binary reads none of them, and an
/// environment that still sets them passes every posture's check, which looks
/// only at keys the binary reads.
#[test]
fn the_retired_escrow_and_cart_variables_are_ignored_at_startup() {
    assert_retired(&[
        ("EXPLORER_ESCROW_GRANTS_ENABLED", "true"),
        ("CONTENT_ESCROW_LEASE_OWNERSHIP_ENABLED", "true"),
        (
            "LANDILER_ESCROW_ADDRESS",
            "0x000000000000000000000000000000000000dead",
        ),
        ("ESCROW_LOCK_DAYS", "15"),
        ("CHECKOUT_MAX_ATTEMPTS", "5"),
        ("CREDITS_MOCK_FULFILLMENT", "true"),
        ("CREDITS_REQUIRE_PURCHASE_INTENT", "true"),
    ]);
}

/// The sync no longer keeps a filter of the deployed entity ids in front of
/// its "already deployed" probe, so nothing reads its capacity.
#[test]
fn the_retired_deployed_entity_filter_capacity_is_ignored_at_startup() {
    assert_retired(&[("BLOOM_FILTER_EXPECTED_ELEMENTS", "10000000")]);
}

/// No posture sets `leftover`, the binary reads none of it, and an environment
/// that still sets it passes every posture's check.
fn assert_retired(leftover: &[(&str, &str)]) {
    let read = Config::env_names_for_tests();
    for &(key, _) in leftover {
        assert!(!read.contains(key), "{key} is read by the binary");
        assert!(keys().all(|k| k != key), "{key} is in the posture table");
    }
    for posture in [None, Some("mirror"), Some("island"), Some("journey")] {
        let mut pairs = vec![("DATABASE_URL", "postgres:///catalyst")];
        pairs.extend(posture.map(|p| (ENV, p)));
        let config = parsed(&pairs);
        let mut environment = env(&pairs);
        environment.extend(env(leftover));
        check(&config, &lookup(&environment)).unwrap_or_else(|e| panic!("{posture:?}: {e}"));
    }
}

#[test]
fn the_catalog_defaults_to_upstream_filters() {
    let db = ("DATABASE_URL", "postgres:///catalyst");
    let opt_in = ("LAMBDAS_CATALOG_EXTENSIONS_ENABLED", "true");
    assert!(
        !parsed(&[db])
            .market_upstreams
            .lambdas_catalog_extensions_enabled
    );
    for posture in ["mirror", "island", "journey"] {
        assert!(
            !parsed(&[db, (ENV, posture)])
                .market_upstreams
                .lambdas_catalog_extensions_enabled
        );
        assert!(
            parsed(&[db, (ENV, posture), opt_in])
                .market_upstreams
                .lambdas_catalog_extensions_enabled
        );
    }
}

/// CS-25: a mirror syncs from the DAO catalyst list, `SYNC_SOURCE` its fallback.
#[test]
fn a_mirror_syncs_from_the_dao_list() {
    assert_eq!(expanded(Posture::Mirror, &[])["SYNC_FROM_DAO"], "true");
    for posture in [Posture::Island, Posture::Journey] {
        assert_eq!(expanded(posture, &[])["SYNC_FROM_DAO"], "false");
    }
    let c = parsed(&[("DATABASE_URL", "postgres:///catalyst"), (ENV, "mirror")]);
    assert!(c.content.sync_from_dao);
    assert!(!c.content.sync_source.is_empty());
}

#[test]
fn read_through_copies_a_miss_on_a_mirror_only() {
    assert_eq!(
        expanded(Posture::Mirror, &[])["READ_THROUGH_ENABLED"],
        "true"
    );
    for posture in [Posture::Island, Posture::Journey] {
        assert_eq!(expanded(posture, &[])["READ_THROUGH_ENABLED"], "false");
        let pairs = [
            ("DATABASE_URL", "postgres:///catalyst"),
            (ENV, posture.name()),
            ("READ_THROUGH_ENABLED", "true"),
        ];
        let err = check(&parsed(&pairs), &lookup(&env(&pairs)))
            .unwrap_err()
            .to_string();
        assert!(err.contains("READ_THROUGH_ENABLED is on"), "{err}");
    }
}

/// A mirror hides what Decentraland's moderation list names, as the upstream
/// catalyst does by default; island and journey ask no one, and a list
/// naming an outside host is refused there.
#[test]
fn a_mirror_reads_decentralands_moderation_denylist() {
    const ABR: &str = "https://asset-bundle-registry.decentraland.org/denylist";
    assert_eq!(expanded(Posture::Mirror, &[])["DENYLIST_URLS"], ABR);
    let mirror = parsed(&[("DATABASE_URL", "postgres:///catalyst"), (ENV, "mirror")]);
    assert_eq!(mirror.content.denylist_urls, ABR);
    let unset = parsed(&[("DATABASE_URL", "postgres:///catalyst")]);
    assert_eq!(unset.content.denylist_urls, "", "no posture, no list");
    for posture in [Posture::Island, Posture::Journey] {
        assert_eq!(expanded(posture, &[])["DENYLIST_URLS"], "");
        let pairs = [
            ("DATABASE_URL", "postgres:///catalyst"),
            (ENV, posture.name()),
        ];
        assert_eq!(parsed(&pairs).content.denylist_urls, "");
        let pairs = [
            ("DATABASE_URL", "postgres:///catalyst"),
            (ENV, posture.name()),
            ("DENYLIST_URLS", ABR),
        ];
        let err = check(&parsed(&pairs), &lookup(&env(&pairs)))
            .unwrap_err()
            .to_string();
        assert!(err.contains("DENYLIST_URLS names"), "{err}");
    }
    // A value that is not an http(s) URL fails the startup check, posture or
    // not, before serve spawns anything.
    for posture in [None, Some("mirror")] {
        let mut pairs = vec![
            ("DATABASE_URL", "postgres:///catalyst"),
            ("DENYLIST_URLS", "ftp://registry.example/denylist"),
        ];
        pairs.extend(posture.map(|p| (ENV, p)));
        let err = check(&parsed(&pairs), &lookup(&env(&pairs)))
            .unwrap_err()
            .to_string();
        assert!(err.contains("only http(s)"), "{posture:?}: {err}");
    }
}

#[test]
fn island_sets_every_upstream_empty_and_every_follower_switch_off() {
    let got = expanded(Posture::Island, &[]);
    for (key, value) in &got {
        let switch = value == "true" || value == "false";
        if switch {
            // Local switches that dial no host.
            let allowed = [
                "SERVE_UNSYNCED",
                "PHASED_SYNC",
                "LAMBDAS_CATALOG_EXTENSIONS_ENABLED",
            ];
            assert!(
                value == "false" || allowed.contains(key),
                "island turns {key} on"
            );
        } else if key.ends_with("_URL") || key.starts_with("RPC_") || key.ends_with("_AB_CDN") {
            assert_eq!(value, "", "island keeps an upstream in {key}");
        }
    }
    for key in [
        "SYNC_SOURCE",
        "TRADES_SYNC_UPSTREAM_URL",
        "RPC_UPSTREAM_MAINNET",
        "ABGEN_UPSTREAM_AB_CDN",
        "SATELLITE_MAPS_UPSTREAM_URL",
        "BVIMPOSTERS_UPSTREAM_URL",
        "EXPLORER_REGISTRY_SOURCE_URL",
        "OPENSEA_FALLBACK_URL",
        "COINGECKO_URL",
        "ETH_RPC_URL",
        "TRADE_RPC_URLS",
        "PRICE_FALLBACK_SOURCES",
        "OPENSEA_IPFS_GATEWAYS",
        "OPENSEA_CRYPTOKITTIES_API",
        "LEASE_AUTHORIZATIONS_URL",
        "WORLDS_CONTENT_MIRROR_SOURCE",
        "COMMUNITIES_MIRROR_THUMBNAIL_URL",
        "MAP_SATELLITE_BASE_URL",
    ] {
        assert_eq!(got[key], "", "{key}");
    }
    assert!(
        !got.contains_key("MAP_PARCEL_VIEW_URL"),
        "island leaves the parcel view to the node's own"
    );
}

/// The asset-bundle function is invoked only where an operator names it, under every posture.
#[test]
fn the_asset_bundle_function_is_off_under_every_posture() {
    for posture in Posture::ALL {
        assert_eq!(
            expanded(posture, &[])["ABGEN_LAMBDA_FUNCTION"],
            "",
            "{}",
            posture.name()
        );
        assert_eq!(
            expanded(posture, &[])["ABGEN_RESULT_CDN"],
            "",
            "{}",
            posture.name()
        );
        let c = parsed(&[
            ("DATABASE_URL", "postgres:///catalyst"),
            (ENV, posture.name()),
        ]);
        assert!(
            Config::non_empty(&c.admin.abgen_lambda_function).is_none(),
            "{}",
            posture.name()
        );
    }
}

/// Only a mirror fetches the disposable email list or names SendGrid; an island's empty
/// SendGrid URL leaves email unconfigured.
#[test]
fn only_the_mirror_fetches_the_disposable_list_and_names_sendgrid() {
    let bare = Config::parse_env_for_tests([("DATABASE_URL", "postgres:///catalyst")]).unwrap();
    assert_eq!(bare.social.disposable_email_domains_url, "");
    for posture in ["island", "journey"] {
        let c = parsed(&[("DATABASE_URL", "postgres:///catalyst"), (ENV, posture)]);
        assert_eq!(c.social.disposable_email_domains_url, "", "{posture}");
        assert_eq!(c.social.sendgrid_api_url, "", "{posture}");
    }
    let mirror = parsed(&[("DATABASE_URL", "postgres:///catalyst"), (ENV, "mirror")]);
    assert!(
        mirror
            .social
            .disposable_email_domains_url
            .starts_with("https://raw.githubusercontent.com/disposable-email-domains/")
    );
    assert_eq!(mirror.social.sendgrid_api_url, "https://api.sendgrid.com");
}

/// Every URL the mirror row names is one the binary leaves empty by
/// default: a bare `serve` and an island name no Decentraland host.
#[test]
fn only_the_mirror_row_names_decentraland() {
    let bare = Config::parse_env_for_tests([("DATABASE_URL", "postgres:///catalyst")]).unwrap();
    let island = parsed(&[("DATABASE_URL", "postgres:///catalyst"), (ENV, "island")]);
    for c in [&bare, &island] {
        assert!(c.explore.places_upstream_url.is_empty());
        assert!(c.explore.world_manifest_upstream_url.is_empty());
        assert!(c.social.communities_upstream_url.is_empty());
        assert!(c.social.lease_authorizations_url.is_empty());
        assert!(c.price.price_fallback_sources.is_empty());
        assert!(!c.social.media_convert_remote_sources);
    }
    let mirror = parsed(&[("DATABASE_URL", "postgres:///catalyst"), (ENV, "mirror")]);
    assert!(mirror.social.media_convert_remote_sources);
    assert!(
        mirror
            .price
            .price_fallback_sources
            .contains("coinbase=https://")
    );
    let journey = parsed(&[("DATABASE_URL", "postgres:///catalyst"), (ENV, "journey")]);
    // Only the scratch journey stack runs on the LiveKit dev pair.
    assert!(journey.social.livekit_allow_dev_creds);
    assert!(!island.social.livekit_allow_dev_creds && !mirror.social.livekit_allow_dev_creds);
}

/// The tile grid's old copy source is gone (the map grid is built from the
/// node's own indexes): no posture sets its two variables, the binary reads
/// neither, and an environment that still sets them passes every posture's
/// check, which looks only at keys the binary reads.
#[test]
fn the_retired_map_source_variables_are_ignored_at_startup() {
    let leftover = [
        ("EXPLORER_MAP_SOURCE_URL", "https://api.decentraland.org"),
        ("EXPLORER_MAP_MIN_REFRESH_SECS", "3600"),
    ];
    let read = Config::env_names_for_tests();
    for (key, _) in leftover {
        assert!(!read.contains(key), "{key} is read by the binary");
        assert!(keys().all(|k| k != key), "{key} is in the posture table");
    }
    for posture in ["mirror", "island", "journey"] {
        let pairs = [("DATABASE_URL", "postgres:///catalyst"), (ENV, posture)];
        let config = parsed(&pairs);
        let mut environment = env(&pairs);
        environment.extend(env(&leftover));
        check(&config, &lookup(&environment)).unwrap_or_else(|e| panic!("{posture}: {e}"));
        assert!(
            expanded(Posture::parse(posture).unwrap(), &leftover)
                .keys()
                .all(|k| !k.starts_with("EXPLORER_MAP_")),
            "{posture}"
        );
    }
}

#[test]
fn island_config_names_no_upstream_and_advertises_its_own_map() {
    let mut c = parsed(&[
        ("DATABASE_URL", "postgres:///catalyst"),
        (ENV, "island"),
        ("PUBLIC_URL", "https://node.example.org/"),
    ]);
    assert!(!c.node.sync_enabled && c.node.serve_unsynced);
    assert!(!c.explore.explorer_mirrors_enabled && !c.marketplace.marketplace_mirrors_enabled);
    assert!(Config::non_empty(&c.market_upstreams.trades_sync_upstream_url).is_none());
    assert!(Config::non_empty(&c.ab_cdn.abgen_upstream_ab_cdn).is_none());
    assert!(c.explore.opensea_fallback_url.is_empty());
    assert!(c.price.coingecko_url.is_empty());
    c.default_rpc_urls();
    assert!(c.content.eth_rpc_url().unwrap().is_none());
    assert_eq!(c.economy.rpc_endpoint_polygon.as_deref(), Some(""));
    let map = c.map_urls();
    assert_eq!(map.satellite_base, None, "no satellite view on an island");
    assert_eq!(
        map.parcel_view,
        "https://node.example.org/api/v1/minimap.png"
    );
    assert_eq!(
        map.estate_view,
        "https://node.example.org/api/v1/estatemap.png"
    );
    assert_eq!(map.land_image_base, "https://node.example.org/api");
    assert_eq!(c.social.profile_images_cache_max_bytes, 5 << 30);
    assert!(check(&c, &|k| (k == ENV).then(|| "island".to_string())).is_ok());
}

#[test]
fn mirror_follows_decentraland_and_derives_the_trade_rpcs() {
    let mut c = parsed(&[("DATABASE_URL", "postgres:///catalyst"), (ENV, "mirror")]);
    assert_eq!(
        c.marketplace.trade_rpc_urls, None,
        "derived after the secret files"
    );
    c.default_rpc_urls();
    c.derive_trade_rpc_urls();
    assert!(c.node.sync_enabled && !c.node.serve_unsynced);
    assert!(c.content.sync_source.contains("peer.decentraland.org"));
    assert!(c.explore.explorer_mirrors_enabled && c.social.communities_mirror_upstream);
    assert!(c.marketplace.marketplace_nft_index_enabled && c.land_authz.land_authz_index_enabled);
    assert!(c.marketplace.marketplace_collections_index_enabled);
    assert!(c.shop.credits_usage_index_enabled);
    assert_eq!(c.shop.shop_rentals_index_enabled, Some(true));
    assert_eq!(
        c.shop.credits_manager_contract.as_deref(),
        Some(CREDITS_MANAGER_MAINNET)
    );
    assert!(c.price.price_poll_enabled);
    assert_eq!(
        c.marketplace.trade_rpc_urls.as_deref(),
        Some(
            "1=https://rpc.decentraland.org/mainnet?project=dcl-one,\
             137=https://rpc.decentraland.org/polygon?project=dcl-one"
        )
    );
    assert!(c.content.content_history_prune_enabled);
    assert!(!c.writes.content_writes_enabled && !c.worlds.worlds_writes_enabled);
    assert_eq!(
        c.map_urls().satellite_base.as_deref(),
        Some("https://genesis.city/map/latest")
    );
    assert_eq!(c.map_urls().land_image_base, "http://127.0.0.1:5210/api");

    // The site's own endpoints feed the trade list; a satellite mirror
    // still advertises genesis.city (its pyramid is another scheme).
    let mut c = parsed(&[
        ("DATABASE_URL", "postgres:///catalyst"),
        (ENV, "mirror"),
        ("ETH_RPC_URL", "https://eth.example.org/key"),
        ("RPC_ENDPOINT_POLYGON", "https://polygon.example.org/key"),
        (
            "SATELLITE_MIRROR_UPSTREAM_URL",
            "https://renders.example.org/sat",
        ),
        ("CONTENT_WRITES_ENABLED", "true"),
    ]);
    c.derive_trade_rpc_urls();
    assert_eq!(
        c.marketplace.trade_rpc_urls.as_deref(),
        Some("1=https://eth.example.org/key,137=https://polygon.example.org/key")
    );
    assert_eq!(
        c.map_urls().satellite_base.as_deref(),
        Some("https://genesis.city/map/latest")
    );
    assert!(
        c.content.content_history_prune_enabled,
        "content writes leave the prune default alone"
    );

    // The preset leaves the chain endpoints to the binary's default; off
    // mainnet it knows no contract.
    let got = expanded(Posture::Mirror, &[("ETH_NETWORK", "sepolia")]);
    assert_eq!(got["MARKETPLACE_INDEX_CHAIN_ID_ETHEREUM"], "11155111");
    assert_eq!(got["MARKETPLACE_INDEX_CHAIN_ID_MATIC"], "80002");
    assert_eq!(
        got["ETH_COLLECTIONS_SUBGRAPH_URL"],
        "https://subgraph.decentraland.org/collections-ethereum-sepolia"
    );
    assert_eq!(
        got["MATIC_COLLECTIONS_SUBGRAPH_URL"],
        "https://subgraph.decentraland.org/collections-matic-amoy"
    );
    for key in [
        "ETH_RPC_URL",
        "RPC_ENDPOINT_POLYGON",
        "TRADE_RPC_URLS",
        "CREDITS_MANAGER_CONTRACT",
    ] {
        assert!(!got.contains_key(key), "{key}");
    }
}

#[test]
fn ethereum_network_aliases_derive_the_rpc_defaults_for_their_catalogue_pair() {
    for (alias, l1, l2, expected_ids) in [
        ("mainnet", "mainnet", "polygon", (1, 137)),
        ("Ethereum", "mainnet", "polygon", (1, 137)),
        (" ethereum-mainnet ", "mainnet", "polygon", (1, 137)),
        ("Mainnet", "mainnet", "polygon", (1, 137)),
        ("Sepolia", "sepolia", "amoy", (11155111, 80002)),
        (" ethereum-sepolia ", "sepolia", "amoy", (11155111, 80002)),
    ] {
        let mut config = parsed(&[
            ("DATABASE_URL", "postgres:///catalyst"),
            (ENV, "mirror"),
            ("ETH_NETWORK", alias),
        ]);
        config.default_rpc_urls();
        config.derive_trade_rpc_urls();
        let l1 = format!("https://rpc.decentraland.org/{l1}?project=dcl-one");
        let l2 = format!("https://rpc.decentraland.org/{l2}?project=dcl-one");
        assert_eq!(
            config.content.eth_rpc_url.as_deref(),
            Some(l1.as_str()),
            "{alias}"
        );
        assert_eq!(
            config.economy.rpc_endpoint_polygon.as_deref(),
            Some(l2.as_str()),
            "{alias}"
        );
        assert_eq!(config.index_chain_ids(), expected_ids, "{alias}");
        assert!(walks_catalogue(&config), "{alias}");
        assert_eq!(
            config.marketplace.trade_rpc_urls,
            (expected_ids == (1, 137)).then(|| format!("1={l1},137={l2}")),
            "{alias}"
        );
    }
}

/// The headcount archive is a database write: no posture turns it on
/// past DATA_WRITES_ENABLED (a mirror or island restore found its rows).
#[test]
fn the_presence_collector_follows_the_data_write_switch() {
    for posture in Posture::ALL {
        assert!(
            !expanded(posture, &[]).contains_key("PRESENCE_COLLECTOR_ENABLED"),
            "{}",
            posture.name()
        );
    }
    let c = parsed(&[
        ("DATABASE_URL", "postgres:///catalyst"),
        ("NODE_POSTURE", "island"),
    ]);
    assert_eq!(c.presence.presence_collector_enabled, None);
    assert!(!c.writes.data_writes_enabled);
}

#[test]
fn journey_opens_all_six_write_domains() {
    let c = parsed(&[("DATABASE_URL", "postgres:///catalyst"), (ENV, "journey")]);
    assert!(c.writes.content_writes_enabled && c.create.create_writes_enabled);
    assert!(c.writes.data_writes_enabled && c.writes.social_writes_enabled);
    assert!(c.worlds.worlds_writes_enabled && c.ops.ops_writes_enabled);
    assert!(!c.node.sync_enabled && c.node.serve_unsynced);
    assert!(Config::non_empty(&c.market_upstreams.trades_sync_upstream_url).is_none());
    assert!(check(&c, &|k| (k == ENV).then(|| "journey".to_string())).is_ok());
}

#[test]
fn startup_refuses_the_contradictions() {
    let refused = |pairs: &[(&str, &str)]| {
        let c = parsed(pairs);
        let map = env(pairs);
        check(&c, &lookup(&map)).unwrap_err().to_string()
    };
    let db = ("DATABASE_URL", "postgres:///catalyst");
    let err = refused(&[db, ("SYNC_ENABLED", "true"), ("SYNC_SOURCE", " ")]);
    assert!(err.contains("no peer to sync from"), "{err}");
    let err = refused(&[db, (ENV, "mirror"), ("SYNC_SOURCE", "")]);
    assert!(err.contains("no peer to sync from"), "{err}");
    let err = refused(&[db, (ENV, "island"), ("SYNC_ENABLED", "true")]);
    assert!(err.contains("syncs from no peer"), "{err}");
    let err = refused(&[
        db,
        (ENV, "journey"),
        ("WORLDS_FORWARD_UPSTREAM_URL", "https://worlds.example.org"),
    ]);
    assert!(err.contains("WORLDS_FORWARD_UPSTREAM_URL"), "{err}");

    // A write switch alone opens its plane; a forward URL is a mirror's choice.
    let ok = |pairs: &[(&str, &str)]| {
        let c = parsed(pairs);
        let map = env(pairs);
        check(&c, &lookup(&map))
    };
    ok(&[db, (ENV, "island"), ("SOCIAL_WRITES_ENABLED", "true")]).unwrap();
    ok(&[
        db,
        (ENV, "mirror"),
        ("CONTENT_WRITES_ENABLED", "true"),
        ("OPS_WRITES_ENABLED", "true"),
    ])
    .unwrap();
    ok(&[
        db,
        (ENV, "mirror"),
        ("CONTENT_FORWARD_UPSTREAM_URL", "https://peer.example.org"),
    ])
    .unwrap();
}

#[test]
fn a_posture_flag_without_the_variable_is_refused() {
    let c = Config::parse_for_tests(&[
        "x",
        "--database-url",
        "postgres:///catalyst",
        "--node-posture",
        "island",
    ])
    .unwrap();
    let err = check(&c, &|_| None).unwrap_err().to_string();
    assert!(
        err.contains("read from the NODE_POSTURE environment variable alone"),
        "{err}"
    );
}

#[test]
fn env_prints_the_named_keys_as_the_posture_sets_them() {
    let keys = |k: &[&str]| k.iter().map(|k| k.to_string()).collect::<Vec<_>>();
    assert_eq!(
        env_file(Posture::Mirror, &keys(&["COINGECKO_URL"])).unwrap(),
        "COINGECKO_URL=https://api.coingecko.com/api/v3\n"
    );
    assert_eq!(
        env_file(Posture::Island, &keys(&["COINGECKO_URL", "SYNC_ENABLED"])).unwrap(),
        "SYNC_ENABLED=false\nCOINGECKO_URL=\n"
    );
    assert_eq!(
        env_file(Posture::Island, &keys(&["MAP_PARCEL_VIEW_URL"])).unwrap(),
        "",
        "a key left to the binary prints nothing"
    );
    let err = env_file(Posture::Mirror, &keys(&["NOT_A_KEY"])).unwrap_err();
    assert!(err.to_string().contains("NOT_A_KEY is not a key"), "{err}");
    let all = env_file(Posture::Journey, &[]).unwrap();
    assert!(all.contains("CONTENT_WRITES_ENABLED=true\n"), "{all}");
    assert!(
        all.contains("IGNORE_BLOCKCHAIN_ACCESS_CHECKS=true\n"),
        "the journey stack reads no chain: {all}"
    );
    for posture in [Posture::Mirror, Posture::Island] {
        assert_eq!(
            expanded(posture, &[])["IGNORE_BLOCKCHAIN_ACCESS_CHECKS"],
            "false"
        );
    }
}

#[test]
fn show_prints_every_key_of_the_table() {
    for posture in Posture::ALL {
        let text = show(posture);
        for key in keys() {
            assert!(text.contains(key), "{} lacks {key}", posture.name());
        }
    }
    let island = show(Posture::Island);
    assert!(island.contains("\nSYNC_ENABLED=false\n"));
    assert!(
        island.contains(
            "# MAP_PARCEL_VIEW_URL unset: this node's own <PUBLIC_URL>/api/v1/minimap.png"
        )
    );
    assert!(show(Posture::Mirror).contains(
        "# TRADE_RPC_URLS unset: this node's own 1=<ETH_RPC_URL>,137=<RPC_ENDPOINT_POLYGON> list"
    ));
}

/// The config a process parses when `pairs` include `_FILE` variables:
/// they steer the expansion, then clap reads the rest.
fn parsed_with_files(pairs: &[(&str, &str)]) -> Config {
    let map = env(pairs);
    let mut all: HashMap<String, String> = map
        .iter()
        .filter(|(k, _)| !k.ends_with("_FILE"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if let Some((_, vars)) = resolve(&lookup(&map)).unwrap() {
        for (k, v) in vars {
            all.insert(k.to_string(), v);
        }
    }
    Config::parse_env_for_tests(all).unwrap()
}

/// A polygon endpoint held in RPC_ENDPOINT_POLYGON_FILE is out of the
/// expansion's sight; the list derives once the file is read.
#[test]
fn a_polygon_endpoint_from_its_file_still_makes_the_trade_list() {
    let mut c = parsed_with_files(&[
        ("DATABASE_URL", "postgres:///catalyst"),
        (ENV, "mirror"),
        ("RPC_ENDPOINT_POLYGON_FILE", "/run/credentials/polygon"),
    ]);
    assert_eq!(c.economy.rpc_endpoint_polygon, None);
    // What `resolve_secret_files` reads from the file, then the defaults.
    c.economy.rpc_endpoint_polygon = Some("https://polygon.example.org/key".into());
    c.default_rpc_urls();
    c.derive_trade_rpc_urls();
    assert_eq!(
        c.marketplace.trade_rpc_urls.as_deref(),
        Some(
            "1=https://rpc.decentraland.org/mainnet?project=dcl-one,\
             137=https://polygon.example.org/key"
        )
    );

    // An explicit list, even empty, wins; island derives nothing.
    let mut c = parsed(&[
        ("DATABASE_URL", "postgres:///catalyst"),
        (ENV, "mirror"),
        ("TRADE_RPC_URLS", ""),
    ]);
    c.derive_trade_rpc_urls();
    assert_eq!(c.marketplace.trade_rpc_urls.as_deref(), Some(""));
    let mut c = parsed(&[
        ("DATABASE_URL", "postgres:///catalyst"),
        (ENV, "island"),
        ("ETH_RPC_URL", "https://eth.example.org/key"),
    ]);
    c.derive_trade_rpc_urls();
    assert_eq!(c.marketplace.trade_rpc_urls.as_deref(), Some(""));
}

#[test]
fn an_empty_file_variable_counts_as_unset() {
    let got = expanded(
        Posture::Island,
        &[("RPC_ENDPOINT_POLYGON_FILE", ""), ("ETH_RPC_URL_FILE", " ")],
    );
    assert_eq!(got["RPC_ENDPOINT_POLYGON"], "");
    assert_eq!(got["ETH_RPC_URL"], "");
    let got = expanded(
        Posture::Island,
        &[("RPC_ENDPOINT_POLYGON_FILE", "/run/credentials/polygon")],
    );
    assert!(!got.contains_key("RPC_ENDPOINT_POLYGON"));
}

fn refusal(pairs: &[(&str, &str)]) -> Option<String> {
    let c = parsed(pairs);
    let map = env(pairs);
    let mut all = map.clone();
    if let Some((_, vars)) = resolve(&lookup(&map)).unwrap() {
        for (k, v) in vars {
            all.entry(k.to_string()).or_insert(v);
        }
    }
    check(&c, &lookup(&all)).err().map(|e| e.to_string())
}

#[test]
fn island_and_journey_refuse_every_follower_switch() {
    let db = ("DATABASE_URL", "postgres:///catalyst");
    let mut followers: Vec<&str> = ROWS
        .iter()
        .filter(|r| follows(r) && r.key != "SYNC_ENABLED")
        .map(|r| r.key)
        .collect();
    followers.push("MARKETPLACE_MANA_TRANSFERS_INDEX_ENABLED");
    assert!(followers.contains(&"MARKETPLACE_COLLECTIONS_INDEX_ENABLED"));
    assert!(followers.contains(&"PRICE_POLL_ENABLED") && followers.len() >= 14);
    for posture in ["island", "journey"] {
        for key in &followers {
            let err = refusal(&[db, (ENV, posture), (key, "true")])
                .unwrap_or_else(|| panic!("{posture} admits {key}=true"));
            assert!(
                err.contains(key) && err.contains("reads from no Decentraland"),
                "{err}"
            );
        }
        assert_eq!(refusal(&[db, (ENV, posture)]), None);
    }
    assert_eq!(
        refusal(&[db, (ENV, "mirror"), ("PRICE_POLL_ENABLED", "true")]),
        None
    );
}

/// The processes outside [`Config`] hold their own URLs to the same
/// rule: Pulse's room authority and broker.
#[test]
fn check_values_holds_outside_processes_to_loopback_off_mirror() {
    for posture in [Posture::Island, Posture::Journey] {
        let err = check_values(
            posture,
            [(
                "PULSE_ROOM_AUTHORITY_URL",
                "https://authority.example.org/v1".to_string(),
            )],
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("PULSE_ROOM_AUTHORITY_URL names authority.example.org"),
            "{err}"
        );
        for (key, value) in [
            ("PULSE_NATS_URL", "nats.example.org:4222"),
            ("NATS_URL", "nats://192.0.2.7:4222"),
            ("PULSE_ROOM_AUTHORITY_URL", "https:authority.example.org/v1"),
        ] {
            let err = check_values(posture, [(key, value.to_string())]).unwrap_err();
            assert!(err.to_string().contains(key), "{err}");
        }
        check_values(
            posture,
            [
                ("PULSE_NATS_URL", "nats://127.0.0.1:4222".to_string()),
                ("NATS_URL", "127.0.0.1:4222".to_string()),
                (
                    "PULSE_ROOM_AUTHORITY_URL",
                    "http://127.0.0.1:5210/internal/pulse/room-authority/v1".to_string(),
                ),
                ("PUBLIC_URL", "https://node.example.org".to_string()),
                (
                    "PULSE_ROOM_AUTHORITY_URL",
                    "https://node.example.org/internal/pulse/room-authority/v1".to_string(),
                ),
                ("PULSE_NATS_URL", "nats://broker.invalid:4222".to_string()),
            ],
        )
        .unwrap();
    }
    check_values(
        Posture::Mirror,
        [("NATS_URL", "nats://192.0.2.7:4222".to_string())],
    )
    .unwrap();
    let env = env(&[(ENV, "journey")]);
    assert_eq!(from_env(&lookup(&env)).unwrap(), Some(Posture::Journey));
    assert_eq!(from_env(&|_| Some(" ".to_string())).unwrap(), None);
    assert!(from_env(&|_| Some("isle".to_string())).is_err());
}

/// A worlds federation peer file names other nodes to poll; off mirror
/// the node follows no one.
#[test]
fn island_and_journey_refuse_a_worlds_federation_peer_file() {
    let db = ("DATABASE_URL", "postgres:///catalyst");
    let peers = ("WORLDS_FED_PEERS_FILE", "federation-peers.toml");
    for posture in ["island", "journey"] {
        let err = refusal(&[db, (ENV, posture), peers])
            .unwrap_or_else(|| panic!("{posture} admits WORLDS_FED_PEERS_FILE"));
        assert!(
            err.contains("WORLDS_FED_PEERS_FILE") && err.contains("reads from no Decentraland"),
            "{err}"
        );
    }
    assert_eq!(refusal(&[db, (ENV, "mirror"), peers]), None);
    assert_eq!(refusal(&[db, peers]), None);
}

/// Every variable the configuration reads is held to loopback and the
/// node's own address off mirror, unless [`ANY_HOST`] names it: a new
/// URL-valued field is covered the day it is added.
#[test]
fn island_and_journey_refuse_any_variable_naming_an_outside_host() {
    let db = ("DATABASE_URL", "postgres:///catalyst");
    let public = ("PUBLIC_URL", "https://node.example.org");
    let names = Config::env_names();
    assert!(names.len() > 400, "{}", names.len());
    let island = parsed(&[db, (ENV, "island"), public]);
    for key in names {
        let exempt = ANY_HOST.iter().any(|(k, _)| k == key);
        for value in [
            "https://third.example.org/x",
            "1=https://rpc.example.org/key,137=http://127.0.0.1:1/",
            "fixed-adapter:signed-login:https://adapter.example.org/login",
            "https:third.example.org/x",
            "https:/third.example.org/x",
            r"https:\\third.example.org\x",
            "1=https:third.example.org/key",
        ] {
            let map = env(&[(ENV, "island"), (key.as_str(), value)]);
            let got = refuse_remote_hosts(Posture::Island, &island, &lookup(&map));
            match (exempt, got) {
                (true, got) => assert!(got.is_ok(), "{key} is exempt"),
                (false, Err(e)) => assert!(e.to_string().contains(key.as_str()), "{e}"),
                (false, Ok(())) => panic!("{key}={value} passes on an island"),
            }
        }
    }
    for key in ["LIVEKIT_HOST", "NATS_URL", "LIVEKIT_API_HOST"] {
        let map = env(&[(key, "livekit.example.org:7880")]);
        assert!(refuse_remote_hosts(Posture::Island, &island, &lookup(&map)).is_err());
    }
    // Loopback, the node's own host and a never-resolving name pass.
    for (key, value) in [
        ("NATS_URL", "nats://127.0.0.1:4222"),
        ("NATS_URL", "127.0.0.1:4222"),
        ("LIVEKIT_HOST", "ws://[::1]:7880"),
        ("LIVEKIT_HOST", "livekit.localhost"),
        ("CONTENT_URL", "https://NODE.example.org./content"),
        (
            "MATIC_COLLECTIONS_SUBGRAPH_URL",
            "https://fixtures.invalid/subgraph",
        ),
        (
            "COMMS_FIXED_ADAPTER",
            "signed-login:http://localhost:5210/login",
        ),
        ("STORAGE_X_ACCEL_BASE", "/x-accel/"),
        ("COMMS_ADAPTER", "offline:offline"),
        ("REALM_NAME", "isla-ñandú:main"),
    ] {
        let map = env(&[(key, value)]);
        assert!(
            refuse_remote_hosts(Posture::Island, &island, &lookup(&map)).is_ok(),
            "{key}={value}"
        );
    }
    // The purchase receipt's images are a link mail clients follow, like
    // SHOP_BASE_URL: a CDN never stops an island or a journey from starting.
    for posture in ["island", "journey"] {
        let images = ("SHOP_EMAIL_ASSETS_URL", "https://cdn.example.org/email");
        assert_eq!(refusal(&[db, (ENV, posture), images]), None, "{posture}");
    }
    let err = refusal(&[db, (ENV, "journey"), ("NATS_URL", "nats://192.0.2.7:4222")]).unwrap();
    assert!(err.contains("NATS_URL names 192.0.2.7"), "{err}");
    assert_eq!(
        refusal(&[db, (ENV, "mirror"), ("NATS_URL", "nats://192.0.2.7:4222")]),
        None
    );
}

#[test]
fn a_secret_file_naming_an_outside_host_is_refused_off_mirror() {
    let mut c = parsed(&[("DATABASE_URL", "postgres:///catalyst"), (ENV, "island")]);
    c.economy.rpc_endpoint_polygon = Some("https://polygon.example.org/key".into());
    let err = refuse_remote_secrets(&mut c).unwrap_err().to_string();
    assert!(
        err.contains("RPC_ENDPOINT_POLYGON names polygon.example.org"),
        "{err}"
    );
    c.economy.rpc_endpoint_polygon = Some("http://127.0.0.1:8545".into());
    refuse_remote_secrets(&mut c).unwrap();
    let mut c = parsed(&[("DATABASE_URL", "postgres:///catalyst"), (ENV, "mirror")]);
    c.economy.rpc_endpoint_polygon = Some("https://polygon.example.org/key".into());
    c.default_rpc_urls();
    c.derive_trade_rpc_urls();
    refuse_remote_secrets(&mut c).unwrap();
}

/// No default of the binary names an outside host: a URL the node
/// dials is a mirror row of the table, empty elsewhere. The exceptions
/// are the links of [`ANY_HOST`] (never dialed) and the API bases of
/// [`THIRD_PARTY_SECRETS`] (dialed only with a secret island and
/// journey refuse).
#[test]
fn no_default_names_an_outside_host() {
    let defaults = Config::defaults_for_tests();
    assert!(defaults.len() > 400, "{}", defaults.len());
    let mut outside = Vec::new();
    for (key, default) in &defaults {
        let link = ANY_HOST.iter().any(|(k, why)| k == key && *why == LINK);
        let gated = THIRD_PARTY_SECRETS
            .iter()
            .any(|(_, base, _)| *base == Some(key.as_str()));
        if link || gated {
            continue;
        }
        if !default.contains("://") {
            continue;
        }
        if named_hosts(key, default).iter().any(|h| !is_local(h, &[])) {
            outside.push(format!("{key}={default}"));
        }
    }
    assert!(
        outside.is_empty(),
        "defaults naming an outside host: {outside:#?}"
    );
    let sync = defaults.iter().find(|(k, _)| k == "SYNC_SOURCE").unwrap();
    assert!(sync.1.starts_with("http://127.0.0.1:"), "{sync:?}");
}

#[test]
fn island_refuses_the_secrets_that_call_a_third_party() {
    let db = ("DATABASE_URL", "postgres:///catalyst");
    for posture in ["island", "journey"] {
        for (secret, api) in [
            ("SENDGRID_API_KEY", "SendGrid"),
            ("MAGIC_SECRET_KEY", "Magic"),
            ("SLACK_BOT_TOKEN", "Slack"),
            ("SHOP_SLACK_BOT_TOKEN", "Slack"),
            ("TURNSTILE_SECRET_KEY", "Turnstile"),
            ("STRIPE_SECRET_KEY", "Stripe"),
            ("CREDITS_CAPTCHA_SECRET", "hCaptcha"),
        ] {
            let err = refusal(&[db, (ENV, posture), (secret, "s3cr3t")]).unwrap();
            assert!(err.contains(secret) && err.contains(api), "{err}");
            assert!(!err.contains("s3cr3t"), "{err}");
        }
        let map = env(&[
            (ENV, posture),
            ("SENDGRID_API_KEY_FILE", "/run/credentials/sg"),
        ]);
        let p = Posture::parse(posture).unwrap();
        assert!(refuse_third_party_secrets(p, &lookup(&map)).is_err());
        // A captcha verifier named on loopback is the journey's own fake.
        assert_eq!(
            refusal(&[
                db,
                (ENV, posture),
                ("CREDITS_CAPTCHA_SECRET", "s3cr3t"),
                (
                    "CREDITS_CAPTCHA_VERIFY_URL",
                    "http://127.0.0.1:9/siteverify"
                ),
            ]),
            None
        );
    }
    assert_eq!(
        refusal(&[db, (ENV, "mirror"), ("SENDGRID_API_KEY", "s3cr3t")]),
        None
    );
}

#[test]
fn optional_moderation_webhooks_obey_posture_before_and_after_secret_resolution() {
    for posture in ["island", "journey"] {
        let error = refusal(&[
            ("DATABASE_URL", "postgres:///catalyst"),
            (ENV, posture),
            (
                "SLACK_WEBHOOK",
                "https://hooks.slack.com/services/private-token",
            ),
        ])
        .unwrap();
        assert!(error.contains("SLACK_WEBHOOK"));
        assert!(!error.contains("private-token"));
        let mut config = parsed(&[("DATABASE_URL", "postgres:///catalyst"), (ENV, posture)]);
        config.explore.events_slack_webhook =
            Some("https://hooks.slack.com/services/private-token".into());
        assert!(
            refuse_remote_secrets(&mut config).is_err(),
            "credential-file values obey the same posture"
        );
        config.explore.events_slack_webhook = Some("http://127.0.0.1:9999/slack-fixture".into());
        refuse_remote_secrets(&mut config).unwrap();
    }
}

/// Every node reads the public RPCs of its network unless the operator names
/// others; island and journey, which dial no outside host, read none.
#[test]
fn the_chain_rpcs_default_by_network_outside_island_and_journey() {
    let rpcs = |pairs: &[(&str, &str)]| {
        let mut all = vec![("DATABASE_URL", "postgres:///catalyst")];
        all.extend_from_slice(pairs);
        let mut c = parsed(&all);
        c.default_rpc_urls();
        (c.content.eth_rpc_url, c.economy.rpc_endpoint_polygon)
    };
    let pair = |l1: &str, l2: &str| {
        let url = |chain: &str| {
            Some(format!(
                "https://rpc.decentraland.org/{chain}?project=dcl-one"
            ))
        };
        (url(l1), url(l2))
    };
    assert_eq!(rpcs(&[]), pair("mainnet", "polygon"));
    assert_eq!(rpcs(&[(ENV, "mirror")]), pair("mainnet", "polygon"));
    // Guard: the tag is never derived from PUBLIC_URL. It would tie the node's
    // address, public or internal, to its RPC activity.
    for public_url in [
        "https://node.example.org",
        "http://192.0.2.7:5000",
        "http://catalyst.test",
    ] {
        assert_eq!(
            rpcs(&[(ENV, "mirror"), ("PUBLIC_URL", public_url)]),
            pair("mainnet", "polygon"),
            "{public_url}"
        );
    }
    assert_eq!(rpcs(&[("ETH_NETWORK", "sepolia")]), pair("sepolia", "amoy"));
    assert_eq!(
        rpcs(&[(ENV, "mirror"), ("ETH_NETWORK", "sepolia")]),
        pair("sepolia", "amoy")
    );
    // Empty is unset.
    assert_eq!(
        rpcs(&[("ETH_RPC_URL", ""), ("RPC_ENDPOINT_POLYGON", " ")]),
        pair("mainnet", "polygon")
    );
    // An operator's endpoint wins.
    assert_eq!(
        rpcs(&[
            ("ETH_RPC_URL", "https://eth.example.org/key"),
            ("ETH_NETWORK", "sepolia"),
        ]),
        (
            Some("https://eth.example.org/key".to_string()),
            pair("sepolia", "amoy").1
        )
    );
    for posture in ["island", "journey"] {
        assert_eq!(
            rpcs(&[(ENV, posture)]),
            (Some(String::new()), Some(String::new())),
            "{posture}"
        );
        assert_eq!(
            rpcs(&[(ENV, posture), ("ETH_RPC_URL", "http://127.0.0.1:8545")]).0,
            Some("http://127.0.0.1:8545".to_string()),
            "{posture}"
        );
    }
    // The journey stack's defaults pass its own refusals.
    let mut c = parsed(&[("DATABASE_URL", "postgres:///catalyst"), (ENV, "journey")]);
    c.default_rpc_urls();
    refuse_remote_secrets(&mut c).unwrap();
}

/// lamb2's /about CPU and memory check is opt-in: off under every posture
/// and with none, on only when `ABOUT_RESOURCE_CHECK` says so.
#[test]
fn about_resource_check_is_off_unless_set() {
    let db = ("DATABASE_URL", "postgres:///catalyst");
    assert!(!parsed(&[db]).node.about_resource_check);
    for posture in ["mirror", "island", "journey"] {
        assert!(!parsed(&[db, (ENV, posture)]).node.about_resource_check);
        let on = parsed(&[db, (ENV, posture), ("ABOUT_RESOURCE_CHECK", "true")]);
        assert!(on.node.about_resource_check, "{posture}");
    }
}

#[test]
fn a_collections_subgraph_without_the_nft_walk_is_warned_about() {
    let db = ("DATABASE_URL", "postgres:///catalyst");
    let eth = ("ETH_COLLECTIONS_SUBGRAPH_URL", "https://reader.example/l1");
    let matic = (
        "MATIC_COLLECTIONS_SUBGRAPH_URL",
        "https://reader.example/l2",
    );
    let index = ("MARKETPLACE_NFT_INDEX_ENABLED", "true");
    let sepolia = ("ETH_NETWORK", "sepolia");
    let run = |pairs: &[(&str, &str)]| unchecked_profile_items(&parsed(pairs));

    let mainnet_chain = ("MARKETPLACE_INDEX_CHAIN_ID_MATIC", "137");
    for pairs in [
        &[db, eth][..],
        &[db, matic][..],
        &[db, eth, matic, index, sepolia, mainnet_chain][..],
    ] {
        let warning = run(pairs).unwrap_or_else(|| panic!("{pairs:?}"));
        assert!(warning.contains("served as deployed"), "{warning}");
        assert!(!warning.contains("reader.example"), "{warning}");
    }
    for pairs in [
        &[db][..],
        &[db, index][..],
        &[db, eth, matic, index][..],
        &[db, eth, matic, index, sepolia][..],
        &[db, ("ETH_COLLECTIONS_SUBGRAPH_URL", " ")][..],
    ] {
        assert_eq!(run(pairs), None, "{pairs:?}");
    }
}

#[test]
fn world_writes_need_the_names_reader_unless_chain_checks_are_skipped() {
    let db = ("DATABASE_URL", "postgres:///catalyst");
    let writes = ("WORLDS_WRITES_ENABLED", "true");
    let reader = (
        "MARKETPLACE_SUBGRAPH_URL",
        "https://reader.example/subgraph",
    );
    let walks = ("MARKETPLACE_NFT_INDEX_ENABLED", "true");
    let skip = ("IGNORE_BLOCKCHAIN_ACCESS_CHECKS", "true");
    let sepolia = ("ETH_NETWORK", "sepolia");
    let run = |pairs: &[(&str, &str)]| worlds_names_reader(&parsed(pairs));

    for pairs in [
        &[db, writes, walks][..],
        &[db, writes, walks, ("MARKETPLACE_SUBGRAPH_URL", " ")][..],
        &[db, writes, walks, ("ETH_NETWORK", " mainnet ")][..],
        &[db, writes, walks, sepolia][..],
    ] {
        assert_eq!(run(pairs).unwrap(), None, "{pairs:?}");
    }

    for pairs in [
        &[db, writes][..],
        &[
            db,
            writes,
            walks,
            sepolia,
            ("MARKETPLACE_INDEX_CHAIN_ID_MATIC", "137"),
        ][..],
    ] {
        let err = run(pairs).unwrap_err().to_string();
        assert!(err.contains("MARKETPLACE_SUBGRAPH_URL"), "{pairs:?}: {err}");
    }
    assert!(
        run(&[db, writes, ("MARKETPLACE_SUBGRAPH_URL", " ")]).is_err(),
        "a blank reader is no reader"
    );
    assert!(
        run(&[db, (ENV, "island"), writes]).is_err(),
        "refused under a posture too"
    );

    assert!(
        run(&[db, writes, skip])
            .unwrap()
            .unwrap()
            .contains("MARKETPLACE_SUBGRAPH_URL"),
        "no chain access: starts and warns"
    );

    for pairs in [
        &[db, writes, reader][..],
        &[db, writes, sepolia, reader][..],
        &[db][..],
        &[db, skip][..],
    ] {
        assert_eq!(run(pairs).unwrap(), None, "{pairs:?}");
    }
}

/// The indexer shares serve's environment but takes no world writes: the
/// shared refusals leave the names reader to serve.
#[test]
fn the_shared_check_leaves_the_names_reader_to_serve() {
    let pairs = [
        ("DATABASE_URL", "postgres:///catalyst"),
        ("WORLDS_WRITES_ENABLED", "true"),
    ];
    let map = env(&pairs);
    check(&parsed(&pairs), &lookup(&map)).unwrap();
}
