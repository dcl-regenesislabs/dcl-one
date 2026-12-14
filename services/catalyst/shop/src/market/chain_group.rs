//! The shared walk: projections of one network, read from one endpoint and
//! standing at the same checkpoint, walk their windows together. Each
//! window is read once for all of them (an address two of them read is
//! asked once, with the union of their first topics) and every log goes to
//! each projection whose own filter takes it; each projection then commits
//! its share with its own cursor advance, fenced by its own owner, in a fixed
//! order (nft before sales, which derives a sale's seller from it).
//!
//! What stays a projection's own: its gate, its claim, the opening of its
//! pass (binding, reorg check), its filters, its commit and its close (the
//! fold and the publish, which the supervisor runs in a task of its own).
//! Each of those runs under a deadline and catches its own panic, side by
//! side with the other members' (commits alone keep their fixed order): a
//! member that overruns it or panics leaves the group, its state suspect (the
//! supervisor gives it a fresh index and reads its cursor again), and the
//! others go on.
//!
//! What a member spends is counted twice: the requests the shared walk
//! attempted, once, in the caller's count (the measure; a cut short walk
//! keeps it too), and each member's logical debit, what the window would
//! have cost it alone, estimated ([`requests_for`] of its own filters at the
//! window's starting chunk), against its own [`Budget`]. The estimate leaves
//! out what a read spends narrowing a range the endpoint caps or halving a
//! chunk it refuses, so a shared window may cost more than its members were
//! debited; the count shows it. A shared read
//! that fails ends the group: each member goes on alone with what is left of
//! its budget, from its last committed checkpoint.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use anyhow::Context;
use futures::FutureExt;
use sqlx::PgPool;

use super::casts;
use super::chain_jobs::Gate;
use super::chain_walk::{
    self, Budget, ChainIndex, Cursor, Fenced, Holdings, IndexSettings, LogGroup, LogSource,
    Opening, Owner, PassOutcome, RpcSource, ScanRange, WrongChain, requests_for,
};
use crate::chain_index::portal::admit::{Admission, AdmittedPortal};
use crate::chain_index::portal::compare::AcceptedView;
use crate::chain_index::portal::shadow::{Shadow, Shadowed};
use crate::chain_index::rpc::Rpc;
use crate::chain_index::runtime::routing::{Filter, RequiresSolo, filter_of, route, union};
use crate::chain_index::runtime::walker;
use crate::jobs::LeaseControl;

/// Where a projection stands: its last block, that block's hash, and whether
/// its history is whole. Projections walk together only from the same one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    pub block: i64,
    pub hash: String,
    pub full_history: bool,
}

impl Checkpoint {
    /// `cursor`'s checkpoint, when its last block has a hash.
    pub fn of(cursor: &Cursor) -> Option<Self> {
        Some(Self {
            block: cursor.last_block,
            hash: cursor.last_block_hash.clone()?,
            full_history: cursor.full_history,
        })
    }
}

/// One projection in a shared walk.
pub struct Member {
    /// Its slot in the supervisor, which is also its commit order.
    pub slot: usize,
    pub index: Arc<dyn ChainIndex>,
    pub holdings: Arc<Holdings>,
    pub lease: Option<LeaseControl>,
    pub gate: Option<Gate>,
}

/// How a member's part of a shared walk ended.
pub enum MemberEnd {
    /// It walked to `out.indexed_to`, standing at `checkpoint`. `close` is
    /// `Some(Close)` when it reached the target and its close comes
    /// next; `None` when its budget paused it.
    Walked {
        out: PassOutcome,
        checkpoint: Option<Checkpoint>,
        close: Option<chain_walk::Close>,
    },
    /// Its gate said wait.
    Waiting(String),
    /// Its pass ended in its opening: a rebuild, a quarantine or a rewind.
    Ended(PassOutcome),
    /// It failed. `tainted`: a step overran its deadline or panicked, so its
    /// in-memory state and its last commit are uncertain.
    Failed { error: anyhow::Error, tainted: bool },
    /// It does not walk with this group: from `checkpoint` (re-read), alone
    /// next time when `solo` (backfill lanes owed, a rebuild asked, filters
    /// a shared read does not take).
    Regroup {
        checkpoint: Option<Checkpoint>,
        solo: bool,
    },
    /// A shared read failed: it goes on alone with `budget`.
    Fallback { budget: Budget },
}

