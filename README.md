# chunguschillercord

Standalone Axum application for the Discord rank bot. It owns:

- the 23:00 League ranked recap worker;
- the 23:00 Valorant rank worker;
- `POST /discord/interactions` for `/league`, `/valorant` and guild-scoped `/keys`;
- `GET /health` for deployment health checks;
- the shared League/Valorant RON configuration and SQL migrations.

The application uses the `turso` Rust crate with its `sync` feature. Reads and
writes use a local database file, `pull()` refreshes it from Turso Cloud before
baseline reads, and `push()` publishes migrations and new scheduled snapshots.
Set `CHUNGUSCHILLERCORD_DATABASE_PATH` to a persistent path in production.

## Database migrations

Migrations are compiled into the binary from `migrations/` and run at startup:

1. `0001_create_schema_migrations.sql`
2. `0002_create_league_rank_snapshots.sql`
3. `0003_create_valorant_rank_snapshots.sql`
4. `0004_create_wow_keystone_snapshots.sql`

Applied versions are recorded in `chunguschillercord_schema_migrations` and
pushed to Turso Cloud before the HTTP server starts.

## Run locally

From the workspace root:

```shell
cargo run -p chunguschillercord
```

Runtime secrets:

```text
RIOT_API_KEY=RGAPI-...
DISCORD_BOT_TOKEN=...
DISCORD_CHANNEL_ID=...
TURSO_DATABASE_URL=libsql://...
TURSO_AUTH_TOKEN=...
CHUNGUSCHILLERCORD_DATABASE_PATH=/tmp/chunguschillercord.db
```

Both slash commands additionally require:

```text
DISCORD_APPLICATION_ID=...
DISCORD_PUBLIC_KEY=...
DISCORD_GUILD_ID=...                 # optional; useful while testing
```

The League worker is disabled when `RIOT_API_KEY` is absent. The Valorant
worker is independently disabled when `HENRIKDEV_API_KEY` is absent. See
`docs/league-rank-bot.md` and `docs/valorant-rank-bot.md` for their complete
configuration. Both games and the shared post schedule are configured in
`config/league-valorant-rank.ron`; set `RANK_BOT_CONFIG` to load another file.

## Deploy to Fly.io

The checked-in `Dockerfile` expects the repository root as its Docker build
context. Run deployment commands from the workspace root.

1. Change the `app` value in `chunguschillercord/fly.toml` if that Fly app name
   is already taken.
2. Create the application and persistent volume in `yyz`:

   ```shell
   fly apps create chunguschillercord
   fly volumes create chunguschillercord_data --app chunguschillercord --region yyz
   ```

3. Configure the environment values above as Fly secrets:

   ```shell
   fly secrets set --app chunguschillercord \
     RIOT_API_KEY='...' \
     HENRIKDEV_API_KEY='...' \
     DISCORD_BOT_TOKEN='...' \
     DISCORD_CHANNEL_ID='...' \
     DISCORD_APPLICATION_ID='...' \
     DISCORD_PUBLIC_KEY='...' \
     DISCORD_GUILD_ID='...' \
     TURSO_DATABASE_URL='libsql://...' \
     TURSO_AUTH_TOKEN='...'
   ```

4. Deploy with the standalone configuration:

   ```shell
   fly deploy --config chunguschillercord/fly.toml
   ```

The Fly configuration keeps one machine running so scheduled posts are not
missed, mounts the Turso local database at `/data`, and checks `/ready`.

## /wrapped yearly recap

`/wrapped` privately sends each person a link to their own interactive yearly recap in the
browser. It covers League, Krillion, and their Discord year: yap stats, favourite subject, the Rot
Meter, hype moments, ride-or-die and feuds. The Discord part needs a one-time `cargo run -- --wrapped crawl YEAR`. See
[docs/wrapped.md](docs/wrapped.md) for privacy, the crawl, preview and one-time registration.

## WoW keystone recorder and /keys

Owner-only Retail addon and local companion using the existing Turso database.
See [setup, consent and live verification](docs/wow-keystones.md). Launch from this
checkout with `cargo run --locked -- --keystones preview` or
`--keystones watch`; this companion mode starts no Discord workers.
Migration `0004_create_wow_keystone_snapshots.sql` adds the dedicated table.

`/keys` reads positive, non-expired snapshots for explicitly allowlisted character
and realm pairs from the existing Turso database, with freshness timestamps.
It requires `DISCORD_GUILD_ID` and the existing Discord application credentials.
Preview its actual database-backed output without starting Discord:

```shell
./target/debug/chunguschillercord --keystones report
```

The user-accepted transport samples own keys every 60 seconds and imports saved
files every 10 seconds. Changes still require a safe WoW reload/logout/exit to
flush. [Setup, consent and activation](docs/wow-keystones.md) documents these
limits. The Turso dependency is stable 0.8.1, replacing 0.8.0-pre.3.

## Krillion

The optional `/krillion-play` integration serves the free daily game on the existing Fly HTTPS hostname with a strict route boundary, edits one public progress/score message, and persists daily/weekly boards. See [configuration, local previews, targeted registration, and rollout checks](docs/krillion.md). It defaults to disabled/dry-run; no Discord registration or deployment is performed automatically.
