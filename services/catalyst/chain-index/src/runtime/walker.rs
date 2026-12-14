//! Read one verified prefix for a solo or grouped walk. The caller chooses
//! the target and supplies a checkpoint from durable history. A change of
//! branch requires recovery before any returned logs can be committed.

use std::collections::HashMap;

use anyhow::Context;

use super::ScanRange;
use crate::logs::{LogGroup, LogSource, Read, Window};
use crate::rpc::{BlockHeader, RpcLog, hex_to_i64};

/// The end hash is accepted only after the closing witness. A stable window
/// on a different predecessor requires withdrawal by each affected owner.
pub struct VerifiedWindow {
    pub window: Window,
    pub times: HashMap<i64, i64>,
    pub header: BlockHeader,
    pub requests: usize,
    pub diverged: bool,
}

/// Logs at the window end can use the opening header's timestamp when
/// they name its hash. The closing check still has to confirm that header.
/// Keep the original logs intact for routing and shadow comparisons.
pub async fn window_times(
    source: &dyn LogSource,
    logs: &[RpcLog],
    opening: &BlockHeader,
) -> anyhow::Result<Read<HashMap<i64, i64>>> {
    let mut pending = logs;
    let height =
        i64::try_from(opening.number).context("window height exceeds the signed cursor range")?;
    while let Some((log, rest)) = pending.split_last() {
        if log.block_timestamp.is_some()
            || hex_to_i64(&log.block_number) != Some(height)
            || !log
                .block_hash
                .as_ref()
                .is_some_and(|hash| hash.eq_ignore_ascii_case(&opening.hash))
        {
            break;
        }
        pending = rest;
    }
    let mut times = source.block_times(pending).await?;
    if pending.len() < logs.len() {
        // A different log at this height may have supplied its own time.
        times.value.entry(height).or_insert(opening.timestamp);
    }
    Ok(times)
}

/// The solo and shared walks require the same chain evidence. An endpoint
/// must answer from one branch between equal headers at `to`. The finalized
/// header can open that bracket only at the very same height. A narrowed
/// range needs its own end header inside the original bracket.
pub async fn read_window(
    source: &dyn LogSource,
    from: u64,
    to: u64,
    groups: &[LogGroup],
    chunk: &mut usize,
    finalized: &mut Option<BlockHeader>,
    checkpoint: Option<(i64, &str)>,
) -> anyhow::Result<VerifiedWindow> {
    anyhow::ensure!(from <= to, "inverted scan range");
    let mut requests = 0;
    // A shortened window can ask for the same upper bound again after
    // committing a prefix. Open the next bracket with a fresh header.
    let before = match finalized.take_if(|f| f.number == to) {
        Some(f) => f,
        None => {
            let read = source.header(to).await?;
            requests += read.requests;
            read.value
        }
    };
    anyhow::ensure!(before.number == to, "window opening header mismatch");
    let window = source
        .window(from, to, groups, chunk)
        .await
        .with_context(|| format!("eth_getLogs [{from}, {to}]"))?;
    requests += window.requests;
    ScanRange { from, to }.check_prefix(window.reached)?;
    let times = window_times(source, &window.logs, &before)
        .await
        .context("block times")?;
    requests += times.requests;
    let reached = if window.reached == to {
        None
    } else {
        let read = source.header(window.reached).await?;
        requests += read.requests;
        Some(read.value)
    };
    let diverged = if let Some((number, hash)) = checkpoint {
        let read = source
            .header(u64::try_from(number).context("negative checkpoint height")?)
            .await?;
        requests += read.requests;
        read.value.hash != hash
    } else {
        false
    };
    let after = source.header(to).await?;
    requests += after.requests;
    anyhow::ensure!(before == after.value, "chain changed while fetching window");
    let header = reached.unwrap_or(after.value);
    anyhow::ensure!(
        header.number == window.reached,
        "window end header mismatch"
    );
    Ok(VerifiedWindow {
        window,
        times: times.value,
        header,
        requests,
        diverged,
    })
}
