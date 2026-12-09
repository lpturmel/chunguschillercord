# WoW Retail keystone recorder, companion and /keys

Only the owner installs the addon and companion. Friends whose keys arrive through
BigWigs/LibKeystone need no additional installation. Own keys are sampled every
60 seconds and after relevant events; received party/guild broadcasts are recorded.
The companion checks SavedVariables every 10 seconds. WoW saves them only after
a safe `/reload`, logout or clean exit, so unflushed changes will not appear.
Friends must be online and broadcasting; this cannot fetch offline or unseen keys.

## Private configuration and installation

From the repository root, create ignored runtime files from the safe examples:

```sh
cp config/league-valorant-rank.example.ron config/league-valorant-rank.ron
cp config/wow-keystones.example.json config/wow-keystones.json
cargo build --locked
./target/debug/chunguschillercord --keystones allowlist add 'Exactname' 'Exact Realm'
python3 scripts/install-wow-addon.py
python3 scripts/install-wow-addon.py --check
```

Replace the fictional rank settings only if using the existing rank workers.
Every keystone entry requires exact character AND actual realm. No party or guild
roster automatically grants consent. ASCII case is ignored; realm spaces,
apostrophes and hyphens normalize. Unicode letters remain exact: no accent folding,
connected-realm inference or fuzzy match. An empty allowlist denies everything.
The **only maintained allowlist** is ignored `config/wow-keystones.json`.
The installer generates `Allowlist.lua` and its identity revision; the companion
publishes a derived consent manifest to the existing Turso database. `/keys` reads
that manifest, so the backend has no separately maintained character list.
The installer backs up this addon and the source; it never edits other addons or
SavedVariables. Load the new addon/config when safe in WoW.

To adopt existing user edits in installed Lua exactly, once:

```sh
python3 scripts/install-wow-addon.py --adopt-installed-allowlist
```

This reads only a restricted literal Lua grammar, never executes Lua, and preserves
name/realm spelling and order. Independent later Lua edits cause the installer and
companion to refuse uploads rather than silently erase or diverge from them. Adopt
those edits explicitly, then maintain JSON. The public example remains empty.

The addon filters before persistence. The companion safely parses the limited Lua
data grammar without executing Lua, validates fields/timestamps and rechecks
consent at the database write boundary. Backups, escaping symlinks and files outside
Retail account SavedVariables are rejected. Existing ignored `.env` is loaded in
place; use established TURSO_DATABASE_URL/TURSO_AUTH_TOKEN, never paste credentials
into chat. There is no alternate database service or credential provisioning.
The default local cache is the existing client's /tmp/chunguschillercord.db;
CHUNGUSCHILLERCORD_DATABASE_PATH selects the established persistent bot cache.

## Local application

```sh
./target/debug/chunguschillercord --keystones status
./target/debug/chunguschillercord --keystones preview
./target/debug/chunguschillercord --keystones import
./target/debug/chunguschillercord --keystones show
./target/debug/chunguschillercord --keystones report
./target/debug/chunguschillercord --keystones watch
```

`status` and `preview` are offline; `import` writes once through the existing Turso client;
`show` reads latest allowed rows; `report` previews the exact `/keys` message
without starting Discord; `watch` imports flushed files every 10 seconds. Stop
watch with Ctrl-C or launch `scripts/Keystone Companion.command` in Terminal. The
launcher always runs an incremental build, so it cannot silently use an old binary.
Use --retail PATH, --saved-variables PATH or --allowlist PATH for explicit paths.
Only actual Retail account SavedVariables/CCCKeyRecorder.lua is accepted.

Migration 4 creates wow_keystone_snapshots using the existing migration tracker.
Migration 6 stores the derived consent manifest; migration 7 stores own-key
availability separately. Neither rewrites snapshot history.
Rows are retained as history, unchanged imports are idempotent and conflicting
identity/time/source repeats roll back. Latest selection orders by observation,
with OWN winning source ties. A newer no-key observation suppresses an older
positive key. Weekly reset expires the snapshot. Older than six hours is a stale
heuristic, not proof of disappearance; stale pre-reset keys are marked unverified.

```sh
./target/debug/chunguschillercord --keystones allowlist list
./target/debug/chunguschillercord --keystones allowlist remove 'Exactname' 'Exact Realm'
python3 scripts/install-wow-addon.py
```

Reinstall after source edits and safely reload/login when convenient to update the
running addon. Each companion pass rereads JSON, publishes consent even if no file
has been exported, and revalidates before uploading. If generated files diverge,
snapshot uploads pause; revocations still propagate to the database manifest.
Removal hides retained historical rows without deleting them. A running old addon
can still record its old list locally until reloaded, but the updated importer and
backend deny revoked identities immediately after consent sync. Additions require
the running addon to load the new generated list before it can record those keys.

```sh
./target/debug/chunguschillercord --keystones sync-allowlist
./target/debug/chunguschillercord --keystones show
```

`sync-allowlist` updates only derived consent, not key history. Status distinguishes
source allowed count, flushed exported count, upload-eligible/blocked/unconfirmed
records, generated disk revision and loaded export revision. `show` distinguishes
allowed identities from characters having a latest snapshot: six allowed and one
database character does not mean consent is limited to one. Legacy exports cannot
prove which allowlist is loaded; a safe reload/flush adds that revision evidence.

