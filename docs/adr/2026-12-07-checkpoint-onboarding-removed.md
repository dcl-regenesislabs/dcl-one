# Checkpoint onboarding is not a node feature

- Status: Accepted
- Date: 2026-12-07

## Context

Checkpoint progress and reminder queries have no product requirement in the
node. Keeping their routes and event side effects retains email-linked
progress and a second consumer of login events without serving a deliverable.

## Decision

- Serve neither `POST /onboarding/checkpoint` nor
  `GET /onboarding/pending-nudges`, nor
  `POST /events-notifier/forward-onboarding-checkpoint`.
- Keep login and cached-login events in the ordinary Segment event pipeline,
  with the existing signature and login-chain checks, retention and consumers.
  They record no onboarding progress. OTP verification is not a supported
  event type. Account sign-in and the new-account lobby are independent of
  checkpoint progress and remain supported.
- Sign-in pages emit ordinary authentication analytics, including OTP success,
  failure and resend events, without checkpoint progress or personal data.
- Keep no onboarding state or API-key configuration in the application.
  Fresh databases contain no checkpoint relation or its indexes.
- Preserve existing progress during additive schema migration. Delete it only
  through `schemas/releases/onboarding-checkpoints-retired.sql` after every
  old API replica and external checkpoint sender and reminder poller has
  stopped, the retirement step is recorded, and a restorable backup exists.
  Require an explicit session acknowledgment; the step ledger cannot prove
  a complete rollout. The release locks and drops only the checkpoint table,
  with no cascading deletion. Run that release when its prerequisites hold;
  until then, operators must expire rows at `reached_at` plus 30 days under
  the existing retention policy, including during rollout. Retirement grants
  no new retention window and the additive step deletes no data.

## Consequences

Calls to the removed routes return 404. Clients and delivery destinations
must stop calling them; the node sends no onboarding reminders. Other login
event consumers continue to read `social.client_events`.

The data release is irreversible without the backup. A rolling deployment
keeps the unused table until its prerequisites hold; no database is reset.
[DATABASE.md](../../DATABASE.md#checkpoint-storage-retirement) specifies the
release command and retry behavior.
