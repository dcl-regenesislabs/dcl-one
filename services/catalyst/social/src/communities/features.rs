//! DAPPS decisions from the shared flags mirror. Source: social-service-ea
//! b6b2cef, adapters/feature-flags.ts and @dcl/features-component 1.0.2.
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use crate::jobs::{Jobs, PeriodicCfg};

pub const AI_COMPLIANCE: &str = "communities_ai_compliance";
pub const DEV_AI_COMPLIANCE: &str = "dev_communities_ai_compliance";
pub const GLOBAL_MODERATORS: &str = "communities_global_moderators";
pub const REFERRAL_REGISTRATION_DISABLED: &str = "referral_registration_disabled";
/// The explorer flag whose `wallets` variant names the official wallets.
pub const OFFICIAL_WALLETS: &str = "explorer-alfa-official-wallets";
/// How often every process loads the stored DAPPS document.
pub const FLAGS_RELOAD_INTERVAL: Duration = Duration::from_secs(30);
/// Budget of one such load; a load that misses it keeps the held snapshot.
const FLAGS_RELOAD_TIMEOUT: Duration = Duration::from_secs(5);

/// The official wallets in an explorer flags document, lowercased: while the flag is on, its
/// variant named `wallets` with a `csv` payload, of which only the first line counts (as the
/// Explorer clients read it). Anything else names none.
pub fn official_wallets_in(doc: &serde_json::Value) -> HashSet<String> {
    if doc["flags"][OFFICIAL_WALLETS].as_bool() != Some(true) {
        return HashSet::new();
    }
    let variant = &doc["variants"][OFFICIAL_WALLETS];
    let payload = &variant["payload"];
    let csv = payload["type"]
        .as_str()
        .is_some_and(|t| t.eq_ignore_ascii_case("csv"));
    let (Some("wallets"), true, Some(value)) =
        (variant["name"].as_str(), csv, payload["value"].as_str())
    else {
        return HashSet::new();
    };
    let first = value
        .split('\n')
        .next()
        .unwrap_or("")
        .trim_end_matches('\r');
    first
        .split(',')
        .filter(|a| !a.is_empty())
        .map(str::to_lowercase)
        .collect()
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub base_url: String,
    pub audience: String,
    pub interval: Duration,
    pub timeout: Duration,
    /// The SDK treats a nonempty override as enabled only for literal `1`.
    pub overrides: HashMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            audience: "https://social-service-ea.decentraland.zone".into(),
            interval: Duration::from_secs(240),
            timeout: Duration::from_secs(10),
            overrides: HashMap::new(),
        }
    }
}

impl super::State {
    /// The wallets whose posts carry the official mark (`official_wallets_in`); none before
    /// explore's flags are attached.
    pub fn official_wallets(&self) -> HashSet<String> {
        self.explorer_flags
            .get()
            .map(|flags| official_wallets_in(&flags.document()))
            .unwrap_or_default()
    }

    pub fn feature_enabled(&self, feature: &str) -> bool {
        if let Some(value) = self
            .settings
            .features
            .overrides
            .get(feature)
            .filter(|v| !v.is_empty())
        {
            return value == "1";
        }
        self.flags.enabled("dapps", feature)
    }

    /// This process's snapshot from the stored document and this node's
    /// overrides, and the refresh gauge ([`Self::record_fetch_time`]). A
    /// failed read keeps the held snapshot.
    pub async fn load_flags(&self) -> sqlx::Result<()> {
        if let Some(at) =
            crate::explore::api::feature_flags::reload_observed(&self.flags, &self.pool, "dapps")
                .await?
        {
            dcl_metrics::gauge!("social_dapps_flags_last_refresh_timestamp_seconds").set(at);
        }
        Ok(())
    }

    /// Sets `social_dapps_flags_last_refresh_timestamp_seconds` to the stored
    /// document's fetch time on the database's clock, in the process that
    /// fetched it and in every other alike, so the gauge shows the document's
    /// age. It exists only once a document is stored: a staleness alert must
    /// also fire while it is absent.
    async fn record_fetch_time(&self) -> sqlx::Result<()> {
        let at = crate::explore::api::feature_flags::fetched_at(&self.pool, "dapps").await?;
        if let Some(at) = at {
            dcl_metrics::gauge!("social_dapps_flags_last_refresh_timestamp_seconds")
                .set(crate::casts::approx_f64(at.and_utc().timestamp()));
        }
        Ok(())
    }

    /// Whether a flags service is configured (`FF_URL`): the refresh job and every
    /// reader of this snapshot that falls back to local settings key on it.
    pub fn flags_configured(&self) -> bool {
        !self.settings.features.base_url.is_empty()
    }

    fn flags_url(&self) -> String {
        format!(
            "{}/dapps.json",
            self.settings.features.base_url.trim_end_matches('/')
        )
    }

    fn flags_timeout(&self) -> Duration {
        match self.settings.features.timeout {
            Duration::ZERO => Duration::from_secs(10),
            timeout => timeout,
        }
    }

    fn flags_interval(&self) -> Duration {
        match self.settings.features.interval {
            Duration::ZERO => Duration::from_secs(240),
            interval => interval,
        }
    }