/// A member's step that did not finish.
enum StepError {
    Failed(anyhow::Error),
    TimedOut,
    Panicked(String),
}

impl StepError {
    fn end(self, what: &str) -> MemberEnd {
        match self {
            StepError::Failed(error) => MemberEnd::Failed {
                error,
                tainted: false,
            },
            StepError::TimedOut => MemberEnd::Failed {
                error: anyhow::anyhow!("{what} overran the member deadline"),
                tainted: true,
            },
            StepError::Panicked(msg) => MemberEnd::Failed {
                error: anyhow::anyhow!("{what} panicked: {msg}"),
                tainted: true,
            },
        }
    }
}

/// `fut` under `deadline`, its panic caught.
async fn timed<T>(
    deadline: Duration,
    fut: impl std::future::Future<Output = anyhow::Result<T>>,
) -> Result<T, StepError> {
    match tokio::time::timeout(deadline, AssertUnwindSafe(fut).catch_unwind()).await {
        Err(_) => Err(StepError::TimedOut),
        Ok(Err(panic)) => Err(StepError::Panicked(super::chain_jobs::panic_message(
            panic.as_ref(),
        ))),
        Ok(Ok(Err(e))) => Err(StepError::Failed(e)),
        Ok(Ok(Ok(v))) => Ok(v),
    }
}

/// A read every member needs (the chain id, the heads, the checkpoint's
/// header), tried again once after half a second.
async fn common<T, F, Fut>(read: F) -> anyhow::Result<T>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<T>>,
{
    match read().await {
        Ok(v) => Ok(v),
        Err(_) => {
            tokio::time::sleep(Duration::from_millis(500)).await;
            read().await
        }
    }
}

/// Whether `ix` must walk alone next ([`ChainIndex::walks_alone`]), a
/// planning hint read under `deadline` with its panic caught: a read that
/// fails, overruns or panics is logged and says yes, so the next turn walks
/// alone and its opening asks again.
pub(crate) async fn walks_alone(pool: &PgPool, ix: &dyn ChainIndex, deadline: Duration) -> bool {
    match timed(deadline, ix.walks_alone(pool)).await {
        Ok(alone) => alone,
        Err(e) => {
            let why = match e {
                StepError::Failed(e) => format!("{e:#}"),
                StepError::TimedOut => "it overran the member deadline".to_string(),
                StepError::Panicked(msg) => format!("it panicked: {msg}"),
            };
            tracing::warn!(indexer = ix.indexer(), network = ix.net().db_name(), error = %why, "marketplace chain index: could not read whether a projection walks alone; its next turn walks alone");
            true
        }
    }
}

/// A member still walking.
struct Walking {
    member: Member,
    owner: Owner,
    out: PassOutcome,
    budget: Budget,
    expected: (i64, String),
    fold_since: Option<i64>,
    filter: Option<Filter>,
    groups: Vec<LogGroup>,
}

impl Walking {
    fn checkpoint(&self, full_history: bool) -> Checkpoint {
        Checkpoint {
            block: self.expected.0,
            hash: self.expected.1.clone(),
            full_history,
        }
    }
}

/// Ends `member` with a failure; a fenced one forgets its generation.
fn failed(member: &Member, end: MemberEnd) -> MemberEnd {
    if let MemberEnd::Failed { error, .. } = &end
        && error.chain().any(|c| c.downcast_ref::<Fenced>().is_some())
    {
        member
            .holdings
            .forget(member.index.indexer(), member.index.net());
    }
    end
}

