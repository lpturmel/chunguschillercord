# Mythic+ team run snapshots

The backend has an opt-in Raider.IO collector sharing the existing `BotDatabase`
and Turso configuration. Migration 5 creates `wow_team_runs`; no parallel database
or service is provisioned. The CLI modes exit before Discord and scheduled rank
jobs initialize. The six-character run consent file is independent of the WoW
keystone addon consent file: this feature does not broaden addon uploads.

## Setup and operation

Keep the actual consent file ignored at `config/wow-team-runs.json`. The local
checkout already has the user-confirmed six identities. A fresh installation can
copy `config/wow-team-runs.example.json` and replace its fictional characters with
explicitly consented region, name and realm values. Exactly six distinct entries
are required, including `target`; a completed run qualifies only when all five
participants are distinct roster entries and include that target. Realm punctuation
and ASCII case normalize; accented names and connected realms do not merge.

Set `WOW_TEAM_RUNS_ENABLED=true` in the established backend environment to enable
the job on the next backend start. It defaults to disabled. `interval_seconds` in
the consent file defaults to 600 (10 minutes), accepts 60–86400 seconds and takes
effect at backend restart. `CHUNGUSCHILLERCORD_TEAM_RUNS_CONFIG` overrides the file
path. The job runs once at startup, then at its interval, without overlapping
cycles or catch-up bursts. Consent reloads each cycle and before ingestion;
invalid or missing consent stops collection. No permanent local bot is needed.
Future deployment must include the private consent file in its existing build
context; `.dockerignore` permits this specific file. No credentials belong there.

From the repository directory, using the existing ignored `.env`:

```sh
cargo run --locked -- --team-runs preview  # public API only; no DB writes
cargo run --locked -- --team-runs sync     # one poll into existing Turso
cargo run --locked -- --team-runs show     # latest 100 stored snapshots
```

The CLI and bot must not concurrently open the same local Turso cache. For a
one-shot check while another process uses that cache, select a unique temporary
`CHUNGUSCHILLERCORD_DATABASE_PATH`; it remains a synced cache of the same existing
remote Turso database. Do not run another full bot instance alongside production.
No new API key is required for the public Raider.IO endpoints used here.

## Source coverage and missing telemetry

