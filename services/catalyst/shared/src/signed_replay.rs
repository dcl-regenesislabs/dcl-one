//! Durable exclusion for cryptographically verified internal requests.
//!
//! Call only after signature verification. Consumption commits before the caller performs
//! work; any error, including an unknown commit outcome, must refuse that work.

use sqlx::{PgPool, Row};

/// Independent authentication contracts. Key rotation and process/source restarts do not
/// change a domain. All replicas sharing a database share its capacity.
#[derive(Clone, Copy)]
pub enum Authority {
    Pulse,
    MessageRouter,
}

impl Authority {
    fn scope(self) -> &'static str {
        match self {
            Self::Pulse => "pulse-room-authority-v1",
            Self::MessageRouter => "message-router-token-v1",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Stale,
    Seen,
    Full,
    Unavailable,
}

/// One admission transaction uses the existing serve pool and never holds it over effects.
/// The nonce partition lock serializes its capacity, expiry and clock high-water mark.
pub async fn admit(
    pool: &PgPool,
    authority: Authority,
    nonce: [u8; 16],
    timestamp: u64,
) -> Result<(), Refusal> {
    tokio::time::timeout(
        std::time::Duration::from_millis(500),
        admit_inner(pool, authority, nonce, timestamp),
    )
    .await
    .map_err(|_| Refusal::Unavailable)?
    .map_err(|error| {
        tracing::warn!(%error, "internal request replay authority unavailable");
        Refusal::Unavailable
    })?
}

async fn admit_inner(
    pool: &PgPool,
    authority: Authority,
    nonce: [u8; 16],
    timestamp: u64,
) -> sqlx::Result<Result<(), Refusal>> {
    let Ok(timestamp) = i64::try_from(timestamp) else {
        return Ok(Err(Refusal::Stale));
    };
    // Only a fixed enum string, hex digits and a parsed integer enter this SQL.
    // A simple-query batch is one implicit transaction: failures roll it back
    // without leaving an explicit transaction on a pooled connection.
    let scope = authority.scope();
    let nonce_hex = hex::encode(nonce);
    let sql = sqlx::AssertSqlSafe(format!(
        "SET LOCAL lock_timeout='400ms'; SET LOCAL statement_timeout='400ms'; \
         SELECT social.admit_internal_request_ff7f44ab39da('{scope}',decode('{nonce_hex}','hex'),{timestamp})"
    ));
    // fetch_all drains SQLx's stream through ReadyForQuery, after the implicit
    // commit. A DataRow alone is not admission: commit or its acknowledgment may
    // still fail. Keep the final-ack fault test when changing this call.
    let rows = sqlx::raw_sql(sql).fetch_all(pool).await?;
    let [row] = rows.as_slice() else {
        return Err(sqlx::Error::Protocol(
            "unexpected replay admission result".into(),
        ));
    };
    match row.try_get::<i16, _>(0)? {
        0 => Ok(Ok(())),
        1 => Ok(Err(Refusal::Stale)),
        2 => Ok(Err(Refusal::Seen)),
        3 => Ok(Err(Refusal::Full)),
        _ => Err(sqlx::Error::Protocol(
            "unknown replay admission result".into(),
        )),
    }
}
