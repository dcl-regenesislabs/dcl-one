# ADR: Locally published entities are handed to abgen by direct invocation

- Status: Accepted
- Date: 2026-12-01

## Context

Scenes, wearables and emotes are converted to asset bundles by abgen, an external generator that
runs as an AWS Lambda function. The function reads an entity from a content server's address and
writes its bundles. It has to learn which entities this node published itself: an entity synced
from another catalyst or mirrored from another worlds server is that server's to convert.

The node already commits each local publish in one database transaction and announces it on the
`new_deployment` and `world_authority` channels. It has no message-bus client for the hand-off and
needs none: one function receives the work.

## Decision

**The node hands a locally published scene, wearable or emote to the abgen function by invoking it
directly.** An operator turns the hand-off on with one setting, `ABGEN_LAMBDA_FUNCTION`, the
function's full ARN. Empty, it is off under every node posture. It requires `PUBLIC_URL`, which
builds the content address the function receives; the node refuses to start with the setting and
no `PUBLIC_URL`, or a value that is not a Lambda function ARN, or no AWS credentials.

**The queue is a Postgres table, `ops.abgen_conversion`, one row per entity.** A leased job
(`abgen-conversion`, one `serve` process) fills it with a reconcile over `content.local_entities`
with `content.deployments`, and over `worlds.world_scenes` rows with no `mirror_source`. The
publish path is not changed. The job wakes at once on the node's own notifications and also
reconciles every minute: a notification only wakes it, and the reconcile reads the tables. Entities
synced from other catalysts and mirrored worlds are never queued.

**One send is one asynchronous Lambda invocation.** A signed `POST` (AWS Signature Version 4,
`X-Amz-Invocation-Type: Event`) carries `{"entityId", "contentServerUrl", "satellite": false}`:
`<PUBLIC_URL>/content` for a Genesis entity and `<PUBLIC_URL>/worlds-content-server` for a world
scene. Lambda answers 202 once it queued the event. The node sends one request at a time. 429, 5xx,
a timeout and a transport error retry with a doubling delay up to 12 attempts; any other answer
ends the row `failed` with its body kept. The request is signed in the process, without an AWS
SDK. Credentials come from the container credentials endpoint that EKS Pod Identity provides,
else from `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`.

**The node publishes to no message bus.** Delivery is a call to the function that converts.

**The job asks abgen to skip its map record (`satellite: false`).** This node's content is not the
canonical map source, so an entity it converts must not write the map's satellite record.

## Consequences

- The invoking role needs permission to invoke the function, and the function must allow it. Both
  are deployment configuration.
- The function must honor `satellite: false` before the setting is turned on anywhere.
- A terminal row is kept, since deleting a sent row would queue the entity again. The table is at
  most the node's local entity count. An operator requeues a `failed` row by updating it.
- A deploy to the write API records `content.local_entities` provenance for a scene only, so a
  wearable or emote is queued once its deploy records provenance too.
- Sends are serial and bounded by 100 queued entities for each source per pass, so a node with a
  backlog does not flood the function.
- The `abgen_conversion_*` series report sends by outcome, the open rows and the oldest open row's
  age ([metrics](../../services/catalyst/docs/metrics/abgen.md)).
