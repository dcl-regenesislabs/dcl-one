//! The operator's durable broadcast toggle and signer preference.
//! Every authorization reads one PostgreSQL row. A successful read authorizes
//! that operation; an operator edit does not retract a send already authorized.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;

use super::errors::ApiError;

const CONTROL_TIMEOUT: Duration = Duration::from_secs(3);
const READ_UNAVAILABLE: &str =
    "The operator's relayer control could not be read; no new broadcast is authorized.";
const EDIT_UNCONFIRMED: &str = "The relayer control edit could not be confirmed; its commit outcome \
    may be unknown. Re-read GET /v1/admin/relayer before retrying.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SignerPreference {
    Auto,
    Oz,
    Direct,
}

impl SignerPreference {
    fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Oz => "oz",
            Self::Direct => "direct",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    pub enabled: bool,
    pub signer: SignerPreference,
    pub revision: i64,
}

impl Snapshot {
    fn decode((enabled, signer, revision): (bool, String, i64)) -> sqlx::Result<Self> {
        let signer = [
            SignerPreference::Auto,
            SignerPreference::Oz,
            SignerPreference::Direct,
        ]
        .into_iter()
        .find(|preference| preference.as_str() == signer)
        .ok_or_else(|| sqlx::Error::Protocol("invalid relayer signer preference".into()))?;
        Ok(Self {
            enabled,
            signer,
            revision,
        })
    }
}

#[derive(Debug)]
pub struct RelayerControl {
    pool: PgPool,
}

impl RelayerControl {
    pub fn new(pool: PgPool) -> Arc<Self> {
        Arc::new(Self { pool })
    }

    pub async fn read(&self) -> Result<Snapshot, ApiError> {
        bounded(
            async {
                let mut tx = self.pool.begin().await?;
                limit_sql(&mut tx).await?;
                let row = sqlx::query_as(
                    "SELECT enabled, signer_preference, revision
                 FROM shop.relayer_control WHERE singleton",
                )
                .fetch_one(&mut *tx)
                .await?;
                let snapshot = Snapshot::decode(row)?;
                tx.commit().await?;
                Ok(snapshot)
            },
            READ_UNAVAILABLE,
        )
        .await
    }

    pub async fn set_enabled(&self, enabled: bool, actor: &str) -> Result<Snapshot, ApiError> {
        self.update(Edit::Enabled(enabled), actor).await
    }

    pub async fn set_signer(
        &self,
        signer: SignerPreference,
        actor: &str,
    ) -> Result<Snapshot, ApiError> {
        self.update(Edit::Signer(signer), actor).await
    }

    async fn update(&self, edit: Edit, actor: &str) -> Result<Snapshot, ApiError> {
        bounded(
            async {
                let mut tx = self.pool.begin().await?;
                limit_sql(&mut tx).await?;
                let previous = Snapshot::decode(
                    sqlx::query_as(
                        "SELECT enabled, signer_preference, revision
                 FROM shop.relayer_control WHERE singleton FOR UPDATE",
                    )
                    .fetch_one(&mut *tx)
                    .await?,
                )?;
                let (enabled, signer) = match edit {
                    Edit::Enabled(enabled) => (enabled, previous.signer),
                    Edit::Signer(signer) => (previous.enabled, signer),
                };
                let updated = Snapshot::decode(
                    sqlx::query_as(
                        "UPDATE shop.relayer_control
                 SET enabled = $1, signer_preference = $2, revision = revision + 1,
                     updated_at = timezone('UTC', now())
                 WHERE singleton RETURNING enabled, signer_preference, revision",
                    )
                    .bind(enabled)
                    .bind(signer.as_str())
                    .fetch_one(&mut *tx)
                    .await?,
                )?;
                let (action, detail) = match edit {
                    Edit::Enabled(_) => (
                        "relayer.toggle",
                        json!({
                            "previous": previous.enabled, "enabled": updated.enabled,
                            "revision": updated.revision,
                        }),
                    ),
                    Edit::Signer(_) => (
                        "relayer.signer",
                        json!({
                            "previous": previous.signer, "preference": updated.signer,
                            "revision": updated.revision,
                        }),
                    ),
                };
                crate::shared::audit::record(
                    &mut *tx,
                    &crate::shared::audit::Entry::new(actor, "economy", action)
                        .target(Some("relayer"))
                        .detail(detail),
                )
                .await?;
                tx.commit().await?;
                Ok(updated)
            },
            EDIT_UNCONFIRMED,
        )
        .await
    }
}

#[derive(Clone, Copy)]
enum Edit {
    Enabled(bool),
    Signer(SignerPreference),
}

// Transaction-local settings disappear on commit or rollback, including when a
// cancelled future drops the transaction. Bound server work as well as the caller.
async fn limit_sql(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>) -> sqlx::Result<()> {
    sqlx::query(
        "SELECT set_config('lock_timeout', '2000ms', true),
                set_config('statement_timeout', '2500ms', true)",
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn bounded<T>(
    operation: impl std::future::Future<Output = sqlx::Result<T>>,
    message: &'static str,
) -> Result<T, ApiError> {
    match tokio::time::timeout(CONTROL_TIMEOUT, operation).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => {
            tracing::error!(%error, "relayer control unavailable");
            Err(ApiError::RelayerUnavailable(message.into()))
        }
        Err(error) => {
            tracing::error!(%error, "relayer control timed out");
            Err(ApiError::RelayerUnavailable(message.into()))
        }
    }
}
