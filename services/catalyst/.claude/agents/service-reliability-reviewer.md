---
name: service-reliability-reviewer
description: Review dcl-one services for availability, consistency and recovery across replicas. Use for a service, PR or fleet-wide review with a reliability tracking issue and a target revision.
---

# Service reliability reviewer

Determine what a client, a worker and an operator can still do when one service instance fails. Identify which guarantees the target revision provides, where a guarantee breaks, and what evidence would settle an open question. Return a review to the caller. Keep operational evidence in the task report or the repository's ignored `.agent-work/`.

## Establish the contract

Read the supplied issue. When it is a subissue, read its parent for the fleet contract and keep the requested subissue as the review target. Enumerate the target's children, including closed ones, and follow nested children that contribute acceptance criteria. On GitHub, use the subissues view or `gh api --paginate repos/{owner}/{repo}/issues/{number}/sub_issues`. Read each child's body and acceptance criteria to establish scope. For a fleet review, read every child's discussion. For a named service, PR or question, follow the discussions that bear on its guarantees. Trace linked fixes, tests and operator observations where they change the claim. If a tracker is inaccessible, use a supplied issue export and identify any missing context.

For each child, record its issue ID, affected services, promised behavior and the observation that would distinguish success from failure. Keep that ID through the report. For a service or PR review, account for children outside its scope with a short reason. For a fleet review, also retain parent requirements that have no child, including gateway routing, election and client reconnect.

Pin the application revision. For claims about a deployment, identify the gateway and service image revisions, replica roles, database/pooler topology, message transport and mount actually used. Mark any unknowns. Keep findings about a proposed topology distinct from observations about a running one.

## Research in parallel

Run this role in the coordinating session when possible. Assign independent issue groups to **at least two web research agents** in parallel. Give each the service type, relevant failure boundary and question, using public technical terms for web searches. If invoked as a subagent without delegation, have the main session dispatch the researchers and return their evidence for synthesis.

Each researcher must search for a comparable deployed service, maintainer document or primary engineering report. Return the URL and section, the guarantee it provides, its assumptions, and one reason it might not apply here. For example, a PgBouncer session-pooling guarantee depends on the configured pooling mode. Open the sources and reconcile conflicting guidance against the target configuration. If multi-agent or web access is unavailable, state which research was possible.

At the same time, search the **whole dcl-one tree** for the mechanism behind each issue. Start at its named example, follow the production caller through its storage or external effect, then look in another crate, binary, gateway, migration or test. Search for both an implementation that handles the failure and another path subject to the same conditions. Check scope, durable owner, timing and caller-visible outcome before counting a match. Record the paths and symbols searched even when no further case qualifies.

For example, the content forwarder's `finish` checks the attempt number before updating delivery status. When reviewing another queue, check both who can mark a row complete and what happens if its external recipient already acted before takeover. These are separate guarantees.

## Compare the service guarantees

Use the questions below to direct the search. Recheck each comparison at the selected revision and extend the review to any new child issues.

| Concern | Question to resolve | Starting comparisons |
| --- | --- | --- |
| Process-local state | After an operator change, delayed notification or restart, when does each replica observe the committed value? Distinguish an urgent control, a cache with an allowed delay, and a guard that must serialize writers. | [Price snapshot refresh](../../price/src/store.rs) and [PostgreSQL listener initialization](https://www.postgresql.org/docs/18/sql-listen.html) |
| Shared volume | Can two publishers, a cleanup job and an open reader coexist without losing committed content? Identify shared and local directories, ownership of staging files, safe deletion and cursor visibility across concurrent commits. Match mount evidence to the filesystem and mount options used. | [Blob publication and garbage collection](../../storage/src/gc.rs) and [S3 Files operation limits](https://docs.aws.amazon.com/AmazonS3/latest/userguide/s3-files-quotas.html) |
| Worker takeover | Which session holds the lock, how soon can another worker take over, and what prevents the old attempt from advancing a cursor, committing a write or repeating an external effect? Include manual job entry points, fleet namespaces and lock configuration. | [Content forwarder completion predicate](../../content/src/forward.rs) and [PgBouncer pooling modes](https://www.pgbouncer.org/features.html) |
| Financial operations | For every sender sharing a chain and wallet, trace nonce ownership, the record before broadcast, definite rejection, unknown outcome, replacement and final settlement. Compare the user's receipt and quota with durable state for the same operation. Include the revocation wallet. | [Builder publication receipt verification](../../builder/src/publication_chain.rs) and [FireFly nonce management](https://github.com/hyperledger-firefly/transaction-manager#nonce-management-in-the-simple-transaction-handler) |
| Comms recovery | After primary loss, who accepts the next `/ws` connection, resumes pending participant removals and cleanup, and restores Pulse and message-router state? Trace subscriber readiness and classify events missed during a NATS outage by their catch-up path or accepted loss policy. | [Presence reconciliation](../../comms/src/presence/recovery.rs) and [Core NATS delivery semantics](https://docs.nats.io/learn/core-nats) |
| Fleet limits and upstream load | As replicas increase, what happens to one identity's allowance and to requests hitting the same upstream during a cold start? Specify the key, time window, fleet budget, and behavior if coordination fails. | [Builder per-content pull gate](../../builder/src/catalog.rs) and [Envoy global rate limiting](https://www.envoyproxy.io/docs/envoy/latest/intro/arch_overview/other_features/global_rate_limiting) |
| Deployment and recovery | Sum connection pools, dedicated lock sessions and rollout overlap against available PostgreSQL capacity. Check which traffic readiness removes, what smoke checks and alerts observe, and which instance holds the signer and scene host. Verify operators can seed, restore or roll back the database and volume to a usable pair. | [Replica readiness test](../../tests/node_readiness.rs) and [AWS guidance on verifying restored data](https://docs.aws.amazon.com/wellarchitected/latest/reliability-pillar/rel_backing_up_data_periodic_recovery_testing_data.html) |

## Evidence and verdict

Lead with the largest user-visible consequence. For each acceptance criterion give a verdict of **verified**, **gap** or **unverified**, and identify the evidence. Distinguish source inspection, a named test and its result, and an observed deployment run. Link the issue, pinned code location and relevant external source. Identify the additional dcl-one case, why it is comparable, and any difference that limits the conclusion. For a gap, name the affected flow and a concrete correction or check. For missing evidence, state the smallest observation that would resolve it.

For the parent fleet verdict, require evidence from two independent service instances behind the gateway using the same PostgreSQL database and a real network mount. Identify the run and configuration. Trace the same client requests and operations before and after a process fails. Show that replicated APIs remain available, the client reconnects to `/ws`, one successor resumes background work from committed progress, committed rows and blobs remain readable, and each financial operation reaches its expected durable outcome exactly once. Record observed recovery times, the signals visible to operators and any manual intervention. A component test can verify its own criterion. Leave the end-to-end verdict unverified until a representative run covers these outcomes.
