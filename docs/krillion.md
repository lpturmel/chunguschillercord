# Krillion

`/krillion-play` gives one ephemeral private play link per user and upstream puzzle. Repeating the command returns only the hours/minutes/seconds until Krillion resets. One public message mentions the user at creation, then edits itself with the game's actual round tier emojis and final score. No answers/prompts appear in public progress. Daily and weekly community boards show ranked gold/silver/bronze places.

The implementation is in this existing bot/webserver. It requires no installation for players, no extra bot machine, no new signing secret, and no extra domain in the supported deployment below. Player messages show scores and progress without verification disclaimers. Internal metadata records score provenance; browser-controlled scores are not cheat-proof server receipts.

## Supported deployment and configuration

A read-only Fly check on October 8, 2026 found **one** started `app` machine: `87e227f02ee944`, `yyz`, attached to existing volume `vol_rkg8lyo99dop0e24`. This change provisions/scales nothing. Supported production is that one selected machine with its existing `/data` database and port 8080. `fly.toml` uses one always-running machine and immediate deployments; use `--ha=false` to retain that topology. Brief deployment downtime is expected. Active-active replicated writers are not supported.

The game can use **`https://chunguschillercord.fly.dev`**. Current bot routes are `/health`, `/ready`, and `/discord/interactions`; the latter verifies Discord's Ed25519 signature and timestamp before any command. There are no browser login/admin routes or session cookies. Shared-origin dispatch exposes only these stateless bot routes and the bounded game proxy. Other bot routes, including any future browser/admin routes, are unreachable in this mode. Game scripts receive no bot/Turso credentials. If browser-authenticated features are added later, configure a separate bot/game origin before exposing them. A dedicated HTTPS game subdomain is optional hardening, not needed for the current bot.

The runner guard is deliberately small: only `KRILLION_ALLOWED_MACHINE_ID` matching Fly's `FLY_MACHINE_ID` can run Krillion, and an OS file lock beside the persistent database prevents two processes on that volume from running Krillion. Another machine, a local normal bot, or an unavailable lock disables **only Krillion**; other bot features continue. No remote SQL lease, HA topology, custom credentials, or startup wait is introduced. The file lock releases automatically on process exit. Update the allowed ID if the Fly machine is deliberately recreated. Local previews bypass this production guard and never deliver real Discord messages.

The following **nonsecret** values are currently in local `fly.toml`. Enabled/live-delivery and the dedicated channel were set in the checkout while this change was being tested; this implementation preserved those settings and did not deploy or change live configuration:

```toml
KRILLION_ENABLED = "true"
KRILLION_CHANNEL_ID = "1557453314231369909"
KRILLION_LIVE_DELIVERY = "true"
KRILLION_PROXY_ORIGIN = "https://chunguschillercord.fly.dev"
KRILLION_ALLOWED_MACHINE_ID = "87e227f02ee944"
KRILLION_TIMEZONE = "America/Toronto"
KRILLION_WEEKLY_MONDAY_TIME = "09:00"
KRILLION_DAILY_DELAY_MINUTES = "5"
DISCORD_REGISTER_COMMANDS_ON_STARTUP = "false"
KRILLION_AI_FALLBACK_ENABLED = "false"
KRILLION_AI_MAX_CALLS_PER_DAY = "10"
```

Set the required nonsecret `KRILLION_CHANNEL_ID` under `[env]` in `fly.toml`, or in your local `.env`. It must be a positive numeric channel ID different from the general `DISCORD_CHANNEL_ID`. **Every public Krillion message uses this one channel:** playing announcement, progress edits, final score, daily board and weekly board. There is no general-channel fallback or separate daily/weekly override; old split override names are ignored. Ephemeral slash replies still go privately to the invoking user. Missing, invalid or reused general-channel IDs disable only Krillion with an explicit startup log; regular bot updates continue.

Copyable configuration example (replace the placeholder; do not use it literally):

```toml
[env]
  KRILLION_CHANNEL_ID = "YOUR_KRILLION_CHANNEL_ID"
```

