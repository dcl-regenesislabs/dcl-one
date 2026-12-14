# Event attendance badges progress through import and backfill

- Status: Accepted
- Date: 2026-12-05

The node does not sync event attendance into badges. Progress of the event
attendance badge (`event_enthusiast`) comes only from the database import and
the admin backfill. This records a current limitation, not a decision to drop
attendance badges: automatic sync stays open work.

## Context

- The badge processor (`services/catalyst/social/src/badges/jobs`) grants the
  evaluated badges from `social.client_events`, `content.deployments`, the
  Polygon shop logs and the creators' and referral recounts. The presence flow
  (`services/catalyst/social/src/badges/presence`) grants badges configured in
  `social.presence_badges` from verified LiveKit joins and leaves. Neither
  reads events or their attendance.
- `event_enthusiast` and the one-time event badges (`music_festival_2024`,
  `halloweeks_2026` and the others `backfill::kind` lists as `OneTime`) have no
  evaluator (`evaluators::EVALUATED`). They are granted through
  `POST /badges/{id}/backfill` (`services/catalyst/social/src/badges/backfill.rs`),
  whose `event_enthusiast` registries carry `eventsAttended` entries
  (`eventId`, `eventName`, `firstVisitAt`, `timeSpentInSeconds`) computed
  outside the node, and through the console's single grant and revoke.
- `explore.event_attendance_local` holds RSVPs (`going`), not presence at an
  event, so it cannot count attendance on its own.

## Decision

- Until an attendance source is designed, normal `event_enthusiast` progress
  ingestion uses these two paths:
  - the `user_progress` step of `tooling/migration/migrate.py run badges`,
    which carries each wallet's stored progress document, `eventsAttended`
    included (`tooling/migration/sources/badges/MAPPING.md`);
  - an operator's backfill, authenticated with the `CATALYRST_BADGES_ADMIN_TOKEN`
    bearer and merged with the stored progress under the progress lock.
  An administrator can also grant or revoke a badge explicitly; that corrects
  a player's state without measuring attendance.
- A one-time event badge may instead be granted automatically by a
  `social.presence_badges` row for its scene or world and time window: the
  presence engine treats a one-time import as replaceable
  (`presence/engine.rs`, `invalid_reason`). No route writes that table; the
  import or a database write adds the row.
- `event_enthusiast` cannot use presence configuration: it is tiered and owned
  by its backfill merger, so the presence engine refuses it as evaluated
  elsewhere.

## Consequences

- After cutover, a player who attends an event gains no `event_enthusiast`
  progress until an operator runs a backfill computed elsewhere.
- Imported progress resumes as stored: a later backfill merges its
  `eventsAttended` with the imported document and never takes back earned
  tiers.
- Next work: an attendance source on the node. One candidate counts verified
  LiveKit joins and leaves (the stream the presence flow queues in
  `social.presence_events` and deletes once applied) in an event's scene or
  world during the event's window from `explore.event`, deduplicated per
  event, and feeds the same merge the backfill uses. Its thresholds, its handling of recurring
  events and worlds, and whether it replaces the backfill are undecided and
  need their own ADR.