/// The shared walk of `members` from `at`, read from `rpc`, counting in
/// `sent` every request it attempts (as it is sent, whatever its outcome),
/// so a caller reads the walk's cost even when it is cut short. Returns how
/// each member's part ended.
#[allow(
    clippy::too_many_arguments,
    reason = "the members, where they stand, their source, their deadline and the count"
)]
pub async fn walk_together(
    pool: &PgPool,
    rpc: Rpc<'_>,
    settings: &IndexSettings,
    members: Vec<Member>,
    at: &Checkpoint,
    deadline: Duration,
    sent: &AtomicUsize,
    shadow: Option<&Shadow>,
    portal: Option<&Admission>,
) -> Vec<(usize, MemberEnd)> {
    let source = Shadowed::new(
        AdmittedPortal::new(RpcSource::new(rpc.counting(sent)), portal),
        shadow,
    );
    let mut ends = Vec::new();
    let started = std::time::Instant::now();

    // The gates, each its own, side by side; the gate is called inside its
    // deadline and catch, so even one that panics as it is called fails alone.
    let gated = futures::future::join_all(members.into_iter().map(|member| async move {
        let verdict = match member.gate.clone() {
            None => Ok(None),
            Some(gate) => timed(deadline, async move { gate().await }).await,
        };
        (member, verdict)
    }))
    .await;
    let mut open = Vec::new();
    for (member, verdict) in gated {
        match verdict {
            Ok(None) => open.push(member),
            Ok(Some(why)) => ends.push((member.slot, MemberEnd::Waiting(why))),
            Err(e) => ends.push((member.slot, e.end("its gate"))),
        }
    }
    if open.is_empty() {
        return ends;
    }

    // The endpoint's chain and the checkpoint's header, read once.
    let common_reads = async {
        let served = common(|| async {
            Ok::<_, anyhow::Error>(source.chain_id().await.context("eth_chainId")?.value)
        })
        .await?;
        let header = common(|| async {
            Ok::<_, anyhow::Error>(
                source
                    .header(casts::to_u64(at.block).unwrap_or(0))
                    .await
                    .context("the shared checkpoint's header")?
                    .value,
            )
        })
        .await?;
        Ok::<_, anyhow::Error>((casts::to_i64(served)?, served, header))
    }
    .await;
    let (served, served_id, at_header) = match common_reads {
        Ok(r) => r,
        Err(e) => {
            for member in open {
                let error = anyhow::anyhow!("{e:#}");
                ends.push((
                    member.slot,
                    MemberEnd::Failed {
                        error,
                        tainted: false,
                    },
                ));
            }
            return ends;
        }
    };

    // Each member's claim, binding and opening, side by side.
    let at_header = &at_header;
    let source_ref = &source;
    let opened = futures::future::join_all(open.into_iter().map(|member| async move {
        let ix = member.index.clone();
        if served != ix.chain_id() {
            let error = anyhow::Error::new(WrongChain {
                served,
                expected: ix.chain_id(),
            });
            return (
                member,
                Err(MemberEnd::Failed {
                    error,
                    tainted: false,
                }),
            );
        }
        let opening = timed(deadline, async {
            let owner = member
                .holdings
                .owner(pool, member.lease.as_ref(), ix.as_ref(), settings)
                .await?;
            if ix.walks_alone(pool).await?
                || (settings.sales_enabled
                    && super::sale_history::pending(pool, ix.as_ref())
                        .await?
                        .is_some())
            {
                return Ok(Err(MemberEnd::Regroup {
                    checkpoint: None,
                    solo: true,
                }));
            }
            let cur = chain_walk::cursor(pool, ix.indexer(), ix.net())
                .await?
                .context("the chain cursor row is missing (claiming the projection creates it)")?;
            if cur.rebuild_requested_at.is_some() {
                return Ok(Err(MemberEnd::Regroup {
                    checkpoint: None,
                    solo: true,
                }));
            }
            if Checkpoint::of(&cur).as_ref() != Some(at) {
                return Ok(Err(MemberEnd::Regroup {
                    checkpoint: Checkpoint::of(&cur),
                    solo: false,
                }));
            }
            let opened = chain_walk::open(
                pool,
                source_ref,
                ix.as_ref(),
                settings,
                &owner,
                started,
                Some(at_header),
                false,
            )
            .await?;
            Ok(Ok((owner, opened)))
        })
        .await;
        let result = match opening {
            Err(e) => Err(failed(&member, e.end("its opening"))),
            Ok(Err(end)) => Err(end),
            Ok(Ok((_, Opening::Ended(out)))) => Err(MemberEnd::Ended(out)),
            // Its publication withdrawn; it recovers in a pass alone.
            Ok(Ok((_, Opening::Diverged(_)))) => Err(MemberEnd::Regroup {
                checkpoint: None,
                solo: true,
            }),
            Ok(Ok((owner, Opening::Walk(cur, out)))) => {
                // The opening read the cursor again: it walks from `at` only
                // if it still stands there.
                match cur.last_block_hash.clone() {
                    None => Err(MemberEnd::Regroup {
                        checkpoint: None,
                        solo: true,
                    }),
                    Some(_) if Checkpoint::of(&cur).as_ref() != Some(at) => {
                        Err(MemberEnd::Regroup {
                            checkpoint: Checkpoint::of(&cur),
                            solo: false,
                        })
                    }
                    Some(hash) => Ok((owner, cur, out, hash)),
                }
            }
        };
        (member, result)
    }))
    .await;
    let mut walking: Vec<Walking> = Vec::new();
    for (member, result) in opened {
        match result {
            Err(end) => ends.push((member.slot, end)),
            Ok((owner, cur, out, hash)) => walking.push(Walking {
                expected: (cur.last_block, hash),
                fold_since: cur.fold_through,
                member,
                owner,
                out,
                budget: Budget::fresh(settings.requests_per_pass),
                filter: None,
                groups: Vec::new(),
            }),
        }
    }
    if walking.is_empty() {
        return ends;
    }

    // The heads, once.
    let net = walking[0].member.index.net();
    let heads = common(|| {
        let mut probe = PassOutcome::default();
        async move { chain_walk::safe_head(source_ref, net, &mut probe).await }
    })
    .await;
    let (head, safe, mut finalized) = match heads {
        Ok(h) => h,
        Err(e) => {
            for w in walking {
                let error = anyhow::anyhow!("{e:#}");
                ends.push((
                    w.member.slot,
                    MemberEnd::Failed {
                        error,
                        tainted: false,
                    },
                ));
            }
            return ends;
        }
    };
    let stop = settings.stop_block(net);
    let target = chain_walk::target_block(safe, stop);
    // Each member's first walk under its generation marks its cursor's age, as
    // a walk alone does once its head reads answered: the touches run side by
    // side, each under the member deadline, so a row lock on one member holds
    // back no other. A member whose touch fails, overruns or is fenced leaves
    // the walk, and is touched again on its next pass.
    let touched = futures::future::join_all(walking.into_iter().map(|w| async move {
        let at = (w.expected.0, Some(w.expected.1.as_str()));
        let done = timed(deadline, chain_walk::touch_once(pool, &w.owner, at, stop)).await;
        (w, done)
    }))
    .await;
    let mut walking = Vec::new();
    for (w, done) in touched {
        match done {
            Ok(()) => walking.push(w),
            Err(e) => {
                let end = e.end("its start's touch");
                ends.push((w.member.slot, failed(&w.member, end)));
            }
        }
    }
    if walking.is_empty() {
        return ends;
    }
    let anchor = (at_header.number, at_header.timestamp);
    for w in &mut walking {
        w.out.head = head;
    }

    // The windows.
    let mut chunk = settings.address_chunk.max(1);
    let mut first = true;
    while let Some(leader) = walking.first() {
        let Some(ScanRange { from: next, to }) =
            ScanRange::after(leader.expected.0, target, settings.window_blocks)
        else {
            break;
        };
        // Each member's filters for this window, its own work, side by side.
        let begin = first;
        let filtered = futures::future::join_all(walking.into_iter().map(|w| async move {
            let ix = w.member.index.clone();
            let groups = timed(deadline, async {
                if begin {
                    ix.begin_pass();
                }
                ix.groups(pool, next, to, anchor).await
            })
            .await;
            (w, groups)
        }))
        .await;
        first = false;
        walking = Vec::new();
        for (mut w, groups) in filtered {
            match groups {
                Err(e) => {
                    let end = e.end("its filters");
                    ends.push((w.member.slot, failed(&w.member, end)));
                }
                Ok(groups) => match filter_of(&groups) {
                    Err(RequiresSolo) => {
                        let checkpoint = Some(w.checkpoint(at.full_history));
                        ends.push((
                            w.member.slot,
                            MemberEnd::Regroup {
                                checkpoint,
                                solo: true,
                            },
                        ));
                    }
                    Ok(filter) => {
                        w.filter = Some(filter);
                        w.groups = groups;
                        walking.push(w);
                    }
                },
            }
        }
        // Each member pays what the window would have cost it alone, at the
        // chunk the window starts with.
        let window_chunk = chunk;
        let mut paying = Vec::new();
        for mut w in walking {
            let need = requests_for(&w.groups, window_chunk).max(1);
            if !w.budget.admits(need) {
                w.out.paused = true;
                // The walk's requests are the group's, reported once.
                w.out.requests = 0;
                w.out.elapsed_ms = casts::millis(started.elapsed());
                let checkpoint = Some(w.checkpoint(at.full_history));
                ends.push((
                    w.member.slot,
                    MemberEnd::Walked {
                        out: w.out,
                        checkpoint,
                        close: None,
                    },
                ));
                continue;
            }
            w.budget.charge(need);
            paying.push(w);
        }
        walking = paying;
        if walking.is_empty() {
            break;
        }
        walking.sort_by_key(|w| w.member.slot);
        let filters: Vec<&Filter> = walking
            .iter()
            .map(|w| w.filter.as_ref().expect("set above"))
            .collect();
        let groups = union(&filters);
        let extends = &walking[0].expected;
        let read = walker::read_window(
            &source,
            next,
            to,
            &groups,
            &mut chunk,
            &mut finalized,
            Some((extends.0, &extends.1)),
        )
        .await;
        let walker::VerifiedWindow {
            window,
            times,
            header,
            diverged,
            ..
        } = match read {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "marketplace chain index: a shared read failed; its members go on alone");
                for w in walking {
                    ends.push((w.member.slot, MemberEnd::Fallback { budget: w.budget }));
                }
                return ends;
            }
        };
        if diverged {
            // A stable bracket that finds the checkpoint on another branch:
            // evidence about every member's cursor. Nothing is committed;
            // each withdraws its publication and recovers in a pass alone.
            tracing::warn!(block = extends.0, stored = %extends.1, "marketplace chain index: the checkpoint a shared walk extends is on another branch; its members recover alone");
            let withdrawn = futures::future::join_all(walking.into_iter().map(|w| async move {
                let at = (w.expected.0, Some(w.expected.1.as_str()));
                let done = timed(deadline, chain_walk::withdraw(pool, &w.owner, at)).await;
                (w, done)
            }))
            .await;
            for (w, done) in withdrawn {
                let end = match done {
                    Ok(()) => MemberEnd::Regroup {
                        checkpoint: None,
                        solo: true,
                    },
                    Err(e) => failed(&w.member, e.end("withdrawing its publication")),
                };
                ends.push((w.member.slot, end));
            }
            return ends;
        }
        // The shared read is accepted (its commits may still fail): offered
        // once to the shadow, whatever each member's share.
        source.accepted(&AcceptedView {
            chain_id: served_id,
            from: next,
            reached: window.reached,
            reached_hash: &header.hash,
            groups: &groups,
            logs: &window.logs,
            times: &times,
        });
        // Each member's share, committed in the fixed order.
        let shares = route(window.logs, &filters);
        let mut committed = Vec::new();
        for (mut w, owned) in walking.into_iter().zip(shares) {
            let ix = w.member.index.clone();
            let expected = (w.expected.0, Some(w.expected.1.as_str()));
            let result = timed(deadline, async {
                let receipt = chain_walk::commit_window(
                    pool,
                    ix.as_ref(),
                    &w.owner,
                    expected,
                    &header,
                    &owned,
                    &times,
                )
                .await?;
                #[cfg(test)]
                ix.window_committed().await;
                Ok(receipt)
            })
            .await;
            match result {
                Err(e) => {
                    let end = e.end("its commit");
                    ends.push((w.member.slot, failed(&w.member, end)));
                }
                Ok(receipt) => {
                    receipt.record(&mut w.out);
                    w.expected.0 = w.out.indexed_to;
                    w.expected.1.clone_from(&header.hash);
                    committed.push(w);
                }
            }
        }
        walking = committed;
    }
    for mut w in walking {
        // The walk's requests are the group's, reported once by its caller;
        // a member's outcome counts only what its close spends.
        w.out.requests = 0;
        w.out.elapsed_ms = casts::millis(started.elapsed());
        let reached = casts::to_u64(w.out.indexed_to).unwrap_or(0) >= target;
        let checkpoint = Some(w.checkpoint(at.full_history));
        ends.push((
            w.member.slot,
            MemberEnd::Walked {
                close: reached.then_some(chain_walk::Close {
                    batch: None,
                    fold_since: w.fold_since,
                    remaining: w.budget.remaining(),
                    safe_head: safe,
                }),
                out: w.out,
                checkpoint,
            },
        ));
    }
    ends
}