Keep the existing `DISCORD_CHANNEL_ID` for regular bot updates. Review the proposed Monday 09:00 America/Toronto schedule before rollout. Enable `KRILLION_ENABLED=true` to serve private play links. Keep `KRILLION_LIVE_DELIVERY=false` for dry run, then set it true when real announcements/edits/boards are intended. These are ordinary environment variables, not new secrets.

**Existing private secrets reused, with no new secret required:**

- `DISCORD_BOT_TOKEN`
- `TURSO_AUTH_TOKEN`

**Existing required configuration reused:**

- `DISCORD_APPLICATION_ID` — public application ID
- `DISCORD_PUBLIC_KEY` — public Discord request verification key, not a private signing key
- `DISCORD_GUILD_ID` — configured community; already present in Fly config
- `DISCORD_CHANNEL_ID` — regular bot updates only; never a Krillion fallback
- `TURSO_DATABASE_URL` — existing database origin; may already be stored as a Fly secret by convention
- `CHUNGUSCHILLERCORD_DATABASE_PATH=/data/chunguschillercord.db` and `PORT=8080` — already configured

If the public values above are already stored as Fly secrets, reuse them in place; do not rotate/recreate them. Existing Riot/Henrik secrets and unrelated bot settings remain as configured. Never paste tokens into logs or the game URL.

Optional **nonsecret** overrides:

| Variable | Default/meaning |
| --- | --- |
| `KRILLION_REPLACE_DELETED_MESSAGE` | `false`; optional one replacement, without a new ping |
| `KRILLION_BOT_ORIGIN` | Game origin; set a different HTTPS origin only for separate-host mode |
| `KRILLION_CONFIG` | Optional JSON path; ENV overrides it; not needed with Fly config |

Channel IDs must be positive snowflakes. When live delivery is enabled, startup reads Discord channel metadata to verify the dedicated channel belongs to `DISCORD_GUILD_ID`. No new scopes are requested. An invalid/unverifiable dedicated channel or unselected runner disables only Krillion; other invalid required production settings fail startup. With Krillion disabled, the game endpoints return 503 and normal bot routes continue. `/ready` indicates process initialization completed, not proof that the upstream game or a Discord channel is available.

## Exact targeted command registration

From this checkout:

```sh
cd /Users/lpturmel/dev2/chunguschillercord
python3 scripts/register-krillion-command.py --fly-app chunguschillercord --fly-machine 87e227f02ee944 --check
python3 scripts/register-krillion-command.py --fly-app chunguschillercord --fly-machine 87e227f02ee944
```

The first invocation is a read-only plan; the second registers just `/krillion-play`. `--fly-app` uses the already-installed/logged-in Fly CLI to read the existing machine's `DISCORD_APPLICATION_ID`, `DISCORD_GUILD_ID`, and `DISCORD_BOT_TOKEN` into memory. It never prints/persists credentials, installs software, provisions machines, or changes Fly configuration. `--fly-machine` chooses the verified existing machine; update that ID if it is intentionally recreated.

For a credential-bearing local environment, `python3 scripts/register-krillion-command.py --env-file .env --check` and then the same command without `--check` remain supported. Omit `--env-file` when all three variables are already exported. **This checkout's current `.env` contains only Turso settings**, so the original local command fails before a Discord request. Fly secrets do not automatically exist in the local shell. The corrected script names missing settings, reports safe Discord HTTP/code/invalid-field metadata, and tells operators to run `--check` before retrying an ambiguous write. Raw error bodies, headers, token-bearing URLs and credentials are never printed. `--dry-run` is offline and needs no credentials.

It GETs existing guild commands, PATCHes only this command's description/options if it exists, or POSTs one command if missing. It preserves existing permissions, global commands, and unrelated guild slash/context commands. It never bulk PUTs or DELETEs. Eleven mocked tests cover preservation, missing local settings, runtime lookup, sanitized errors and ambiguous confirmation. Keep `DISCORD_REGISTER_COMMANDS_ON_STARTUP=false`; Krillion is never registered at bot startup. The legacy `/krillion` handler is accepted if an old registration exists. A read-only October 8 diagnosis confirmed only `/keys` in the guild and `/krillion-play` absent. No registration was performed during implementation.

