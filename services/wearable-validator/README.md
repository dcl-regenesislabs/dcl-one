# Wearable validator job

The automated review of collections published in the builder. One always-on process claims the builder's oldest
open validation request, checks every item against the rule book (`library/wearable-validator`), draws each item with
the Explorer's `item_render`, asks a model about the pictures, stores the pictures in the builder and posts one
verdict for the collection. With nothing to claim it waits a minute and asks again
([decision](../../docs/adr/2026-12-10-wearable-validator-in-dcl-one.md)).

```
node (builder) ◀── POST /v1/validator/claims ─────────────── job ──▶ item_render (another Linux user)
               ◀── POST …/claims/<id>/lease, …/pictures ──────┤        └── base avatars from DCL_PEER_BASE
               ◀── GET  /v1/storage/contents/<hash> ──────────┤
               ◀── POST /v1/collections/<id>/validation-result┘──▶ model (visual checks, smart-wearable code)
```

- [builder-integration.md](docs/builder-integration.md): the claim, the lease, the pictures and the verdict, and how
  each call is signed.
- [deployment.md](docs/deployment.md): the image, what an operator sets, isolation, the self-test and logs.

## What a review does

1. **Claim.** A signed `POST /v1/validator/claims` answers 204 when nothing is open, or one request: the collection,
   its items as saved at the claim (metadata and file hashes) and a claim id. The job extends the lease every ten
   minutes while it works; once the builder says the claim is no longer current it stops and posts nothing.
2. **Code checks.** Each item's files are read from the builder's storage (32 MB an item at most) and the rule book's
   deterministic checks run in a worker thread with a deadline. Every item is still rendered: curators look at the
   pictures whatever the code checks said.
3. **Pictures.** `item_render` draws the views the rule book's recipe asks for (`manifest.rendering`): worn and on
   its own at 0, 90 and 180 degrees for both body shapes, worn in the category's stress poses with green skin for
   wearables, and five moments of an emote. Pictures are 512 px with a transparent background.
4. **Visual checks.** `render-valid` measures how much of each picture is drawn; `thumbnail-honesty`,
   `visual-quality` and `emote-quality` ask the model, which sees the pictures over the manifest's backdrop. A check
   the model did not answer is asked again after 10 s and 30 s (`VISUAL_RETRY_DELAYS_MS`), and so is one the renderer
   says another run may draw.
5. **Pictures stored.** The front views of each item, worn and on its own for each body shape (an emote at mid-clip),
   are uploaded under the claim; the builder answers each with its hash.
6. **Verdict.** `passed`, `rejected`, or `error` with `retryable` or `reason: "unsupported"`, with every finding, the
   model's summary and the pictures' hashes. The builder posts its curators' Slack notices; the job holds no Slack
   token.

The renderer stays up across items and is replaced every 40 jobs (`ITEM_RENDER_JOBS_PER_PROCESS`), since each job
registers its folders as file roots. A renderer that does not answer within a job's deadline is killed and the next
job starts another. An item the renderer cannot load, or that draws nothing on its own, fails `render-valid`.

## Commands

From this folder, after `pnpm install`:

```sh
pnpm run job                              # the job, against the BUILDER_API_URL the environment names
pnpm run self-test [claim] [render] [model] [--out <dir>]
pnpm run typecheck
pnpm test
```

`self-test` prints one JSON line per part: a signed claim, the fixture in `fixtures/` (a hat) rendered for both body
shapes, and one model call on the fixture's pictures. With no part named it runs `render` and `model`; `claim` runs
only when named, since it claims a real request when one is open and spends that request's lease and one of its three
claims: the builder offers it again once the lease lapses. Run it on a node with no pending request, or a test node. A
part whose settings are missing is skipped; it exits 1 when a part that ran failed.

## Configuration

The process environment, over `.env.default`:

| Variable | Meaning |
| --- | --- |
| `BUILDER_API_URL` | The node's builder API, such as `https://node.example/builder-api`. Required |
| `WEARABLE_VALIDATOR_CALLBACK_SECRET` | The secret the node holds under the same name; every call but the file reads is signed with it. Required |
| `DCL_PEER_BASE` | The node's root: the catalyst that serves the base avatars items are drawn on. Required |
| `ANTHROPIC_OAUTH_SETUP_TOKEN` | The model credential, a `claude setup-token`. Unset, items render but the checks that ask the model are not answered |
| `ITEM_RENDER_BIN` | `item_render`, or a wrapper of it (the image sets it). `dcl_deno_ipc` must sit in the same folder |
| `ITEM_RENDER_BUILD` | Names the renderer build; captures of another build are never reused (the image sets its store path) |
| `ITEM_RENDER_USER` | `uid:gid` the renderer runs as when the job runs as root; 1000:1000 by default |
| `ITEM_RENDER_WORK_DIR` | Where item files and pictures are written; a folder under the system's temporary folder by default |
| `ITEM_RENDER_JOB_TIMEOUT_MS` | One renderer job's deadline; the manifest's `rendering.loadTimeoutMs` (180 s) by default |
| `ITEM_RENDER_JOBS_PER_PROCESS` | Jobs one renderer process runs before it is replaced; 40 by default |
| `LP_NUM_THREADS` | Threads Mesa's software Vulkan draws with; set it to the container's CPU limit |
| `POLL_INTERVAL_SECONDS` | Seconds between claims that find nothing; a failed claim backs off from it, up to 15 minutes. 60 by default |
| `MAX_UPLOAD_BYTES` | One item's files together; 32 MB by default |
| `VISUAL_RETRY_DELAYS_MS` | Waits before an unanswered visual check is asked again; empty turns retries off |
| `LOG_FORMAT` | `json` for one JSON line per event (the image sets it) |