The existing deployed backend needs **one separately authorized rollout** of this
code before `/keys` uses shared consent. After that, future JSON edits plus companion
sync require no backend deployment or separately copied private roster. Do not
maintain a separate server-side allowlist. Explicit --allowlist/environment paths
select the canonical source for this installation; do not run competing companion
writers using divergent sources.

## Unknown readings and confirmed no-key

Own-key sampling waits for world entry and settled bag events. A verified keystone
item link supplies the level/map, including replacements when the own API is cached.
Missing bag data or partial API/link values set availability to `unknown` without
changing the last verified key or its observation time. Logout preserves that
reading and records only the flush time; it does not resample unloading APIs.

Settled bags containing no keystone must be checked again after two seconds before
recording `0/0`; a stale positive API pair requires five seconds. Any bag change
invalidates that pending confirmation. This allows genuine consumption/removal to
clear a key while preventing an unavailable API from manufacturing absence.
These rechecks use supported bag APIs; no gameplay action is automated.

The importer requires matching explicit `ownState=absent` metadata at the same
observation time for new own `0/0` exports. Legacy/unconfirmed own zeros are skipped
and reported as unknown, rather than overwriting the last verified database key.
Older positive exports remain compatible. Unknown quality is stored separately;
`/keys` labels the last verified positive key unavailable, while a newer confirmed
zero suppresses it. Weekly reset still expires keys. Historical rows are unchanged.
Quality and key data reach the companion only after a normal WoW save, not live.

## Discord

`/keys` replies with dungeon, level, character, realm and relative observation
time, ordered by level. It selects the latest record BEFORE filtering no-key/reset
states, excludes removed/unlisted/unseen characters and marks stale keys. It
explains the 60s/10s sampling and safe flush requirements in every report.
Text is escaped, mentions are disabled and large lists include an omitted count.
Bulk key reads use three independent local replica connections created before
background jobs start. One completion-relative pull runs every 30 seconds; retries
back off after completed failures. Requests never call SDK connect, stats or pull.
The native SDK shares a sync mutex for those operations, so waiting for a remote
pull inside a request can exhaust the Discord deadline. Brief apply/checkpoint Busy
errors retry the entire SELECT and row materialization up to four times; partial rows are discarded.
A successful refresh (including no changes) updates cached health. After 90 seconds
without a completed refresh, reports withhold snapshot data. Each report shows the
last successful replica refresh separately from the addon's observation timestamps.
A small authoritative consent SELECT runs after local materialization, immediately before rendering;
consent is never cached for those 90 seconds, and consent failures withhold all data. Eligible identities come from the same consent table in the replica, rather than a separately maintained backend roster.
Thus revocation remains effective even while the bulk-data replica is stale.

A 20-second watchdog marks a stalled pull but leaves that one operation running;
Turso 0.8.1 does not document safe pull cancellation. It never starts an overlapping
replacement pull. SDK statistics/checkpointing belong to the refresh worker, not
request handlers. Checkpoints are attempted above 8 MiB WAL only when readers are
idle. Existing rank writer locking and push acknowledgement behavior are preserved.
Current cached migration metadata avoids unnecessary startup pull/push; a new or
outdated cache still needs cloud initialization. This does not make unflushed WoW
SavedVariables live.

A deferred reply permits up to 20 seconds for consent/read work; validation,
refresh-age and deadline failures return a generic error instead of presenting
unverified cache data. Logs distinguish bounded deadline failures from SQL/consent
errors without response bodies or credentials. The existing
60-second per-user/per-command cooldown applies.

Use existing Discord application ID, public key, bot token and DISCORD_GUILD_ID
in the authorized backend environment. `/keys` is disabled without a guild ID;
signed requests must contain a member of that same server. DMs/other servers are
denied. A linked League/Valorant player is not required for `/keys`.
Keep the established HTTPS interactions URL ending in /discord/interactions.
The read-only --discord-registration-info backend CLI returns nonsecret app/server
IDs for the bot's existing configured channel; it never prints its token.

Fly uses the existing app/volume, matching Bookworm image stages and stable Turso
0.8.1. Its config disables automatic startup registration with
DISCORD_REGISTER_COMMANDS_ON_STARTUP=false; other launches retain existing default
behavior unless disabled. After verifying backend readiness, register ONLY /keys:

```sh
python3 scripts/register-keys-command.py --application-id APP_ID --guild-id SERVER_ID
```

The helper uses the existing DISCORD_BOT_TOKEN environment or a hidden interactive
prompt. --dry-run prints URL/payload without credentials or network. It uses the
[official guild-command POST upsert](https://docs.discord.com/developers/interactions/application-commands#create-guild-application-command),
preserving unrelated commands instead of bulk-overwriting them. No secret is stored
or printed. Live registration and actual invocation are separate from local tests.

## Verification

Run cargo test --locked, lua scripts/test-wow-addon.lua,
python3 scripts/test_keystone_allowlist.py and the installer --check.
Tests use synthetic temporary fixtures, covering malformed/executable data, sizes,
unsafe paths, consent, wrong/ambiguous realms, exact Unicode, no-key/reset/stale,
updates/repeats/rollback, latest source precedence, dynamic consent, corrupt rows,
format limits and signed-request guild denial. No synthetic keys are uploaded.

For owner end-to-end QA, launch Retail through Battle.net Play, stay outside combat
and active instances, compare /ccckeys with the own API and /key, safely flush,
then preview/import/show/report. Verify observed dungeon/level, reset and freshness.
A real no-key state is valid; never fabricate a positive key. Private live exports,
rosters and detailed QA evidence are kept outside Git publication.