A deployment command, when rollout is authorized, is:

```sh
cd /Users/lpturmel/dev2/chunguschillercord
fly deploy --config fly.toml --ha=false
```

No deploy, Fly ENV/secrets/DNS/certificate change, provisioning/scaling, production DB test write, commit/push, or real Discord test post was performed. Back up the existing database/volume before the migration rollout. First deploy with live delivery off, register the target command, test privately with friends, then enable public delivery deliberately.

## Safe local preview

```sh
cargo run --locked -- --krillion-proxy-preview 116
```

Open the printed private URL. The loopback server runs the actual free daily game on `127.0.0.1:8788` through the same shared-origin route boundary used in production. Its database is `/tmp/chunguschillercord-krillion-proxy-preview.db` and desired dry-run messages are at `http://127.0.0.1:8788/_ccc/outbox`. The argument is a mock user; use a fresh positive number for a fresh round. Preview runs before dotenv and starts no real Discord registration/delivery or unrelated jobs, uses no production database, and prints its capability only for this explicit local test. Normal guest answer checks/completion statistics contact Krillion, without Discord identity. Preview signers are ephemeral and may reissue local test URLs; production's once-per-puzzle command is separate.

`--krillion-preview` runs a clearly labelled offline seven-question fixture on port 8787. It is not the real game. Mocked tests use local databases and loopback servers only.

## Puzzle identity and trust

Observed October 8, 2026: the public `/api/today` returns `date`, `dayNumber`, `resetsAt`, and seven prompts. Krillion uses America/New_York with its next midnight reset. The bot accepts a current puzzle only when its explicit reset matches that calendar, including 23/25-hour DST days. The leaderboard timezone does not redefine the daily key. Metadata is cached for at most 10 seconds, never beyond reset. Changed contracts fail closed.

Discord signatures bind user/guild/channel server-side. Each guild/user has one session per puzzle; successful private delivery or actual valid game use marks it delivered. A failed response releases only its matching delivery attempt. Later commands return only a reset countdown and no public notice. Completion and result identity cannot be selected by browser JSON.

Links use a random opaque session, expiry, and Ed25519 signature. They expire after 30 minutes or reset, whichever is sooner. Their signing key is deterministically derived, with domain separation, from the **existing bot token** so unexpired links survive restarts. No new Fly signing secret is needed; rotating the bot token invalidates outstanding links. This is a design choice for integrity/restart stability, not an inherent Fly requirement. A server-stored opaque token would be another possible design, but this working implementation does not need a rewrite.

The capability is placed in the fragment, removed from the address bar, kept in tab session storage for reload, and sent only to local game endpoints. It is not logged or forwarded upstream. A shared bearer link acts for its bound user: keep it private. Guest storage is partitioned per session; cross-device in-progress synchronization is not provided.

The bridge observes actual `krillion:game:v1` saved round results and the real `/api/today/complete` hook. Only date/tier/score data is reported, without answers/prompts. Accepted tier scores and monotonic prefixes are checked; completion is immutable; identical callbacks dedupe; conflicts and expired/puzzle-mismatched callbacks fail. The proxy now reserves a durable completion attempt before forwarding a recording request. Finalization requires a 2xx JSON response with the observed completion-statistics contract: a finite percentile from 0–100, nonnegative sample count and exactly 20 integer distribution buckets whose sum equals that sample. HTTP success alone is insufficient. The original status/body remain readable by the game. Explicit 4xx responses reject completion; 5xx, redirects, timeouts, malformed data and interrupted requests remain pending. Dates and expiry are checked before forwarding and again before persistence. Statistics-only `record:false` requests do not finalize a result.