    /// One fetch of the document, stored for every process and loaded into this one. A
    /// failure keeps the stored and the held document, so the refresh gauge shows how
    /// stale they are.
    pub async fn refresh_flags(&self, api: &crate::explore::api::Shared) -> anyhow::Result<()> {
        self.refresh_flags_fenced(api, None).await
    }

    /// [`Self::refresh_flags`] for the leased job: the store checks the lease's fence.
    pub async fn refresh_flags_fenced(
        &self,
        api: &crate::explore::api::Shared,
        fence: Option<&crate::jobs::Fence>,
    ) -> anyhow::Result<()> {
        if !self.flags_configured() {
            return Ok(());
        }
        crate::explore::api::feature_flags::refresh_app_fenced(
            api,
            &self.flags,
            "dapps",
            &self.flags_url(),
            &self.settings.features.audience,
            self.flags_timeout(),
            fence,
        )
        .await?;
        self.record_fetch_time().await?;
        Ok(())
    }

    /// The fetch a process makes as it starts, before it knows who holds the lease: only
    /// when no stored document is younger than the refresh interval, and stored only
    /// while no other process stored one meanwhile. This process ends on the stored
    /// document either way.
    pub async fn refresh_flags_at_start(
        &self,
        api: &crate::explore::api::Shared,
    ) -> anyhow::Result<()> {
        if !self.flags_configured() {
            return Ok(());
        }
        crate::explore::api::feature_flags::refresh_app_at_start(
            api,
            &self.flags,
            "dapps",
            &self.flags_url(),
            &self.settings.features.audience,
            self.flags_timeout(),
            self.flags_interval(),
        )
        .await?;
        self.record_fetch_time().await?;
        Ok(())
    }

    /// One process of the node fetches the document (`social-dapps-flags`, leased) and
    /// stores it; every process loads the stored one every [`FLAGS_RELOAD_INTERVAL`]
    /// (`social-dapps-flags-reload`), so the flags service gets one request per interval
    /// whatever the number of processes. The four booleans and the moderator variant always
    /// come from the same successfully stored document. A process that does not hold the
    /// lease follows a new document within one reload interval. The leased job fetches as
    /// soon as it takes the lease, so a holder that died just before its next fetch does
    /// not add a second interval to the document's age.
    pub fn spawn_flags_job(self: &Arc<Self>, jobs: &Jobs, api: crate::explore::api::Shared) {
        self.spawn_flags_jobs_every(jobs, api, self.flags_interval(), FLAGS_RELOAD_INTERVAL);
    }

    /// [`Self::spawn_flags_job`] at the given cadences.
    pub fn spawn_flags_jobs_every(
        self: &Arc<Self>,
        jobs: &Jobs,
        api: crate::explore::api::Shared,
        fetch: Duration,
        reload: Duration,
    ) {
        if self.flags_configured() {
            let state = self.clone();
            jobs.spawn_periodic_leased(
                "social-dapps-flags",
                PeriodicCfg::every(fetch),
                move |ctx| {
                    let (state, api) = (state.clone(), api.clone());
                    async move { state.refresh_flags_fenced(&api, ctx.fence()).await }
                },
            );
        }
        let state = self.clone();
        jobs.spawn_periodic(
            "social-dapps-flags-reload",
            PeriodicCfg::every(reload).after_first_interval(),
            move |_ctx| {
                let state = state.clone();
                async move {
                    tokio::time::timeout(FLAGS_RELOAD_TIMEOUT, state.load_flags())
                        .await
                        .map_err(|_| anyhow::anyhow!("the DAPPS flags reload timed out"))??;
                    Ok(())
                }
            },
        );
    }
}

#[cfg(test)]
mod official_wallet_tests {
    use super::*;
    use serde_json::json;

    fn doc(on: bool, name: &str, kind: &str, value: &str) -> serde_json::Value {
        json!({
            "flags": { OFFICIAL_WALLETS: on },
            "variants": { OFFICIAL_WALLETS: { "name": name, "payload": { "type": kind, "value": value } } }
        })
    }

    #[test]
    fn reads_the_first_csv_line_lowercased_while_the_flag_is_on() {
        let wallets = official_wallets_in(&doc(true, "wallets", "CSV", "0xAA,,0xbb\r\n0xcc"));
        assert_eq!(
            wallets,
            HashSet::from(["0xaa".to_string(), "0xbb".to_string()])
        );
    }

    #[test]
    fn names_none_when_off_or_malformed() {
        assert!(official_wallets_in(&doc(false, "wallets", "csv", "0xaa")).is_empty());
        assert!(official_wallets_in(&doc(true, "other", "csv", "0xaa")).is_empty());
        assert!(official_wallets_in(&doc(true, "wallets", "json", "0xaa")).is_empty());
        assert!(official_wallets_in(&json!({ "flags": {}, "variants": {} })).is_empty());
    }

    #[test]
    fn the_bundled_explorer_document_names_official_wallets() {
        let bundled = crate::explore::api::feature_flags::embedded_document();
        assert!(!official_wallets_in(&bundled).is_empty());
    }
}
