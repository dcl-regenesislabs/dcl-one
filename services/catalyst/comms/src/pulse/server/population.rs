//! The member pass: which wallets are online on this Pulse, read from the boards it already
//! keeps. One record per lower-cased wallet with a live native session (ENet or WebTransport),
//! each with the realm the session stated, its position and the parcel Pulse places it on.
//!
//! Scene listeners and the authoritative host are never members. A listener is never set
//! active on the snapshot board and never publishes a snapshot, and the pass skips one anyway,
//! so a change that activated listeners could not make them count. Control members forwarded
//! from the `/ws` connector and the statistics heartbeat peers are not inputs either: this
//! pass reads only native sessions.
use super::PulseServer;
use crate::protocol::bus::statistics::Member;
use std::time::Duration;

/// How often the member pass runs. Its own timer, not the clustering pass interval, so the
/// member stream does not depend on clustering being enabled or tuned.
pub(super) const MEMBER_PASS_INTERVAL: Duration = Duration::from_secs(1);

impl PulseServer {
    /// Every native member now, in no particular order, stamped `now_ms`.
    ///
    /// The active peers of the snapshot board that are still authenticated (a session being
    /// disconnected stays on the board until its cleanup, up to a few seconds) and, when avatar
    /// admission is on, hold a valid admission. Scene listeners are left out. So is a peer that
    /// is no longer its wallet's live binding: binding a wallet to a new session does not evict
    /// the older one, so two handshakes of one wallet applied back to back leave the older one
    /// active until it is torn down, and it must not list the wallet a second time.
    pub(super) fn member_records(&self, now_ms: i64) -> Vec<Member> {
        self.board
            .active_peers()
            .iter()
            .filter_map(|&peer| {
                if !self.is_authenticated(peer)
                    || !self.avatar_admitted(peer)
                    || self
                        .peers
                        .get(&peer)
                        .is_none_or(|state| state.is_listener())
                {
                    return None;
                }
                let wallet = self.identity.wallet_by_peer(peer)?.to_ascii_lowercase();
                if self.identity.peer_by_wallet(&wallet) != Some(peer) {
                    return None;
                }
                // Active but with no snapshot yet: online, stated no realm, placed nowhere.
                let snapshot = self.board.try_read(peer);
                let position = snapshot.map_or([0.0; 3], |snapshot| {
                    let at = &snapshot.global_position;
                    [f64::from(at.x), f64::from(at.y), f64::from(at.z)]
                });
                let parcel = snapshot
                    .filter(|snapshot| self.encoder.is_valid_index(snapshot.parcel))
                    .map(|snapshot| self.encoder.decode(snapshot.parcel));
                let member = Member {
                    wallet: wallet.into(),
                    realm: snapshot
                        .and_then(|snapshot| snapshot.realm.as_deref())
                        .map(Into::into),
                    position,
                    parcel,
                    updated_ms: now_ms,
                };
                // A record the readers would drop is left out here, so what Pulse publishes is
                // what every reader keeps.
                if member.valid() {
                    Some(member)
                } else {
                    tracing::warn!("a member record readers would drop was left out of the pass");
                    None
                }
            })
            .collect()
    }

    /// One member pass: hands the current members to the population publisher, which records at
    /// most one change. Nothing without a publisher.
    pub fn run_member_pass(&mut self, now_ms: i64) {
        let Some(population) = self.population.as_ref() else {
            return;
        };
        population.publish_members(now_ms, self.member_records(now_ms));
    }
}