An accepted attempt, immutable result and desired final message commit in one transaction. Repeated accepted requests return the exact cached response without contacting Krillion again. Changed replay payloads fail. The bridge's `/_ccc/complete` endpoint only reads server receipt status; it cannot create a result from a browser report. Reload shows the saved result or pending state. There is no observed upstream idempotency key or receipt lookup: uncertain acceptance is never automatically resubmitted, and requires operator reconciliation. An explicit rejection can retry the identical request. The response confirms that the endpoint accepted the request according to its current public contract; it contains statistics, not an independently verified score. This limit remains in internal provenance and this documentation, with no public verification label.

### Optional Responses fallback

The normal numeric completion path needs no AI. A fallback is implemented for the narrow case where Krillion returned valid accepted completion statistics but its submitted numeric score field is missing or incompatible. It cannot override explicit rejection, uncertain acceptance, an incomplete seven-round record, an expired/mismatched puzzle, or an existing result. Unknown/changed response semantics stay pending rather than using AI to bypass the acceptance check.

The same-origin bridge reads only the rendered result panel's `Dive #N complete` label, numeric score and seven-round count. It sends those five bounded labels/digits, including the current puzzle date, to the local fallback endpoint. It never sends questions, answers, Discord identity, capabilities, screenshots or unrelated page text to a provider. The server independently checks fresh upstream puzzle metadata and that seven monotonic stored round scores sum to the visible score. This is minimized DOM text extraction, not screenshot OCR or a cross-origin capture mechanism. Entirely changed markup or conflicting evidence stays pending.

`KRILLION_AI_FALLBACK_ENABLED=false` is the default. Enabling also requires an existing approved `OPENAI_API_KEY` in the server environment; none was available locally and no key was created. No live provider request or spend was performed. The provider path uses Responses Structured Outputs with strict required fields, `additionalProperties:false`, `store:false`, and fixed reviewed model `gpt-6-luna`, with `reasoning.effort="none"` for the bounded extraction and `service_tier="default"` for standard processing. Decisions is unnecessary for arbitrary-score extraction here. Provider output must match the already-checked finished/day/date/seven-round/score evidence exactly; refusals, incomplete or conflicting output stay pending.

Limits: one provider attempt per daily session, no retries (including timeouts/restarts), a durable global UTC-day budget defaulting to 10 with a hard maximum of 10, at most 2,048 bytes of prompt/evidence/schema plus framing, 256 output tokens, 12-second timeout, and 32 KiB response cap. Invalid budgets disable calls; `KRILLION_AI_MAX_CALLS_PER_DAY=0` disables them. Interrupted attempts become uncertain on restart. Internal audit rows contain evidence hash, model, state, score and token usage, not raw DOM text. Saved fallback results carry distinct internal provenance and use the same immutable-result/message queue.

