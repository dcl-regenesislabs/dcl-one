//! SQLx/PostgreSQL connection failures shared by Catalyst readers and writers.

/// Lost transport, exhausted/closed pool, or a PostgreSQL connection exception or shutdown.
pub fn connection_lost(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Io(_)
        | sqlx::Error::PoolTimedOut
        | sqlx::Error::PoolClosed
        | sqlx::Error::WorkerCrashed => true,
        sqlx::Error::Database(db) => db.code().is_some_and(|code| {
            code.starts_with("08") || matches!(code.as_ref(), "57P01" | "57P02" | "57P03")
        }),
        _ => false,
    }
}

/// Some workers also abandon a session on TLS negotiation or protocol faults.
pub fn session_lost(error: &sqlx::Error) -> bool {
    connection_lost(error) || matches!(error, sqlx::Error::Tls(_) | sqlx::Error::Protocol(_))
}

/// A write pass needs a new transaction on a writable server.
pub fn write_connection_unavailable(error: &sqlx::Error) -> bool {
    session_lost(error)
        || matches!(error, sqlx::Error::BeginFailed)
        || error
            .as_database_error()
            .and_then(|db| db.code())
            .is_some_and(|code| matches!(code.as_ref(), "53300" | "25006"))
}

/// Bounds the transaction's next statements, server side, by the time left
/// until `deadline`, their lock waits included: a statement still running
/// then is cancelled by the server, so its connection is free again when its
/// caller gives up on it. A timeout restarts with every statement, so a
/// caller that must end by `deadline` sets it again before each one.
pub async fn bound_statement(
    conn: &mut sqlx::PgConnection,
    deadline: std::time::Instant,
) -> sqlx::Result<()> {
    let left = deadline.saturating_duration_since(std::time::Instant::now());
    sqlx::query(
        "SELECT set_config('lock_timeout', $1, true), set_config('statement_timeout', $1, true)",
    )
    .bind(format!("{}ms", left.as_millis().max(1)))
    .execute(&mut *conn)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_classification_preserves_each_workers_retry_scope() {
        for (error, connection, session, writer) in [
            (sqlx::Error::PoolClosed, true, true, true),
            (
                sqlx::Error::Protocol("bad message".into()),
                false,
                true,
                true,
            ),
            (sqlx::Error::BeginFailed, false, false, true),
            (sqlx::Error::RowNotFound, false, false, false),
        ] {
            assert_eq!(connection_lost(&error), connection);
            assert_eq!(session_lost(&error), session);
            assert_eq!(write_connection_unavailable(&error), writer);
        }
    }
}
