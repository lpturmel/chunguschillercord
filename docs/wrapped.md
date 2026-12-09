# /wrapped — your private yearly recap

`/wrapped [year]` replies **ephemerally** (only the caller sees it) with an "Open my Wrapped 🎁"
button. The link opens a full-screen, tap-through story in the browser showing **only that
person's** League and Krillion year: start → end rank, net LP, an LP chart, best/worst days, the
duo report, Krillion attendance, a "guess your average" quiz, round-by-round breakdown vs the
server, sea creature, best game, usual play time, daily wins, then their Discord year (below), a
verdict, a re-rollable prophecy, and a summary card with Replay / Copy.

League and Krillion stats come from `league_rank_snapshots` and the Krillion tables. League
players are matched to Discord users through `config/league-valorant-rank.ron`.

## Discord year

Running `--wrapped crawl` once reads the server's messages for the year: every text and voice
chat channel, plus active and archived threads. It adds these slides:

- **Yap Index**: message and word count, plus a "guess your rank" quiz.
- **3 AM Gremlin**: the share of your messages sent between 1 and 5 AM, with a 24-hour chart.
- **Timeline**: your busiest day, your longest silence ("Presumed dead"), when you joined, and
  how long you've been boosting.
- **Greatest hit**: your most-reacted message, with its reactions and a jump link.
- **Signature emoji**: your most-used emoji. Custom emojis are shown as their images.
- **Content dump**: GIFs, images, videos, links and stickers.
- **Favourite subject**: your top three subjects, your "obsession", and your home channel.
  - The obsession is the subject you bring up most compared with the server average.
  - There are 15 keyword subjects, in French and English.
  - Subjects come only from what you write, never from the channel. Otherwise every #wow
    message would make WoW everyone's favourite.
  - Ambiguous words like "bonne job", "it works", "j’ai" and "wow" are deliberately not
    keywords.
- **Rot Meter**: how often you said Denis, Greg, Daniel, Chorba, L3dess and Loubia.
  - Stretched spellings count ("danieeeel", "l3desss"), and so do the names inside longer words
    ("mcdenis") and custom emojis named after them.
  - You get your rank on the server's rot leaderboard, where the most rot is #1.
  - A "guess your favourite rot word" quiz comes first. The words live in `ROT` in
    `src/wrapped_discord.rs`.
- **Mouth audit**: CAPS LOCK rage, % of messages edited, a laugh count, a bro count, and a swear
  jar. Laughs include lol, ahah, haha, mdr and xd. The swear jar covers English and Québécois
  swears.
- **Annoyance report**: how many times you pinged everyone (@everyone/@here) and how many role
  pings you sent. Also your favourite role to ping, your rank among the server's pingers, and
  your share of all mass pings. A role pinged twice in one message counts once.
- **Ride-or-die**: the person you trade the most replies with. Also who pings you most and who
  you ping most.
- **Hype moments**: bursts where the chat loses it. A burst is 6+ messages from 2+ people, at 2+
  messages a minute, with at least half of them hype (CAPS, laughing, "!!", stretched words like
  YESSSS, short hype words, or hype emojis). You get your count, your biggest one (with a jump
  link) and your hype partner: the person you lose it with most.
- **Feuds**: a tap-to-reveal nemesis, with shots fired vs taken and a link to the most savage
  shot.
  - A shot is aimed trash talk with no laughing: "tu/t'es/you" plus an insult or swear, or a
    swear in CAPS.
  - It's credited to the reply target, else the first person pinged, else whoever spoke in the
    4 minutes before.
  - Your nemesis is the person you've traded the most shots with, and it has to go both ways.
  - The first design tried looking for sustained arguments. The real history has almost none,
    and it matched hype instead. That's why hype got its own slide.

### Server section (on everyone's page)

Every page ends with the same server-wide slides, even for people who barely talk:

- **The server's year**: messages, words, messages per day, your share, and totals for swears,
  laughs, CAPS, GIFs, images and reactions.