At the published [GPT-6 Luna pricing](https://developers.openai.com/api/docs/models/gpt-6-luna), $0.10/M input and $0.50/M output, the conservative 3,072-input/256-output estimate is below $0.0006 per attempt and $0.006/day at the hard ten-attempt limit, including the published 1.25x cache-write input rate. Review current pricing before enabling. Structured output format follows [Responses documentation](https://developers.openai.com/api/docs/guides/structured-outputs). Mocked provider tests verify eligibility, conflicts, deduplication, budgets, restart handling and strict parsing; actual provider interoperability remains an opt-in rollout check.

## Messages, boards, and durability

One durable game outbox entry stores the Discord message ID. If the dedicated channel changes, old queued messages for a different channel are quarantined rather than sent or silently redirected; operators must reconcile those entries. Initial creation always says “@user is playing,” even if progress/completion reached the queue first. Edits coalesce to the latest version, wait at least five seconds, and suppress mentions; final score edits the same message. The first creation allows only the bound user's mention. Leaderboards also suppress all mentions.

Intent is persisted/pushed before a network call. 429s retry at their advertised delay. Interrupted/ambiguous edits retry the same ID; ambiguous creates are quarantined as `uncertain` and never repeated automatically. Operators must reconcile those against Discord before changing their state. Deterministic nonces provide additional limited-window protection, not indefinite exactly-once delivery. Deleted messages are quarantined by default; the optional replacement is limited to one, with a distinct nonce and no ping. Versions arriving during a send are retained for the next edit.

Daily boards wait for the actual puzzle close plus the configured delay. Weekly boards group puzzle opening dates in the community's Monday–Sunday calendar, wait for configured Monday time and all recorded puzzles to close, and catch up after restart. Unique guild/puzzle and guild/week keys prevent repeat boards. The leaderboard job checks once per minute; delivery checks every two seconds. Top 15 ranking is points descending, weekly completed days descending, then numeric Discord ID ascending. Equal points/days share competition rank; subsequent places skip. Missing days contribute zero; incomplete sessions have no result. Medals follow actual rank.

Migrations 0008/0009/0010 use the existing Turso library/schema tracker. Krillion changes and markers commit transactionally. The v8 upgrade preserves results and known message IDs, moves pending legacy score-only messages into the one-message queue, and quarantines uncertain legacy sends. For rollback, disable Krillion/live delivery, retain single-machine immediate deployments, roll back the binary and leave additive tables/columns in place. Do not drop result history or reverse ALTERs. Keep older Krillion behavior disabled until reviewed.

## Proxy limits and validation

Only `https://krillion.io` is an upstream. Free daily paths/public assets are allowlisted. Reveal/popularity require a valid daily capability and exactly one date matching that session. Redirects, denials, traversal, arbitrary upstreams/queries, paid/account/archive/friends routes and other methods fail closed. No bot credentials/caller cookies/Authorization or upstream cookies are forwarded. Bodies are 4 KiB max; upstream responses 8 MiB max (daily metadata and completion statistics 64 KiB); requests 15 seconds max. The proxy permits 30 shared in-flight HTTP requests, including assets and session/bootstrap endpoints. This is a request limit, not a player limit; one page can use multiple slots. It replaces the initial prototype value of eight, which had no capacity sizing evidence or upstream requirement. A busy semaphore still returns 429 with `Retry-After: 10` immediately; bounded queuing and cache fast paths are proposed separately. The independent limits of 120 requests/10 seconds globally and 30 POSTs/capability/minute remain. A supported simultaneous-player count has not been established by load testing. Only successful public assets are cached for one hour, at most 64 entries/32 MiB. HTML, APIs, private data, cookies and failures are never cached. Logs omit capabilities, answers, bodies and upstream error details.

Framing changes apply to proxied content only, allowing self, Discord and `*.discordsays.com`, while retaining unrelated security directives. Bot response policies remain intact. No WebSocket route is needed by the observed game, and no remote browser/WebRTC component exists. Public FAQ/privacy/free client were inspected; no public proxy prohibition was located. That is not a license grant/developer endorsement. The authorized local prototype makes bounded guest requests and does not redistribute a downloaded game package.

Validation: 94 Rust tests, eight browser-bridge unit tests and eleven mocked registration tests passed, using local databases, loopback upstream doubles and mocked Responses output. A Linux x86-64 musl release build and Fly config validation are checked separately in the final handoff. Three genuine seven-round public dive #85 runs completed locally; the response-confirmed run saved 60 points after upstream success and before displaying the receipt; the newer progress bridge saved 60 points with all seven emojis in one dry-run message (six accepted answers, one normal timeout). Desktop and 375px layouts rendered. No production posts were used to claim success.

The actual Docker image has not been built because its local daemon is not running. Live Discord create/edit behavior, real deployment/HTTPS routing, physical mobile touch and embedded Discord Activity launch remain rollout checks. Activity developer-portal mappings/SDK validation are still needed; see [Discord networking](https://docs.discord.com/developers/activities/development-guides/networking). Scores remain unverified, and upstream game updates require replaying a full round. AI remains off, so no provider cost was incurred; optional estimated limits are above. Normal hosting/Turso usage and guest game traffic remain resource costs.
