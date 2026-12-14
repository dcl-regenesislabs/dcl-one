//! The readiness rule the readers of a published Polygon index share: the
//! cursor `$1` on `matic` must be bound to chain `$2`, cover the whole
//! history through its published block, be outside divergence and
//! quarantine, and have published within the last 30 minutes.

macro_rules! published {
    () => {
        "WITH published AS (
           SELECT folded_block FROM shop.chain_cursor
           WHERE indexer = $1 AND network = 'matic' AND chain_id = $2 AND full_history
             AND quarantined_at IS NULL AND diverged_at IS NULL AND folded_block IS NOT NULL
             AND folded_at BETWEEN timezone('UTC', now()) - interval '30 minutes' AND timezone('UTC', clock_timestamp())
         )"
    };
}

pub(crate) use published;