Verified against [Raider.IO's official API](https://raider.io/api) and its
[OpenAPI specification](https://raider.io/swagger.json):

* `GET /api/v1/characters/profile?region=…&realm=…&name=…&fields=mythic_plus_recent_runs`
  returns **ten most recent runs, current season only**. It has no pagination.
* `GET /api/v1/mythic-plus/run-details?season=…&id=…` supplies the full roster,
  dungeon, level, completion timestamp, duration, timer and number of upgrades.
  It has no optional `fields` parameter. Run IDs are unique **within a season**;
  the primary key is `(source, season, run_id)`.
* `/api/v1/mythic-plus/runs` is a paginated **top-run leaderboard**, not a character
  history endpoint; iterating it does not establish full history coverage.
* `logged_details` is optional combat telemetry. Recorded deaths are the length
  of its `deaths` array; the database explicitly calls this `logged_deaths` rather
  than asserting that logs contain every death. Boss splits retain successful
  encounter source timestamps, `duration_ms` and relative timing fields as
  supplied. Player-level encounter rosters and death identities are discarded.
  Unavailable telemetry stays SQL NULL, not zero or fabricated timings.
* `/api/v1/client/run-review` returns pace, scores, past-run summaries and rivals;
  it does not return deaths or boss encounters.
* Official live-tracking endpoints explicitly rely on combat logs collected by
  the **Raider.IO Desktop App**. That recording/upload path must supply future
  detailed telemetry. Merely polling cannot create it. Installing/enabling that
  separate upload path is not performed by this implementation.
  [Official setup guidance](https://raider.io/news/159-introducing-raiderio-live-tracking)
  says one party member running Live Tracking records the whole party. Enabling
  it uploads combat logs to Raider.IO; no such setting is changed here.

The focused API audit below confirms telemetry support generally and the lack of
linked telemetry on the three current qualifying runs. The collector uses full
run details first; if deaths or encounters are missing and `logged_run_id` is
present, it requests the live-tracking detail with that **linked log ID**. Its
`keystoneRun` payload is revalidated against the original season/run ID, dungeon,
level, completion timestamp and five approved identities before any metrics merge.
A failed or mismatched optional telemetry request retains the verified core run,
with missing metrics and a warning for retry on the next poll.

The collector retrieves details again on each poll, allowing optional telemetry
to enrich a stored run while it remains in the ten-run source window. Details are
not retrieved for old runs after they leave that window. This is an accumulating
sample, **not a complete historical archive**. An outage, season transition, more
than ten new runs between successful polls, or source indexing delay can leave
holes. Deleted/unfinished/unqualified runs are not ingested; previously collected
historical snapshots are retained, not represented as current live visibility.

Each snapshot records source completion time, nullable profile `source_crawled_at`,
and first/last observed UTC times. `timed` comes from the source upgrade count;
if absent it remains NULL. Core identity conflicts preserve the stored row and
report an error. Repeated run IDs update observation/enrichment fields without
adding rows, including across restarts. HTTP responses are bounded, timeout after
20 seconds, and use only the fixed Raider.IO origin. Failed individual details
retry next cycle; successful qualifying rows are retained and pushed individually.
No unqualified roster or full raw API payload is saved or logged.

## Querying snapshots

Use the existing Turso SQL console/client. Completion timestamps are UTC ISO-8601.
NULL metrics must be excluded from metric denominators rather than treated as 0.

```sql
SELECT season, run_id, dungeon, mythic_level, completed_at,
       timed, clear_time_ms, timer_ms, logged_deaths, boss_splits_json,
       roster_json, source_crawled_at, first_seen_at, last_seen_at
FROM wow_team_runs
ORDER BY completed_at DESC;

SELECT dungeon, mythic_level, COUNT(*) AS observed_runs,
       COUNT(timed) AS known_timer_results,
       SUM(CASE WHEN timed = 1 THEN 1 ELSE 0 END) AS timed_runs,
       AVG(clear_time_ms) / 1000.0 AS average_clear_seconds,
       COUNT(logged_deaths) AS runs_with_death_logs,
       AVG(logged_deaths) AS average_recorded_deaths
FROM wow_team_runs
GROUP BY dungeon, mythic_level;
```

For a timed percentage use timed runs divided by `COUNT(timed)`, not all snapshots.
Group/query `roster_json` for lineup comparisons; it contains only the five approved
region/name/realm identities, sorted canonically. `boss_splits_json` contains source
encounter objects, or NULL; no death-log completeness claim is implied.

## Focused official API audit — 2026-09-30

The current `/api` documentation page loads `/swagger.json`. All 43 documented
paths and their referenced schemas were checked. Relevant Mythic+ endpoints are
listed below; unrelated raid encounter/death schemas were excluded.
Every endpoint below also accepts optional `access_key`; the live checks used no
API key. A key is described as providing higher rate limits, not creating telemetry.

| Endpoint under `/api/v1/` | Accepted parameters apart from `access_key` | Relevant schema/data |
| --- | --- | --- |
| `characters/profile` | Required `region`, `realm`, `name`; optional `fields` | `KeystoneRun` summaries, no death/encounter arrays; recent window is ten current-season runs |
| `mythic-plus/run-details` | Required `season`, `id`; no `fields` switch | `ViewMythicPlusRunDetailsResponse.logged_details`: optional logged per-boss object; actual responses contain `deaths` and `encounters` when recorded |
| `live-tracking/user/activity/mythic-plus` | Required `season`, `run_id` | `ViewMythicPlusActivityDetailResponse.keystoneRun.logged_details`: documented combat-log deaths, encounters and enemy forces |
| `live-tracking/user/activities/mythic-plus` | Required `season`, `user_id`, `types` | `MythicPlusActivity` feed: activity ID/type, run ID, encounter ID, creation timestamp; no death count or split payload |
| `live-tracking/mythic-plus/current-dungeon` | Required `season`; optional `teamId`, `platoonId` | Current `dungeon`, `startedAt`; no completed-run death/split payload |
| `client/run-review` | Required `region`, `realm`, `name`, `dungeonId`, `keyLevel`, `clearTimeMs`; optional `completedAt`, `affixes`, `itemLevelMean`, `scope`, `specId` | Pace/score summaries and past runs; no death/encounter arrays |
| `mythic-plus/runs` | Optional `season`, `region`, `dungeon`, `affixes`, `page` | Ranked leaderboard runs, not character history; linked logged ID but no detailed combat arrays |

The other Mythic+ paths describe affixes, static dungeon/season data, score tiers,
leaderboard capacity and cutoff statistics. They do not document run death/split
payloads. Neither the activity feed nor current-dungeon endpoint was called with
guessed user/team IDs; no account connection was necessary for the full-detail
or linked-log detail tests.

### Observed run checks

For each row, full details used
`GET https://raider.io/api/v1/mythic-plus/run-details?season=season-mn-2&id=RUN_ID`.
The three team runs returned HTTP 200, public visibility, `logged_run_id: null`,
`logged_details: null` and `loggedSources: []`.

| Run ID | Run | Full details | Linked log ID | Deaths / encounter entries |
| --- | --- | --- | --- | --- |
| 16878647 | [Kings' Rest +18](https://raider.io/mythic-plus-runs/season-mn-2/16878647-18-kings-rest) | 200 | NULL | NULL / NULL |
| 16462441 | [Voidscar Arena +17](https://raider.io/mythic-plus-runs/season-mn-2/16462441-17-voidscar-arena) | 200 | NULL | NULL / NULL |
| 16462437 | [Altar of Fangs +16](https://raider.io/mythic-plus-runs/season-mn-2/16462437-16-altar-of-fangs) | 200 | NULL | NULL / NULL |
| 16041496 | [Altar of Fangs +13 — logged control](https://raider.io/mythic-plus-runs/season-mn-2/16041496-13-altar-of-fangs) | 200 | 4818764 | 12 / 4 (3 successful boss encounters) |

**ID correction:** The live detail documentation calls its `run_id` a keystone
run ID, but the logged control demonstrates that this endpoint expects the linked
combat-log ID in practice. For the control, `run_id=16041496` returned 404;
`run_id=4818764` returned 200 with `keystoneRun.keystone_run_id=16041496`, 12 deaths
and 4 encounters. Thus 404 requests using normal run IDs alone were not conclusive.
For the three team runs there is currently no linked ID to request. Their normal-ID
live requests also returned 404, but the conclusion rests on their full-detail
responses with null linked IDs and telemetry, not those 404s.

Run-review was called for all three with their actual Raider.IO dungeon IDs,
levels, durations and completion timestamps plus `region=us`, `realm=zuljin`,
`name=Ghostdk`. All returned 200 and the same response fields:
`percentile`, `historicalPercentile`, `historicalLocked`, `keystonePace`, `runScore`,
`pastRuns`, `rivals`. No deaths or encounters were returned.

The logged control's `deaths` entries have `logged_encounter_id`, `character_id`
and `approximate_died_at`. Its encounters have `is_success`, `duration_ms`,
`pull_started_at`, `pull_ended_at`, `approximate_relative_started_at`,
`approximate_relative_ended_at`, `boss` and `roster`. One successful encounter has
`duration_ms=170525`, relative start `438794` and relative end `609319`. These are
observed Mythic+ fields, not raid encounter fields. The control was inspected only;
its unapproved roster was never ingested. Fictional-identity fixtures cover its
metric shape, linked-ID fallback and rejection of mismatched live identities.

The narrow conclusion is: **the documented API does support recorded Mythic+
deaths and boss timings, but it exposes none for these three particular runs at
the time checked**. This does not prove nobody has an unuploaded local log or that
Raider.IO could not receive/link logs later. There is no documented request flag
that reconstructs unrecorded telemetry.