- **Server clock**: the server's 24-hour chart, its peak hour, 1–5 AM messages, and the loudest
  and quietest days.
- **Channel leaderboard**: the top 5 channels and the deadest one.
- **The server's brain**: top subjects, total rot and the most rotten words, and the top emojis.
- **The loudest people**: the top 5 mass pingers, with names, avatars and each person's split
  between @everyone and roles. Also the server's mass-ping totals and its most-pinged role.
- **Server awards**, with names and avatars. Your own award is highlighted.
  - Top yapper, most reacted, most rotted brain, hype champion.
  - Swear jar champion, CAPS LOCK menace, night owl, GIF dealer, laugh track, mass pinger.
- **Headlines**: League accounts tracked, with combined net LP and how many climbed. Also
  Krillion games and players, the hype moment of the year, and the feud of the year.

Bots, webhooks and system messages (joins, pins, boosts) are ignored.

Only aggregates are stored, one JSON row per person in `wrapped_discord_stats`, plus a server row
in `wrapped_discord_server` (migration 0011). Message text is never kept: the only pointers back
to a message are jump links: a person's most-reacted message, biggest hype moment, and the most
savage shot in their feud.

Pair metrics and the server section name other people: ride-or-die, pings, hype partner, your
nemesis, the award winners, the loudest pingers, and the feud of the year. Each page gets just those people's display names and avatars, nothing else about them.

Re-run the crawl near the end of the year; it replaces that year's rows. With about 42k messages
it takes a few minutes, because Discord returns 100 messages per request.

```shell
cargo run -- --wrapped crawl 2026
```

To try it without touching Turso, point both the main data and the aggregates at a local SQLite
file. `--db PATH` uses a local file for everything; `--discord-db PATH` puts only the
aggregates there:

```shell
cargo run -- --wrapped crawl 2026 --db /path/to/copy.db
cargo run -- --wrapped preview 2026 --db /path/to/copy.db
```

## Privacy

- The link is `https://<origin>/wrapped#<token>`. The token is in the URL **fragment**, so it is
  never sent to the server in the page request, logs or referrers. The page sends it as a bearer
  token to `/wrapped/data`.
- The token is `guild.user.year.expiry.signature`, signed with an Ed25519 key derived from the
  existing `DISCORD_BOT_TOKEN` (domain-separated from Krillion's key; no new secret). Links
  expire after 7 days; running `/wrapped` again mints a fresh one.
- `/wrapped/data` returns the token owner's own stats and server aggregates. It also returns the
  display name and avatar of each person their pair metrics point at (ride-or-die, pings, hype
  partner, nemesis, award winners, loudest pingers, feud of the year). Nothing else about anyone else is returned.
- Responses are `no-store`, `no-referrer`, with a CSP that allows only same-origin scripts. Images may also load from
  `cdn.discordapp.com`, for avatars and custom emojis.
- In shared-origin mode the Krillion host guard lets exactly `GET /wrapped`, `/wrapped/app.js` and
  `/wrapped/data` through to the bot. There are no cookies.

## Configuration

The link origin is `WRAPPED_ORIGIN`, else `KRILLION_BOT_ORIGIN`, else `KRILLION_PROXY_ORIGIN`
(already `https://chunguschillercord.fly.dev` in `fly.toml`). Links also need `DISCORD_BOT_TOKEN`.

## Preview

Write every player's page to `target/wrapped-preview/<discord-id>.html` from the real database
(read-only; names resolve through the bot when the token is set). Open any file directly in a
browser:

```shell
cargo run -- --wrapped preview 2026
```

To open someone's real page (same link `/wrapped` would DM them, valid 7 days), print it with:

```shell
cargo run -- --wrapped link USER_ID 2026
```

Avatars and custom emojis load from `cdn.discordapp.com`, so they only show on the deployed page,
not in offline previews.

## Registration

Production has `DISCORD_REGISTER_COMMANDS_ON_STARTUP=false`, so register only this command once
(other commands are untouched):

```shell
cargo run -- --wrapped register
```
