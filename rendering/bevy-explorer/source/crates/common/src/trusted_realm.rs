//! Which start-up realms the Explorer enters without asking. A realm arrives in a link, so trusting
//! a host here drops the question for every player: it must be infrastructure Decentraland runs,
//! or the deployment's own.
//!
//! This is the static part of the rule. The other part, the catalyst server list, is read by the
//! HUD (`library/explorer-core/lib/trustedRealm.ts`), which holds the same static rule for the
//! web page: there the gate runs before the engine is loaded. Both run every row of
//! `trustedRealmCases.json`.

use url::Url;

use crate::{
    base_domain::{self, within_domain, Service, DECENTRALAND_DOMAINS},
    util::UrlLoopbackExt,
};

/// Production is trusted host by host: one stray subdomain, or one dangling DNS record under the
/// domain, would otherwise be a realm switch nobody is asked about. Over https only, as every
/// host but loopback: on cleartext whoever sits on the network answers as the host.
const TRUSTED_HOSTS: [&str; 3] = [
    "sdk-team-cdn.decentraland.org",
    "realm-provider-ea.decentraland.org",
    "worlds-content-server.decentraland.org",
];

/// Trusted down to every subdomain, over https only. Covers test deployments minted per run.
const TRUSTED_DOMAINS: [&str; 1] = ["decentraland.zone"];

/// Resolves what is not an absolute url, as a fetch would: a scheme-relative `//host` names a
/// host, anything else stays on this one.
const NO_HOST: &str = "base.invalid";

/// Whether a realm request is a world name and not a url. This is the one test of it:
/// `ipfs::map_realm_name` sends what passes to the deployment's own worlds server, and the trust
/// rule below lets it in unasked for that reason, so the two cannot disagree about a string
/// such as `http://evil.example/boedo.dcl.eth`.
pub fn is_world_name(realm: &str) -> bool {
    realm.ends_with(".dcl.eth") && !realm.starts_with("https://")
}

/// Whether `url` is `service` or a path below it, on the same scheme, host and port.
fn is_under(url: &Url, service: &str) -> bool {
    let Ok(base) = Url::parse(service) else {
        return false;
    };
    if !matches!(base.scheme(), "http" | "https") || url.origin() != base.origin() {
        return false;
    }
    let path = base.path().trim_end_matches('/');
    url.path() == path
        || url
            .path()
            .strip_prefix(path)
            .is_some_and(|below| below.starts_with('/'))
}

/// Whether `realm` needs no question and no lookup: a world name, something that names no
/// server, loopback, over https one of Decentraland's named hosts or a host under its test domain
/// or under the session's own custom base domain, or an address the deployment serves its realms
/// from (`services`: the base urls of its realm provider, worlds server and catalyst).
fn is_statically_trusted(
    realm: &str,
    base_domain: &str,
    custom_base_domain: bool,
    services: &[String],
) -> bool {
    if is_world_name(realm) {
        return true;
    }
    let url = match Url::parse(realm) {
        Ok(url) => url,
        Err(_) => {
            let base = Url::parse(&format!("https://{NO_HOST}/")).expect("a constant url");
            match base.join(realm) {
                // not a url, or a path on this host: no server is named
                Ok(resolved) if resolved.host_str() == Some(NO_HOST) => return true,
                Ok(resolved) => resolved,
                // written as a url and unreadable: nothing vouches for it
                Err(_) => return false,
            }
        }
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    if url.is_loopback() {
        return true;
    }
    if url.scheme() == "https"
        && (TRUSTED_HOSTS.contains(&host)
            || TRUSTED_DOMAINS
                .iter()
                .any(|domain| within_domain(host, domain))
            || (custom_base_domain
                && !DECENTRALAND_DOMAINS.contains(&base_domain)
                && within_domain(host, base_domain)))
    {
        return true;
    }
    services.iter().any(|service| is_under(&url, service))
}

/// The static rule (`is_statically_trusted`) for the running client: its base domain and the services it
/// resolved, which on native include the operator's own `--base-domain`, gateway and service
/// flags. The three services are the HUD's `REALM_SERVICES`
/// (`library/explorer-core/lib/trustedRealm.ts`). The shared case table passes services
/// explicitly, so it does not pin this list: a change here is a change there.
pub fn is_trusted_for_session(realm: &str) -> bool {
    let base_domain = base_domain::get();
    let services = [
        Service::RealmProvider,
        Service::WorldsServer,
        Service::Catalyst,
    ]
    .map(base_domain::service);
    is_statically_trusted(
        realm,
        base_domain,
        !DECENTRALAND_DOMAINS.contains(&base_domain),
        &services,
    )
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Case {
        realm: String,
        base_domain: String,
        custom_base_domain: bool,
        services: Vec<String>,
        trusted: bool,
        why: String,
    }

    #[derive(Deserialize)]
    struct Table {
        cases: Vec<Case>,
    }

    /// The table the HUD's rule runs too (`library/explorer-core/test/trustedRealm.test.ts`).
    const CASES: &str = include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/library/explorer-core/lib/trustedRealmCases.json"
    ));

    #[test]
    fn every_shared_case_is_classified_as_the_table_says() {
        let table: Table = serde_json::from_str(CASES).expect("the shared realm cases parse");
        assert!(!table.cases.is_empty());
        let wrong: Vec<String> = table
            .cases
            .iter()
            .filter(|case| {
                is_statically_trusted(
                    &case.realm,
                    &case.base_domain,
                    case.custom_base_domain,
                    &case.services,
                ) != case.trusted
            })
            .map(|case| format!("{:?} ({})", case.realm, case.why))
            .collect();
        assert!(wrong.is_empty(), "not as the table says: {wrong:#?}");
    }

    #[test]
    fn the_default_deployment_trusts_its_own_realms() {
        // a test binary latches no base domain, gateway or service override
        for realm in [
            crate::structs::default_home_realm(),
            base_domain::url(Service::WorldsServer, "/world/boedo.dcl.eth"),
            base_domain::service(Service::Catalyst),
        ] {
            assert!(is_trusted_for_session(&realm), "{realm}");
        }
        assert!(!is_trusted_for_session("https://unrelated-realm.example"));
    }
}
