// Chungus Wrapped story player. Data comes from /wrapped/data (bearer token from the URL
// fragment) or, for local previews, from window.WRAPPED_DATA. Every value from the data is
// escaped before it touches the DOM.
"use strict";

(() => {
  const frame = document.getElementById("frame");
  const status = document.getElementById("status");
  const bg = document.getElementById("bg");
  const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;

  const PALETTES = [
    ["#ff3cac", "#784ba0", "#2b86c5"],
    ["#f7971e", "#ff5858", "#7b2ff7"],
    ["#00c9a7", "#0f6fff", "#5b247a"],
    ["#ff6a00", "#ee0979", "#3a0ca3"],
    ["#43e97b", "#0bab64", "#0f3443"],
    ["#fc466b", "#3f5efb", "#120136"],
    ["#f9d423", "#ff4e50", "#6a0572"],
    ["#12c2e9", "#c471ed", "#f64f59"],
    ["#8e2de2", "#4a00e0", "#000046"],
    ["#ffb347", "#ff0080", "#2d1e5f"],
  ];

  // ---------------------------------------------------------------- helpers
  const esc = (v) => String(v ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
  const md = (v) => esc(v).replace(/\*\*(.+?)\*\*/g, "<strong>$1</strong>");
  const day = (iso) => (iso ? new Date(`${iso}T12:00:00`).toLocaleDateString("en-US", { month: "short", day: "numeric" }) : "?");
  const signed = (n) => (n > 0 ? `+${n}` : `${n}`);
  const plural = (n, w) => `${n} ${w}${n === 1 ? "" : "s"}`;
  const fmt = (n, dec = 0) => Number(n).toLocaleString("en-US", { minimumFractionDigits: dec, maximumFractionDigits: dec });
  const count = (to, { dec = 0, sign = false, suffix = "" } = {}) =>
    `<span class="count" data-to="${Number(to)}" data-dec="${dec}" data-sign="${sign ? 1 : 0}" data-suffix="${esc(suffix)}">${sign && to > 0 ? "+" : ""}0${esc(suffix)}</span>`;
  // Staggered entrance: inn(0, "...") wraps in an animated block.
  const inn = (i, html, cls = "") => `<div class="in ${cls}" style="--d:${i * 260}ms">${html}</div>`;
  const shuffle = (xs) => xs.map((x) => [Math.random(), x]).sort((a, b) => a[0] - b[0]).map((p) => p[1]);
  const pick = (xs) => xs[Math.floor(Math.random() * xs.length)];

  // ---------------------------------------------------------------- data
  async function load() {
    if (window.WRAPPED_DATA) return window.WRAPPED_DATA;
    const token = decodeURIComponent(location.hash.slice(1));
    if (!token) throw new Error("This page needs your personal link. Run /wrapped in Discord to get one.");
    const res = await fetch("/wrapped/data", { headers: { Authorization: `Bearer ${token}` }, cache: "no-store" });
    const body = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(body.error || "Wrapped got lost at sea. Try again in a minute.");
    return body;
  }

  // ---------------------------------------------------------------- slides
  function buildSlides(d) {
    const S = [];
    const add = (html, opts = {}) => S.push({ html, ...opts });
    const league = d.league || [];
    const k = d.krillion;
    const D = d.discord && d.discord.messages ? d.discord : null;
    const year = d.year;
    const name = d.name || "you";

    add(
      inn(0, `<div class="kicker">Chungus Chillercord · Wrapped ${year}</div>`) +
        inn(1, `<div class="big">Hey ${esc(name)}.</div>`) +
        inn(2, `<div class="mid">${year} happened.<br>We were watching.</div>`) +
        inn(4, `<p class="body">Every ranked game. Every krill. Every message you sent at 3&nbsp;AM. Tap through to see what we found. It's just for you, so feel free to cry.</p>`) +
        inn(6, `<p class="small">Tap right → next · Tap left ← back · Arrow keys work too</p>`),
      { rain: ["🎁", "🦐", "🎮", "🦑", "✨"], hint: "Tap to unwrap" },
    );

    if (!league.length && !k && !D) {
      add(
        inn(0, `<div class="kicker">Your ${year}, in full</div>`) +
          inn(2, `<div class="huge">…nothing.</div>`) +
          inn(4, `<p class="body">No ranked games tracked. Not a single krill. You simply <strong>existed</strong> in ${year}.</p>`) +
          inn(6, `<div class="mid">Honestly? Healthiest person in the server. 🌿</div>`),
        { rain: ["🌿", "🌱", "☀️"] },
      );
    }

    league.forEach((L) => leagueSlides(L, add, year));
    if (k) krillionSlides(k, add, d);
    if (D) discordSlides(D, add, d);
    serverSlides(d, add);

    add(
      inn(0, `<div class="kicker">The verdict</div>`) +
        inn(1, `<div class="big">⚖️ Court is in session.</div>`) +
        `<ul class="list">${(d.verdicts || []).map((v, i) => `<li class="in" style="--d:${600 + i * 450}ms">${md(v)}</li>`).join("")}</ul>`,
    );

    add(prophecyHtml(d), { onEnter: prophecyEnter(d) });
    add(summaryHtml(d), { onEnter: summaryEnter(d), rain: ["🎉", "🦐", "✨", "🏆"], last: true });
    return S;
  }

  function leagueSlides(L, add, year) {
    add(
      inn(0, `<div class="kicker">🎮 League · ${esc(L.riot_id)}</div>`) +
        inn(1, `<div class="mid">You started ${year} at</div>`) +
        inn(2, `<div class="big">${esc(L.start.label)}</div>`) +
        inn(5, `<div class="mid">…and you're ending it at</div>`) +
        inn(7, `<div class="big">${esc(L.end.label)}</div>`) +
        inn(9, `<p class="small">${plural(L.tracked_days, "day")} of nightly rank checks. The bot has seen things.</p>`),
    );

    const perDay = L.tracked_days ? (L.net / L.tracked_days).toFixed(2) : "0";
    add(
      inn(0, `<div class="kicker">Net result</div>`) +
        inn(1, `<div class="huge ${L.net < 0 ? "bad" : L.net > 0 ? "good" : ""}">${count(L.net, { sign: true })}<span class="big"> LP</span></div>`) +
        inn(3, `<div class="mid">${md(L.net_joke)}</div>`) +
        inn(5, `<p class="body">That's <strong>${signed(perDay)} LP per day</strong>. ${Math.abs(L.net) < 30 ? "Glaciers have more momentum." : L.net < 0 ? "A slow, dignified slide." : "Look at you go."}</p>`),
    );

    add(chartHtml(L), { cls: "top" });

    const cards = [];
    if (L.best_day) cards.push(["🚀 Best day", `<span class="good">${signed(L.best_day.delta)} LP</span>`, `${day(L.best_day.date)}. You were unstoppable. Briefly.`]);
    if (L.worst_day) cards.push(["💀 Worst day", `<span class="bad">${L.worst_day.delta} LP</span>`, `${day(L.worst_day.date)}. We don't talk about ${day(L.worst_day.date)}.`]);
    const revolving = L.promotions > 2 && L.demotions > 2;
    cards.push(["🔁 Promotions vs demotions", `${L.promotions} up · ${L.demotions} down`, revolving ? "That's not a climb, that's a revolving door." : "Remarkably stable. Suspiciously stable."]);
    if (L.low_visits > 0) cards.push(["🏚️ Vacation home", `${esc(L.low_division)} × ${L.low_visits}`, "A place you visited and nobody asked you to."]);
    if (L.idle) cards.push(["🌱 Touch-grass award", `${L.idle.days} days off`, `No LP moved from ${day(L.idle.from)} to ${day(L.idle.to)}. Proud of you.`]);
    add(
      inn(0, `<div class="kicker">The rollercoaster</div>`) +
        inn(1, `<div class="big">Keep your arms inside the Elo.</div>`) +
        `<div class="cards">${cards.map(([t, v, s], i) => inn(2 + i, `<div class="card"><div class="t">${t}</div><div class="v">${v}</div><div class="s">${s}</div></div>`)).join("")}</div>`,
      { cls: "top" },
    );

    if (L.duo) {
      const p = L.duo.percent;
      const quip = p >= 95 ? "That's not a duo. That's one person with two monitors." : p >= 80 ? "Codependent? Yes. Healthy? Unclear. Effective? Check your LP." : p >= 60 ? "Mostly queued together. Occasionally betrayed each other in solo." : "You are, technically, both on the internet.";
      add(
        inn(0, `<div class="kicker">🤝 The duo report</div>`) +
          inn(1, `<div class="huge">${count(p, { suffix: "%" })}</div>`) +
          inn(3, `<div class="mid">of the days your LP moved, your duo's moved the <strong>same direction</strong>.</div>`) +
          inn(5, `<p class="body">${plural(L.duo.shared_days, "day")} of shared suffering. ${quip}</p>`) +
          inn(7, `<div class="mid">One brain cell. Two keyboards. 🧠</div>`),
      );
    }
  }

  function chartHtml(L) {
    const pts = L.points || [];
    if (pts.length < 2) return inn(0, `<div class="big">Not enough games to draw a chart. Mysterious.</div>`);
    const W = 420, H = 210, P = 14;
    const ys = pts.map((p) => p.s);
    const min = Math.min(...ys) - 15, max = Math.max(...ys) + 15;
    const x = (i) => P + (i / (pts.length - 1)) * (W - 2 * P);
    const y = (s) => H - P - ((s - min) / (max - min || 1)) * (H - 2 * P);
    const line = pts.map((p, i) => `${i ? "L" : "M"}${x(i).toFixed(1)},${y(p.s).toFixed(1)}`).join(" ");
    let len = 0;
    for (let i = 1; i < pts.length; i++) len += Math.hypot(x(i) - x(i - 1), y(pts[i].s) - y(pts[i - 1].s));
    const peakI = ys.indexOf(Math.max(...ys));
    const lowI = ys.indexOf(Math.min(...ys));
    // Division boundaries every 100 points.
    const grid = [];
    for (let g = Math.ceil(min / 100) * 100; g < max; g += 100) {
      const label = pts.find((p) => p.s >= g && p.s < g + 100)?.l?.replace(/ \d+ LP$/, "") || "";
      grid.push(`<line class="gl" x1="${P}" x2="${W - P}" y1="${y(g)}" y2="${y(g)}"/><text x="${W - P}" y="${y(g) - 4}" text-anchor="end">${esc(label)}</text>`);
    }
    const mark = (i, label, color, up, delay) =>
      `<g class="mark" style="animation-delay:${delay}ms"><circle cx="${x(i)}" cy="${y(pts[i].s)}" r="7" fill="${color}" stroke="#fff" stroke-width="2.5"/>` +
      `<text x="${Math.min(Math.max(x(i), 40), W - 40)}" y="${y(pts[i].s) + (up ? -14 : 24)}" text-anchor="middle" style="fill:#fff">${esc(label)}</text></g>`;
    return (
      inn(0, `<div class="kicker">Your year in LP</div>`) +
      inn(1, `<div class="big">The graph doesn't lie.</div>`) +
      `<svg class="chart in" style="--d:400ms" viewBox="0 0 ${W} ${H}" aria-label="LP over the year">
        <defs><linearGradient id="ga" x1="0" x2="0" y1="0" y2="1"><stop offset="0" stop-color="#fff" stop-opacity=".35"/><stop offset="1" stop-color="#fff" stop-opacity="0"/></linearGradient></defs>
        ${grid.join("")}
        <path class="area" fill="url(#ga)" d="${line} L${x(pts.length - 1)},${H} L${x(0)},${H} Z"/>
        <path class="line" style="--len:${Math.ceil(len)}" d="${line}"/>
        ${mark(peakI, "peak", "#19c37d", true, 2300)}${mark(lowI, "low", "#e5484d", false, 2600)}
      </svg>` +
      inn(9, `<div class="card"><div class="t">▲ Peak</div><div class="v">${esc(L.peak.label)}</div><div class="s">${day(L.peak.date)}. Screenshot it. Frame it. It may never happen again.</div></div>`) +
      inn(10, `<div class="card"><div class="t">▼ Rock bottom</div><div class="v">${esc(L.low.label)}</div><div class="s">${day(L.low.date)}. Character-building, they call it.</div></div>`)
    );
  }

  function krillionSlides(k, add, d) {
    if (!k.games) {
      add(
        inn(0, `<div class="kicker">🦐 Krillion</div>`) +
          inn(1, `<div class="big">You opened Krillion ${plural(k.sessions, "time")}…</div>`) +
          inn(3, `<div class="huge">…and finished 0.</div>`) +
          inn(5, `<p class="body">You saw the puzzle and chose peace. The krill are hurt but they understand.</p>`),
        { rain: ["👻", "🦐"] },
      );
      return;
    }
    const attendance = Math.round((k.games / Math.max(k.puzzles, 1)) * 100);
    add(
      inn(0, `<div class="kicker">🦐 Krillion</div>`) +
        inn(1, `<div class="mid">You played Krillion</div>`) +
        inn(2, `<div class="huge">${count(k.games)}</div>`) +
        inn(3, `<div class="mid">${k.games === 1 ? "time. Once. Uno." : "times"}</div>`) +
        inn(5, `<p class="body">Out of ${k.puzzles} days with a puzzle, that's <strong>${attendance}% attendance</strong>. ${attendance >= 70 ? "Teacher's pet." : attendance >= 35 ? "A respectable part-timer." : "You treat Krillion like a gym membership."}</p>`) +
        (k.streak > 1 ? inn(6, `<div class="card"><div class="t">🔥 Longest streak</div><div class="v">${k.streak} days in a row</div><div class="s">${k.streak >= 7 ? "That's a habit. Possibly a condition." : "A brief flame. Beautiful while it lasted."}</div></div>`) : "") +
        (k.ghosted > 0 ? inn(7, `<div class="card"><div class="t">👻 Ghosted</div><div class="v">${plural(k.ghosted, "link")} opened, never finished</div><div class="s">The krill noticed. The krill always notice.</div></div>`) : ""),
    );

    // Pop quiz: guess your own average.
    const avg = Math.round(k.average);
    const decoys = new Set([avg]);
    // Decoys share the answer's last digit so no option stands out as "the odd one".
    for (const delta of shuffle([-90, -60, -40, 30, 50, 80, 110])) {
      if (decoys.size >= 4) break;
      const v = avg + delta;
      if (v > 0 && v < 700 && !decoys.has(v)) decoys.add(v);
    }
    const options = shuffle([...decoys]);
    add(
      inn(0, `<div class="kicker">❓ Pop quiz</div>`) +
        inn(1, `<div class="big">What was your average Krillion score?</div>`) +
        inn(2, `<p class="body">No pressure. It's only your entire identity.</p>`) +
        inn(3, `<div class="choices interactive">${options.map((o) => `<button class="choice" data-v="${o}">${o}</button>`).join("")}</div>`) +
        `<div class="quiz-out"></div>`,
      { onEnter: (el) => quizEnter(el, avg, k) },
    );

    const youW = Math.min(100, (k.average / 700) * 100 * 1.6);
    const srvW = Math.min(100, (k.server_average / 700) * 100 * 1.6);
    const diff = Math.round(k.average - k.server_average);
    const rankLine = k.rank
      ? `<div class="huge">#${count(k.rank)}<span class="big"> of ${k.ranked_players}</span></div>`
      : `<div class="big">Unranked</div><p class="body">Fewer than ${k.min_ranked_games} games. Strategic cowardice. Respect.</p>`;
    add(
      inn(0, `<div class="kicker">Where you stand</div>`) +
        inn(1, rankLine) +
        inn(3, `<div class="vs">
          <div class="lane"><span>You</span><div class="track"><div class="fill" data-w="${youW}"></div></div><span>${fmt(k.average)}</span></div>
          <div class="lane"><span>Server</span><div class="track"><div class="fill dim" style="--d:250ms" data-w="${srvW}"></div></div><span>${fmt(k.server_average)}</span></div>
        </div>`) +
        inn(5, `<p class="body">${diff > 0 ? `<strong>${diff} points above</strong> the server average. Insufferable, but earned.` : diff < 0 ? `<strong>${-diff} points below</strong> the server average. The krill believe in you. Mostly.` : "Exactly average. The most average krill in the sea."}</p>`) +
        (k.spread != null ? inn(6, `<p class="small">Your scores swing ±${fmt(k.spread)} points. ${k.spread < 60 ? "A metronome with gills." : k.spread > 110 ? "Chaos goblin energy." : "Moody, but functional."}</p>`) : ""),
    );

    const max = Math.max(1, ...k.tiers.map((t) => t.count));
    const over = k.tiers
      .filter((t) => t.count > 0 && t.server_per_game > 0)
      .map((t) => ({ ...t, ratio: t.per_game / t.server_per_game }))
      .sort((a, b) => b.ratio - a.ratio)[0];
    add(
      inn(0, `<div class="kicker">Every round you played</div>`) +
        inn(1, `<div class="big">${fmt(k.tiers.reduce((a, t) => a + t.count, 0))} rounds. Here's the catch.</div>`) +
        `<div class="cards">${k.tiers
          .map((t, i) => {
            const ratio = t.server_per_game > 0 ? t.per_game / t.server_per_game : 0;
            return inn(2 + i * 0.6, `<div class="meter"><span>${t.emoji}</span><div class="track"><div class="fill" style="--d:${300 + i * 120}ms" data-w="${(t.count / max) * 100}"></div></div><span class="x"><b>${t.count}</b> · ${ratio ? `${ratio.toFixed(1)}×` : "—"}</span></div>`);
          })
          .join("")}</div>` +
        (over ? inn(8, `<p class="body">You find ${over.emoji} <strong>${over.ratio.toFixed(1)}×</strong> as often as everyone else. ${over.key === "plankton" ? "The obvious answer, with confidence." : over.key === "miss" ? "Bold. Wrong, but bold." : "Interesting taste."}</p>`) : "") +
        inn(9, `<p class="small">× = per game, compared with the server.</p>`),
      { cls: "top" },
    );

    add(
      inn(0, `<div class="kicker">Your sea creature is…</div>`) +
        `<div class="center in" style="--d:500ms"><div class="huge"><span class="float">${esc(k.spirit.emoji)}</span></div></div>` +
        inn(4, `<div class="big center" style="text-align:center">${esc(k.spirit.title)}</div>`) +
        inn(6, `<p class="body" style="text-align:center">${esc(k.spirit.text)}</p>`),
      { rain: [k.spirit.emoji] },
    );

    if (k.best) {
      add(
        inn(0, `<div class="kicker">Your best game</div>`) +
          inn(1, `<div class="huge">${count(k.best.score)}<span class="big">/700</span></div>`) +
          `<div class="emojis">${k.best.emojis.map((e, i) => `<span class="pop" style="--d:${900 + i * 260}ms">${esc(e)}</span>`).join("")}</div>` +
          inn(9, `<p class="body">${day(k.best.date)}. ${k.best.score >= 500 ? "Genuinely elite. Who helped you?" : k.best.score >= 350 ? "A banger. You peaked, and we saw it." : "Your best. Let that sink in."}</p>`) +
          (k.worst && k.games > 1 ? inn(11, `<div class="card"><div class="t">🕳️ And your worst</div><div class="v">${k.worst.score}/700</div><div class="s">${day(k.worst.date)}. We don't talk about ${day(k.worst.date)}.</div></div>`) : ""),
      );
    }

    if (k.time) {
      const top = Math.max(1, ...k.hours);
      const m = k.minute;
      const quip = m < 8 * 60 ? "Krill before sunrise. Are you okay?" : m < 9 * 60 + 30 ? "Krill before coffee. Respect." : m < 12 * 60 ? "Peak work hours. Your boss would love to know." : m < 14 * 60 ? "Lunch-break krill. Efficient." : m < 18 * 60 ? "Afternoon krill. A treat for surviving the day." : "Night krill. The ocean never sleeps, and neither do you.";
      add(
        inn(0, `<div class="kicker">⏰ Krill o'clock</div>`) +
          inn(1, `<div class="mid">You usually finish around</div>`) +
          inn(2, `<div class="huge" style="font-size:clamp(54px,17vw,92px)">${esc(k.time)}</div>`) +
          inn(4, `<div><div class="hist">${k.hours.map((h, i) => `<i class="${h ? "on" : ""}" style="--d:${500 + i * 35}ms" data-h="${(h / top) * 100}"></i>`).join("")}</div><div class="hist-axis"><span>12a</span><span>6a</span><span>12p</span><span>6p</span><span>12a</span></div></div>`) +
          inn(6, `<p class="body">${quip}</p>`),
      );
    }

    if (k.kingpin) {
      add(
        inn(0, `<div class="kicker">👑 Daily wins</div>`) +
          inn(1, `<div class="huge">${count(k.daily_wins)}</div>`) +
          inn(2, `<div class="mid">days won. The most in the server.</div>`) +
          inn(4, `<div class="big">You are the Krillion Kingpin. 🦈</div>`) +
          inn(6, `<p class="body">That's not a winning streak, that's a hostile takeover. You are not a player. You are the ocean.</p>`),
        { rain: ["👑", "🦈", "🌟"] },
      );
    } else {
      add(
        inn(0, `<div class="kicker">👑 Daily wins</div>`) +
          inn(1, `<div class="huge">${count(k.daily_wins)}</div>`) +
          inn(2, `<div class="mid">${k.daily_wins === 1 ? "day" : "days"} you had the top score.</div>`) +
          inn(4, `<p class="body">The Krillion Kingpin won <strong>${k.kingpin_wins}</strong>. ${k.daily_wins === 0 ? "You won zero. Zero is a number. Technically." : "But who's counting? (The Kingpin. The Kingpin is counting.)"}</p>`),
      );
    }
  }

  // ---------------------------------------------------------------- discord
  const CDN = "https://cdn.discordapp.com/";
  const safeUrl = (u, prefix) => (typeof u === "string" && u.startsWith(prefix) ? u : "");
  const pct = (a, b) => (b ? Math.round((a / b) * 100) : 0);
  function emojiHtml(e, size = "1em") {
    if (!e) return "";
    if (e.id && /^\d+$/.test(e.id)) {
      return `<img class="cemoji" style="height:${size}" alt=":${esc(e.name)}:" title=":${esc(e.name)}:" src="${CDN}emojis/${e.id}.${e.animated ? "gif" : "png"}?size=96">`;
    }
    return esc(e.emoji || e.name || "");
  }
  const rainOf = (emojis, fallback) => {
    const plain = (emojis || []).filter((e) => e.emoji).map((e) => e.emoji);
    return plain.length ? plain : fallback;
  };
  function who(d, id) {
    const p = (d.people || {})[id] || {};
    return { name: p.name || "a mystery shrimp", avatar: safeUrl(p.avatar, CDN) };
  }
  const face = (p, cls = "") => (p.avatar ? `<img class="avatar ${cls}" alt="" src="${esc(p.avatar)}">` : `<span class="avatar ${cls} blank">🦐</span>`);
  const jump = (url, label) => {
    const u = safeUrl(url, "https://discord.com/channels/");
    return u ? `<div class="btns interactive"><a class="btn ghost" href="${esc(u)}" target="_blank" rel="noopener noreferrer">${label}</a></div>` : "";
  };

  function discordSlides(D, add, d) {
    const year = d.year;
    const perDay = D.active_days ? D.messages / D.active_days : 0;

    // Yap index, with a rank quiz.
    add(
      inn(0, `<div class="kicker">💬 The Yap Index</div>`) +
        inn(1, `<div class="mid">This year you sent</div>`) +
        inn(2, `<div class="huge">${count(D.messages)}</div>`) +
        inn(3, `<div class="mid">messages.</div>`) +
        inn(5, `<p class="body">That's <strong>${fmt(D.words)} words</strong>${D.words >= 45000 ? `, or about <strong>${fmt(D.words / 90000, 1)} novels</strong>` : D.words >= 1500 ? `, or <strong>${fmt(D.words / 1500)} school essays</strong> you'll never get graded on` : ""}. ${D.words > 90000 ? "None of them published. All of them unhinged." : D.words > 20000 ? "A whole manuscript of nonsense." : "Short, sweet, mostly ‘lol’."}</p>`) +
        inn(6, `<p class="small">${fmt(perDay, 1)} messages on the ${plural(D.active_days, "day")} you showed up. ${perDay > 40 ? "Do you have a job? Genuinely asking." : perDay > 15 ? "Chatty. Healthy? Debatable." : "Measured. Mysterious. Possibly a spy."}</p>`),
      { rain: ["💬", "🗣️", "📢"] },
    );

    if (D.rank && D.people > 3) {
      const options = new Set([D.rank]);
      for (const delta of shuffle([-7, -4, -2, 2, 3, 5, 8, 12])) {
        if (options.size >= 4) break;
        const v = D.rank + delta;
        if (v >= 1 && v <= D.people) options.add(v);
      }
      add(
        inn(0, `<div class="kicker">❓ Pop quiz</div>`) +
          inn(1, `<div class="big">Where do you rank among ${D.people} yappers?</div>`) +
          inn(2, `<p class="body">By sheer message volume. Quality was not measured. Quality was never measured.</p>`) +
          inn(3, `<div class="choices interactive">${shuffle([...options]).map((o) => `<button class="choice" data-v="${o}">#${o}</button>`).join("")}</div>`) +
          `<div class="quiz-out"></div>`,
        {
          onEnter: (el) =>
            answerQuiz(el, D.rank, (right) =>
              `It was <strong>#${D.rank}</strong>. ${D.rank === 1 ? "The loudest person here. Congratulations?" : D.rank <= 3 ? "Podium yapper. The mic is yours." : D.rank <= D.people / 2 ? "Upper half. Solid output." : "Bottom half. The quiet kid energy is strong."} ${right ? "You knew. Of course you knew." : "You don't even know your own volume."}`,
            ),
        },
      );
    }

    // 3 AM gremlin.
    const nightPct = pct(D.night, D.messages);
    const hours = D.hours || [];
    const top = Math.max(1, ...hours);
    const peak = hours.indexOf(Math.max(...hours));
    const h12 = (h) => `${h % 12 || 12}${h < 12 ? "am" : "pm"}`;
    add(
      inn(0, `<div class="kicker">🌙 The 3 AM Gremlin</div>`) +
        inn(1, `<div class="huge">${count(nightPct, { suffix: "%" })}</div>`) +
        inn(2, `<div class="mid">of your messages were sent between <strong>1 and 5 AM</strong>.</div>`) +
        inn(4, `<div><div class="hist">${hours.map((h, i) => `<i class="${h ? "on" : ""}${i >= 1 && i < 5 ? " night" : ""}" style="--d:${500 + i * 35}ms" data-h="${(h / top) * 100}"></i>`).join("")}</div><div class="hist-axis"><span>12a</span><span>6a</span><span>12p</span><span>6p</span><span>12a</span></div></div>`) +
        inn(6, `<p class="body">Peak yap hour: <strong>${h12(peak)}</strong>. ${nightPct >= 15 ? "Statistically, you are a raccoon." : nightPct >= 5 ? "Occasional gremlin. Sleep is a suggestion." : "You sleep like a normal person. Suspicious."}</p>`),
      { rain: nightPct >= 10 ? ["🦝", "🌙", "☕"] : null },
    );

    // Worst day + presumed dead.
    const cards = [];
    if (D.worst_day) cards.push(["🌋 Your worst day", `${fmt(D.worst_day.count)} messages`, `${day(D.worst_day.date)}. Whatever happened, you had a lot to say about it.`]);
    if (D.silence) cards.push(["⚰️ Presumed dead", `${plural(D.silence.days, "day")} of silence`, `${day(D.silence.from)} → ${day(D.silence.to)}. ${D.silence.days >= 30 ? "We had a little funeral. You came back. Awkward." : D.silence.days >= 7 ? "We almost checked on you. Almost." : "A short nap. Barely noticed."}`]);
    if (D.joined_at) {
      const joined = D.joined_at.slice(0, 10);
      const years = (Date.now() - new Date(D.joined_at)) / 3.156e10;
      cards.push(["🪦 Veteran status", `Here since ${new Date(`${joined}T12:00:00`).toLocaleDateString("en-US", { month: "short", year: "numeric" })}`, years >= 3 ? "Part of the furniture. Load-bearing furniture." : years >= 1 ? "Long enough to know where the bodies are buried." : "Fresh meat. Welcome. Don't look in #memes."]);
    }
    if (D.boosting_since) cards.push(["💎 Server booster", `Since ${day(D.boosting_since.slice(0, 10))}`, "You pay money to be here. Hero or hostage? Both."]);
    if (cards.length) {
      add(
        inn(0, `<div class="kicker">📅 Your timeline</div>`) +
          inn(1, `<div class="big">Moments we'll never forget.</div>`) +
          `<div class="cards">${cards.map(([t, v, s], i) => inn(2 + i, `<div class="card"><div class="t">${t}</div><div class="v">${v}</div><div class="s">${s}</div></div>`)).join("")}</div>`,
        { cls: "top" },
      );
    }

    // Most reacted message.
    if (D.top_message) {
      const T = D.top_message;
      add(
        inn(0, `<div class="kicker">🏆 Your greatest hit</div>`) +
          inn(1, `<div class="mid">Your most-reacted message got</div>`) +
          inn(2, `<div class="huge">${count(T.reactions)}</div>`) +
          inn(3, `<div class="mid">reactions on ${day(T.date)}.</div>`) +
          `<div class="emojis">${(T.emojis || []).map((e, i) => `<span class="pop" style="--d:${1000 + i * 260}ms">${emojiHtml(e)}<sub>${e.count}</sub></span>`).join(" ")}</div>` +
          inn(7, `<p class="body">${fmt(D.reactions_received)} reactions all year. ${D.reactions_received > 300 ? "The people love you. Or love laughing at you. Same thing." : "Not viral, but your mom would be proud."}</p>`) +
          inn(8, jump(T.url, "🔍 Open the evidence ↗")),
        { rain: rainOf(T.emojis, ["🏆", "🔥"]) },
      );
    }

    // Signature emoji.
    const emojis = D.emojis || [];
    if (emojis.length) {
      const fav = emojis[0];
      add(
        inn(0, `<div class="kicker">😶‍🌫️ Your signature emoji</div>`) +
          `<div class="center in" style="--d:500ms"><div class="huge"><span class="float">${emojiHtml(fav, "1em")}</span></div></div>` +
          inn(3, `<div class="big" style="text-align:center">${count(fav.count)} times.</div>`) +
          inn(5, `<p class="body" style="text-align:center">${fav.emoji === "💀" ? "You died so many times you should be a ghost by now." : fav.emoji === "😂" ? "😂 in this economy? Boomer behaviour, but okay." : fav.id ? "A custom emoji. You have taste. Questionable taste, but taste." : "This is basically your personality now."}</p>`) +
          (emojis.length > 1 ? inn(7, `<div class="emojis center" style="text-align:center;font-size:30px">${emojis.slice(1).map((e) => `<span title="${e.count}">${emojiHtml(e)}</span>`).join(" ")}</div><p class="small" style="text-align:center">The supporting cast.</p>`) : ""),
        { rain: rainOf([fav], ["✨"]) },
      );
    }

    // Favourite subject.
    const subj = D.subjects || {};
    if ((subj.top || []).length) {
      const fav = subj.top[0];
      const maxShare = Math.max(...subj.top.map((t) => t.share));
      const O = subj.obsession;
      const jokes = {
        "League": "Touch grass? You'd rather touch Diamond.",
        "WoW": "Azeroth is your real home. This server is a summer cottage.",
        "Sports": "Armchair coach. Zero clubs, many opinions.",
        "Food": "Your stomach has a seat in this server.",
        "Work & school": "Even on Discord you're on the clock. Seek help.",
        "Money": "Talks about money a lot. Has very little of it. Classic.",
        "Politics": "Every group chat needs one. Unfortunately it's you.",
        "Romance": "Down horrendous, and the transcripts prove it.",
        "Partying": "Your liver filed a formal complaint.",
        "Shows & movies": "Professional couch critic.",
        "Music": "The server's unpaid DJ.",
        "Tech": "Asks the AI before asking us. We noticed.",
        "Other games": "Plays every game except the one we're all playing.",
        "Krillion": "You talk about krill more than a marine biologist. Concerning.",
        "Wordle": "Five letters. Six guesses. One personality.",
      };
      add(
        inn(0, `<div class="kicker">🗣️ Your favourite subject</div>`) +
          inn(1, `<div class="mid">When you open your mouth, it's usually about</div>`) +
          `<div class="center in" style="--d:600ms"><div class="huge"><span class="float">${esc(fav.emoji)}</span></div></div>` +
          inn(3, `<div class="big" style="text-align:center">${esc(fav.name)}</div>`) +
          inn(4, `<p class="body" style="text-align:center">${esc(jokes[fav.name] || "A true specialist.")}</p>`) +
          `<div class="cards">${subj.top.map((t, i) => inn(5 + i * 0.6, `<div class="meter wide"><span>${esc(t.emoji)} ${esc(t.name)}</span><div class="track"><div class="fill" style="--d:${400 + i * 150}ms" data-w="${(t.share / maxShare) * 100}"></div></div><span class="x"><b>${fmt(t.count)}</b> msgs</span></div>`)).join("")}</div>` +
          (subj.home ? inn(7, `<p class="small">🏠 You live in <strong>#${esc(subj.home.name)}</strong> (${subj.home.share}% of your messages). ${subj.home.share >= 80 ? "Have you considered other rooms?" : "A well-travelled yapper."}</p>`) : "") +
          (O ? inn(8, `<p class="small">Obsession detected: you bring up <strong>${esc(O.emoji)} ${esc(O.name)}</strong> ${fmt(O.lift, 1)}× more than the average chungus.</p>`) : ""),
        { rain: [fav.emoji] },
      );
    }

    // Rot meter: quiz on the favourite rot word, then the meter.
    const R = D.rot || {};
    if (R.total >= 3 && R.favourite) {
      add(
        inn(0, `<div class="kicker">🧠 Brain rot check</div>`) +
          inn(1, `<div class="big">Which rot word did you say the most?</div>`) +
          inn(2, `<p class="body">Be honest. The bot already knows.</p>`) +
          inn(3, `<div class="choices interactive">${R.words.map((w) => `<button class="choice" data-v="${esc(w.name)}" style="font-size:19px">${esc(w.name)}</button>`).join("")}</div>`) +
          `<div class="quiz-out"></div>`,
        {
          onEnter: (el) =>
            answerQuiz(el, R.favourite.name, (right) =>
              `It was <strong>${esc(R.favourite.name)}</strong>, ${plural(R.favourite.count, "time")}. ${right ? "You know your rot. That's somehow worse." : "You don't even know your own rot. Total decomposition."}`,
            ),
        },
      );
    }
    {
      const maxW = Math.max(1, ...(R.words || []).map((w) => w.count));
      const rank = R.rank;
      const level = !R.total ? "0% rot. Clean brain. Disgusting." : rank === 1 ? "MAXIMUM ROT. Fully composted." : rank <= 3 ? "Advanced rot. Scientists are concerned." : R.total >= 10 ? "Moderate rot. Spreading." : "Early-stage rot. Still treatable.";
      add(
        inn(0, `<div class="kicker">🧠 The Rot Meter</div>`) +
          inn(1, `<div class="huge ${rank === 1 ? "bad" : ""}">${count(R.total || 0)}</div>`) +
          inn(2, `<div class="mid">rot words said this year.${rank ? ` <strong>#${rank}</strong> of ${R.rotters} rotters.` : ""}</div>`) +
          inn(3, `<div class="rotbar"><i data-w="${rank ? Math.max(8, 100 - ((rank - 1) / Math.max(1, R.rotters - 1)) * 92) : 3}"></i></div><div class="hist-axis"><span>🧼 healthy</span><span>🧟 rotted</span></div>`) +
          `<div class="cards">${(R.words || []).map((w, i) => inn(4 + i * 0.4, `<div class="meter wide"><span>${esc(w.name)}</span><div class="track"><div class="fill" style="--d:${500 + i * 120}ms" data-w="${(w.count / maxW) * 100}"></div></div><span class="x"><b>${w.count}</b></span></div>`)).join("")}</div>` +
          inn(8, `<p class="body">${level}${R.favourite ? ` Favourite rot: <strong>${esc(R.favourite.name)}</strong>.` : ""}</p>`),
        { cls: "top", rain: R.total ? ["🧠", "🧟", "🪱"] : ["🧼"] },
      );
    }

    // Media + mouth.
    const M = D.media || {};
    const media = [
      ["🎞️ GIF dealer", M.gifs, "GIFs", M.gifs > 100 ? "Words? Never heard of them." : "Tasteful usage."],
      ["📸 Photo dump", M.images, "images", M.images > 100 ? "Your camera roll has been leaking." : "A modest gallery."],
      ["🎬 Videos", M.videos, "videos", "Mostly bangers, presumably."],
      ["🔗 Links", M.links, "links", M.links > 100 ? "You are the server's RSS feed." : "Curated. Allegedly."],
      ["🧸 Stickers", M.stickers, "stickers", "Peak communication."],
    ].filter((x) => x[1] > 0);
    if (media.length) {
      add(
        inn(0, `<div class="kicker">📦 Content dump</div>`) +
          inn(1, `<div class="big">You don't talk. You <em>post</em>.</div>`) +
          `<div class="cards">${media.slice(0, 4).map(([t, n, w, s], i) => inn(2 + i, `<div class="card"><div class="t">${t}</div><div class="v">${fmt(n)} ${w}</div><div class="s">${s}</div></div>`)).join("")}</div>`,
        { cls: "top" },
      );
    }

    const editPct = pct(D.edited, D.messages);
    const mouth = [
      ["🔠 CAPS LOCK RAGE", `${fmt(D.caps)} SCREAMS`, D.caps > 50 ? "YOUR CAPS LOCK KEY IS LOAD-BEARING." : D.caps > 10 ? "OCCASIONALLY UNHINGED." : "Calm and lowercase. Serial-killer energy."],
      ["✏️ Edited", `${editPct}% of messages`, editPct >= 15 ? "Never trust a first draft. Especially yours." : editPct >= 5 ? "A careful editor. Or a coward." : "Send and pray. Respect."],
      ["😂 Laugh economy", `${fmt(D.laughs)} ahahs · ${fmt(D.bros)} bros`, D.laughs > 500 ? "You laughed out loud this many times? Doubt." : D.laughs > 100 ? "A healthy laugh track." : "Measured laughter. Robotic, even."],
    ];
    const swears = D.swear_words || [];
    mouth.push(["🤬 Swear jar", `${fmt(D.swears)} coins`, swears.length ? `Top shelf: ${swears.map((s) => `<strong>${esc(s.word)}</strong> ×${s.count}`).join(", ")}. ${D.swears > 200 ? "Your mom is so disappointed." : "Mild. Tasteful profanity."}` : "Zero swears. Who hurt you? (Nobody, apparently.)"]);
    add(
      inn(0, `<div class="kicker">🗯️ Your mouth, audited</div>`) +
        `<div class="cards">${mouth.map(([t, v, s], i) => inn(1 + i, `<div class="card"><div class="t">${t}</div><div class="v">${v}</div><div class="s">${s}</div></div>`)).join("")}</div>`,
      { cls: "top" },
    );

    // Annoyance report: @everyone/@here and role pings.
    {
      const P = D.pings || {};
      const SP = (d.discord_server || {}).pings || {};
      const share = SP.everyone + SP.roles ? pct(P.total || 0, SP.everyone + SP.roles) : 0;
      const quip = !P.total
        ? "Zero mass pings. You have never woken anyone up for no reason. A saint. Suspicious."
        : P.rank === 1
          ? "The loudest person in the server. Every phone vibrates in fear when you start typing."
          : P.total >= 25
            ? "A notification machine. People have muted the server because of you specifically."
            : "Occasional summoner. Annoying, but in moderation.";
      add(
        inn(0, `<div class="kicker">📢 The annoyance report</div>`) +
          inn(1, `<div class="mid">You pinged a whole crowd</div>`) +
          inn(2, `<div class="huge ${P.rank === 1 ? "bad" : ""}">${count(P.total || 0)}</div>`) +
          inn(3, `<div class="mid">times this year.${P.rank ? ` <strong>#${P.rank}</strong> of ${SP.pingers} pingers.` : ""}</div>`) +
          `<div class="grid2">` +
          inn(4, `<div class="card"><div class="t">📣 @everyone / @here</div><div class="v">${fmt(P.everyone || 0)}</div><div class="s">${P.everyone ? "Woke up the entire server." : "Never. Respect."}</div></div>`) +
          inn(5, `<div class="card"><div class="t">👥 Role pings</div><div class="v">${fmt(P.roles || 0)}</div><div class="s">${P.favourite_role ? `Favourite victim: <strong>@${esc(P.favourite_role.name)}</strong> (${P.favourite_role.count}×)` : "No roles harmed."}</div></div>`) +
          `</div>` +
          inn(7, `<p class="body">${quip}${share ? ` That's <strong>${share}%</strong> of every mass ping in the server.` : ""}</p>`),
        { rain: P.total ? ["📢", "🔔", "😤"] : ["😇"] },
      );
    }

    // People: ride-or-die and pings.
    if (D.ride_or_die || D.pinged_by || D.pinged_most) {
      const parts = [];
      if (D.ride_or_die) {
        const p = who(d, D.ride_or_die.id);
        parts.push(inn(1, `<div class="center">${face(p, "lg")}</div>`), inn(2, `<div class="big" style="text-align:center">${esc(p.name)}</div>`), inn(3, `<p class="body" style="text-align:center"><strong>${fmt(D.ride_or_die.count)} replies</strong> between you two. ${D.ride_or_die.count > 200 ? "Get a room. Get a server. Oh wait." : "A beautiful friendship, measured in replies."}</p>`));
      }
      const pings = [];
      if (D.pinged_by) pings.push(["📣 Pings you the most", who(d, D.pinged_by.id), D.pinged_by.count]);
      if (D.pinged_most) pings.push(["🔔 You ping the most", who(d, D.pinged_most.id), D.pinged_most.count]);
      parts.push(`<div class="cards">${pings.map(([t, p, n], i) => inn(5 + i, `<div class="card row">${face(p)}<div><div class="t">${t}</div><div class="v">${esc(p.name)}</div><div class="s">${plural(n, "ping")}. ${i === 0 ? "They need you. Or need something from you." : "Let them breathe."}</div></div></div>`)).join("")}</div>`);
      add(inn(0, `<div class="kicker">💞 Your ride-or-die</div>`) + parts.join(""), { rain: ["💞", "🤝"] });
    }

    // Hype moments.
    const H = D.hype;
    if (H) {
      const partner = H.partner ? who(d, H.partner.id) : null;
      const B = H.biggest || {};
      add(
        inn(0, `<div class="kicker">🔊 Hype moments</div>`) +
          inn(1, `<div class="huge">${count(H.moments)}</div>`) +
          inn(2, `<div class="mid">times the chat completely lost it and you were part of the problem.</div>`) +
          inn(3, `<p class="body">${fmt(H.messages)} of your messages were pure noise: CAPS, AHAHAH, LETSSSS GO. ${H.moments >= 20 ? "Unpaid hype man. Full-time position." : H.moments >= 5 ? "Reliable crowd noise." : "Occasionally unhinged. Healthy."}</p>`) +
          (partner ? inn(5, `<div class="card row">${face(partner)}<div><div class="t">🎺 Hype partner</div><div class="v">${esc(partner.name)}</div><div class="s">${plural(H.partner.count, "meltdown")} together. Two braincells, both on fire.</div></div></div>`) : "") +
          (B.messages ? inn(6, `<div class="card"><div class="t">💥 Your biggest one</div><div class="v">${B.messages} messages in ${plural(B.minutes, "minute")}</div><div class="s">${day(B.date)}, ${B.people} people screaming at once.</div></div>`) : "") +
          inn(7, jump(B.url, "📼 Rewatch the chaos ↗")),
        { cls: "top", rain: ["🔊", "🔥", "🗣️", "😭"] },
      );
    }

    // Feuds, with a dramatic reveal.
    const N = D.nemesis;
    if (N) {
      const me = who(d, d.user);
      const them = who(d, N.id);
      const B = N.best || {};
      const ratio = N.fired / Math.max(1, N.taken);
      add(
        inn(0, `<div class="kicker">⚔️ Feuds</div>`) +
          inn(1, `<div class="big">Somebody really got under your skin this year.</div>`) +
          inn(2, `<p class="body">We counted every shot fired. Every "t'es cave". We know who it was.</p>`) +
          inn(3, `<div class="btns interactive" style="justify-content:center"><button class="btn" id="reveal">🥁 Reveal your nemesis</button></div>`) +
          `<div class="reveal" hidden>` +
          `<div class="duel">${face(me, "lg")}<span class="versus wobble">VS</span>${face(them, "lg")}</div>` +
          `<div class="big" style="text-align:center">${esc(them.name)}</div>` +
          `<div class="vs"><div class="lane"><span>🔫 Fired</span><div class="track"><div class="fill" data-w="${(N.fired / Math.max(N.fired, N.taken)) * 100}"></div></div><span>${N.fired}</span></div><div class="lane"><span>🩸 Taken</span><div class="track"><div class="fill dim" data-w="${(N.taken / Math.max(N.fired, N.taken)) * 100}"></div></div><span>${N.taken}</span></div></div>` +
          `<div class="card"><div class="t">The beef</div><div class="v">${plural(N.total, "shot")} traded</div><div class="s">${ratio >= 2 ? "You're the aggressor. They're just trying to live." : ratio <= 0.5 ? "They keep coming for you. What did you DO?" : "Perfectly balanced hatred, as all things should be."}${B.reactions ? ` The most savage one got <strong>${plural(B.reactions, "reaction")}</strong> on ${day(B.date)}.` : ""}</div></div>` +
          jump(B.url, "🍿 See the most savage shot ↗") +
          `</div>`,
        {
          onEnter: (el) => {
            el.querySelector("#reveal").addEventListener("click", (e) => {
              e.stopPropagation();
              e.currentTarget.parentElement.remove();
              const r = el.querySelector(".reveal");
              r.hidden = false;
              r.classList.add("in");
              animateCounts(r);
              rain(["⚔️", "🔥", "🥊", "🍿"]);
            });
          },
        },
      );
    } else {
      add(
        inn(0, `<div class="kicker">⚔️ Feuds</div>`) +
          inn(1, `<div class="huge">0</div>`) +
          inn(2, `<div class="mid">nemeses.</div>`) +
          inn(4, `<p class="body">${D.shots && D.shots.fired ? `You fired ${plural(D.shots.fired, "shot")} but nobody fired back. Ignored. That's worse.` : D.shots && D.shots.taken ? `You took ${plural(D.shots.taken, "shot")} and never fired back. Turn the other cheek? Or scared?` : "No beef. Either you're a peacekeeper or you're scared. We know which one."} 🕊️</p>`),
        { rain: ["🕊️"] },
      );
    }

  }

  // ---------------------------------------------------------------- server (everyone gets these)
  function serverSlides(d, add) {
    const S = d.discord_server || {};
    const G = d.server || {};
    const D = d.discord && d.discord.messages ? d.discord : null;
    const T = S.totals || {};
    if (S.messages) {
      const share = D ? pct(D.messages, S.messages) : 0;
      add(
        inn(0, `<div class="kicker">🌍 The server's ${d.year}</div>`) +
          inn(1, `<div class="mid">Together, ${S.people} of us sent</div>`) +
          inn(2, `<div class="huge" style="font-size:clamp(56px,18vw,96px)">${count(S.messages)}</div>`) +
          inn(3, `<div class="mid">messages. ${fmt(S.words)} words. Zero of them important.</div>`) +
          inn(5, `<p class="body">That's <strong>${fmt(S.per_day)} messages a day</strong>, every day. ${D ? `You wrote <strong>${share}%</strong> of all of it. ${share >= 20 ? "This server is basically your diary." : share >= 5 ? "A proper contributor." : "A rounding error, but a beloved one."}` : "You wrote none of it. Respect the lurk."}</p>`) +
          `<div class="grid2 stats">${[
            ["🤬", T.swears, "swears"],
            ["😂", T.laughs, "laughs"],
            ["🔠", T.caps, "CAPS screams"],
            ["🎞️", T.gifs, "GIFs"],
            ["📸", T.images, "images"],
            ["✨", T.reactions, "reactions"],
          ].map(([e, n, w], i) => inn(6 + i * 0.4, `<div class="card"><div class="v">${e} ${fmt(n || 0)}</div><div class="s">${w}</div></div>`)).join("")}</div>`,
        { cls: "top", rain: ["🌍", "💬", "🦐"] },
      );

      const hours = S.hours || [];
      const top = Math.max(1, ...hours);
      const peak = hours.indexOf(Math.max(...hours));
      const night = hours.slice(1, 5).reduce((a, b) => a + b, 0);
      const h12 = (h) => `${h % 12 || 12}${h < 12 ? "am" : "pm"}`;
      add(
        inn(0, `<div class="kicker">🕰️ The server clock</div>`) +
          inn(1, `<div class="mid">The server is loudest at</div>`) +
          inn(2, `<div class="huge">${h12(peak)}</div>`) +
          inn(3, `<div><div class="hist">${hours.map((h, i) => `<i class="${h ? "on" : ""}${i >= 1 && i < 5 ? " night" : ""}" style="--d:${400 + i * 35}ms" data-h="${(h / top) * 100}"></i>`).join("")}</div><div class="hist-axis"><span>12a</span><span>6a</span><span>12p</span><span>6p</span><span>12a</span></div></div>`) +
          inn(5, `<p class="body">${peak >= 9 && peak <= 17 ? "Peak yapping during work hours. Our employers would love to know." : peak >= 18 ? "Evenings. After work, before sleep, instead of everything else." : "Peak hour is in the morning. Who hurt you?"} <strong>${fmt(night)}</strong> messages sent between 1 and 5 AM. The raccoons are among us.</p>`) +
          (S.busiest_day ? inn(6, `<div class="grid2"><div class="card"><div class="t">📈 Loudest day</div><div class="v">${day(S.busiest_day.date)}</div><div class="s">${fmt(S.busiest_day.count)} messages</div></div>${S.quietest_day ? `<div class="card"><div class="t">🦗 Quietest day</div><div class="v">${day(S.quietest_day.date)}</div><div class="s">${plural(S.quietest_day.count, "message")}. Peace.</div></div>` : ""}</div>`) : ""),
      );

      const channels = S.channels || [];
      if (channels.length) {
        const max = channels[0].count;
        const dead = channels.length > 5 ? channels[channels.length - 1] : null;
        add(
          inn(0, `<div class="kicker">📺 Channel leaderboard</div>`) +
            inn(1, `<div class="big">Where the yapping happened.</div>`) +
            `<div class="cards">${channels.slice(0, 5).map((c, i) => inn(2 + i * 0.5, `<div class="meter wide"><span>#${esc(c.name)}</span><div class="track"><div class="fill" style="--d:${400 + i * 140}ms" data-w="${Math.max(2, (c.count / max) * 100)}"></div></div><span class="x"><b>${fmt(c.count)}</b></span></div>`)).join("")}</div>` +
            inn(5, `<p class="body">#${esc(channels[0].name)} has ${pct(channels[0].count, S.messages)}% of every message. The other channels are decorative.</p>`) +
            (dead ? inn(6, `<div class="card"><div class="t">🪦 Deadest channel</div><div class="v">#${esc(dead.name)}</div><div class="s">${plural(dead.count, "message")} all year. Pour one out.</div></div>`) : ""),
          { cls: "top" },
        );
      }

      const subjects = S.subjects || [];
      const rot = S.rot || {};
      const rotWords = [...(rot.words || [])].sort((a, b) => b.count - a.count);
      add(
        inn(0, `<div class="kicker">🧠 The server's brain</div>`) +
          (subjects.length ? inn(1, `<div class="mid">What we talk about: ${subjects.slice(0, 3).map((t) => `${esc(t.emoji)} <strong>${esc(t.name)}</strong>`).join(", ")}.</div>`) : "") +
          (subjects.length ? `<div class="cards">${subjects.map((t, i) => inn(2 + i * 0.4, `<div class="meter wide"><span>${esc(t.emoji)} ${esc(t.name)}</span><div class="track"><div class="fill" style="--d:${400 + i * 120}ms" data-w="${(t.count / subjects[0].count) * 100}"></div></div><span class="x"><b>${fmt(t.count)}</b></span></div>`)).join("")}</div>` : "") +
          (rot.total ? inn(5, `<div class="card"><div class="t">🧠 Server rot</div><div class="v">${fmt(rot.total)} rot words</div><div class="s">Most rotten: <strong>${esc(rotWords[0].name)}</strong> (${fmt(rotWords[0].count)}), then ${rotWords.slice(1, 3).map((w) => `${esc(w.name)} (${fmt(w.count)})`).join(", ")}. ${rot.rotters} people infected.</div></div>`) : "") +
          ((S.top_emojis || []).length ? inn(6, `<div class="card"><div class="t">😶 Server emojis</div><div class="emojis" style="font-size:34px">${S.top_emojis.map((e) => `<span title="${e.count}">${emojiHtml(e)}</span>`).join(" ")}</div></div>`) : ""),
        { cls: "top" },
      );

      // The loudest people: mass pings.
      const SP = S.pings || {};
      if ((SP.loudest || []).length) {
        const medals = ["🥇", "🥈", "🥉", "4", "5"];
        add(
          inn(0, `<div class="kicker">📢 The loudest people</div>`) +
            inn(1, `<div class="big">Who woke everyone up.</div>`) +
            inn(2, `<p class="body"><strong>${fmt(SP.everyone)}</strong> @everyone/@here and <strong>${fmt(SP.roles)}</strong> role pings this year.${SP.top_role ? ` Most-summoned role: <strong>@${esc(SP.top_role.name)}</strong> (${fmt(SP.top_role.count)}×).` : ""}</p>`) +
            `<div class="awards">${SP.loudest.map((l, i) => {
              const p = who(d, l.id);
              const you = l.id === d.user;
              return inn(3 + i * 0.5, `<div class="award ${you ? "you" : ""}">${face(p)}<div><div class="t">${medals[i]} ${l.everyone} everyone · ${l.roles} roles</div><div class="v">${esc(p.name)}${you ? " (you!)" : ""}</div></div><b>${fmt(l.total)}</b></div>`);
            }).join("")}</div>` +
            inn(7, `<p class="small">${SP.loudest[0].id === d.user ? "You're #1. Please, for the love of god, stop." : "Mute them. You have our blessing."}</p>`),
          { cls: "top", rain: ["📢", "🔔"] },
        );
      }

      const awards = S.awards || [];
      if (awards.length) {
        add(
          inn(0, `<div class="kicker">🏅 Server awards ${d.year}</div>`) +
            inn(1, `<div class="big">The winners nobody voted for.</div>`) +
            `<div class="awards">${awards.map((a, i) => {
              const p = who(d, a.id);
              const you = a.id === d.user;
              return inn(2 + i * 0.35, `<div class="award ${you ? "you" : ""}">${face(p)}<div><div class="t">${esc(a.emoji)} ${esc(a.title)}</div><div class="v">${esc(p.name)}${you ? " 👑 (you!)" : ""}</div></div><b>${fmt(a.count)}</b></div>`);
            }).join("")}</div>`,
          { cls: "top", rain: awards.some((a) => a.id === d.user) ? ["👑", "🏅", "🎉"] : ["🏅"] },
        );
      }
    }

    // Games and moments of the year.
    const cards = [];
    if (G.league_players) cards.push(["🎮 League", `${G.league_players} accounts tracked`, `${G.league_net != null ? `Combined net: <strong>${signed(G.league_net)} LP</strong>. ${G.league_net < 0 ? "As a server, we are going down together." : "Somehow, collectively, up."} ` : ""}${G.league_climbers != null ? `${G.league_climbers} of ${G.league_players} climbed.` : ""}`]);
    if (G.krillion_games) cards.push(["🦐 Krillion", `${fmt(G.krillion_games)} games by ${G.krillion_players} players`, "The krill have been thoroughly counted."]);
    if (S.hype_of_year) cards.push(["💥 Hype moment of the year", `${S.hype_of_year.messages} messages in ${plural(S.hype_of_year.minutes, "minute")}`, `${day(S.hype_of_year.date)}. ${S.hype_of_year.people} people, zero chill. ${fmt(S.hype_moments)} hype moments all year.${jump(S.hype_of_year.url, "📼 Watch it unfold ↗")}`]);
    const F = S.feud_of_year;
    if (F) {
      const fa = who(d, F.a), fb = who(d, F.b);
      cards.push(["🥊 Feud of the year", `${esc(fa.name)} vs ${esc(fb.name)}`, `${plural(F.total, "shot")} traded (${F.a_to_b} vs ${F.b_to_a}). ${S.feuds > 1 ? `One of ${S.feuds} active feuds. ` : ""}Somebody get these two a podcast.`]);
    }
    if (cards.length) {
      add(
        inn(0, `<div class="kicker">🎬 ${d.year}'s headlines</div>`) +
          inn(1, `<div class="big">Meanwhile, in the server…</div>`) +
          `<div class="cards">${cards.map(([t, v, s], i) => inn(2 + i, `<div class="card"><div class="t">${t}</div><div class="v">${v}</div><div class="s">${s}</div></div>`)).join("")}</div>`,
        { cls: "top" },
      );
    }
  }

  // Shared multiple-choice handler: options carry data-v; `explain(right)` returns the reveal text.
  function answerQuiz(el, answer, explain) {
    const out = el.querySelector(".quiz-out");
    el.querySelectorAll(".choice").forEach((b) => {
      b.addEventListener("click", (e) => {
        e.stopPropagation();
        if (el.dataset.answered) return;
        el.dataset.answered = "1";
        const right = b.dataset.v === String(answer);
        el.querySelectorAll(".choice").forEach((c) => c.classList.add(c.dataset.v === String(answer) ? "right" : "fade"));
        if (!right) b.classList.replace("fade", "wrong");
        out.innerHTML = inn(0, `<div class="card"><div class="v">${right ? "✅ Big brain." : "❌ Nope."}</div><div class="s">${explain(right)} Tap to continue.</div></div>`);
        if (right) rain(["✅", "🧠", "💬"]);
      });
    });
  }

  function quizEnter(el, avg, k) {
    const out = el.querySelector(".quiz-out");
    el.querySelectorAll(".choice").forEach((b) => {
      b.addEventListener("click", (e) => {
        e.stopPropagation();
        if (el.dataset.answered) return;
        el.dataset.answered = "1";
        const right = Number(b.dataset.v) === avg;
        el.querySelectorAll(".choice").forEach((c) => c.classList.add(Number(c.dataset.v) === avg ? "right" : "fade"));
        if (!right) b.classList.replace("fade", "wrong");
        out.innerHTML = inn(0, `<div class="card"><div class="v">${right ? "✅ Big brain." : "❌ Nope."}</div><div class="s">It was <strong>${fmt(k.average, 1)}</strong>. ${right ? "You know yourself. Rare." : "You don't even know yourself. Classic."} Tap to continue.</div></div>`);
        if (right) rain(["✅", "🧠", "🦐"]);
      });
    });
  }

  function prophecyHtml(d) {
    return (
      inn(0, `<div class="kicker">🔮 Your ${d.year + 1} prophecy</div>`) +
      `<div class="ball in" style="--d:300ms"><span class="float">🔮</span></div>` +
      inn(3, `<div class="oracle" id="oracle"></div>`) +
      inn(5, `<div class="btns interactive" style="justify-content:center"><button class="btn ghost" id="again">🔮 Ask again</button></div>`) +
      inn(6, `<p class="small" style="text-align:center">The Oracle of Chungus is never wrong. Legally, it is always wrong.</p>`)
    );
  }

  function prophecyEnter(d) {
    return (el) => {
      const oracle = el.querySelector("#oracle");
      let last = "";
      const ask = () => {
        const choices = (d.prophecies || []).filter((p) => p !== last);
        last = choices.length ? pick(choices) : "The Oracle is speechless.";
        oracle.classList.remove("shake");
        void oracle.offsetWidth;
        oracle.classList.add("shake");
        oracle.innerHTML = `“${md(last)}”`;
      };
      ask();
      el.querySelector("#again").addEventListener("click", (e) => {
        e.stopPropagation();
        ask();
      });
    };
  }

  // Rows for the summary card. `compact` keeps the card to about 10 rows by giving each
  // section its most important rows; Copy summary uses the full list.
  function summaryRows(d, compact = false) {
    const league = [], krill = [], disc = [];
    for (const L of d.league || []) {
      const lp = (p) => `${p.short} ${(p.label.match(/(\d+) LP$/) || [, ""])[1]}`.trim();
      league.push(["🎮 League", `${lp(L.start)} → ${lp(L.end)}`], ["Net LP", signed(L.net)], ["Peak", lp(L.peak)]);
    }
    const k = d.krillion;
    if (k && k.games) {
      krill.push(["🦐 Krillion games", k.games], ["Rank", k.rank ? `#${k.rank} of ${k.ranked_players}` : "Unranked"], ["Sea creature", `${k.spirit.emoji} ${k.spirit.title}`]);
      krill.push(["Average", fmt(k.average)], ["Best game", k.best ? `${k.best.score}/700` : "—"], ["Days won", k.daily_wins]);
    }
    const D = d.discord;
    if (D && D.messages) {
      const name = (id) => ((d.people || {})[id] || {}).name || "Classified";
      disc.push(["💬 Messages", `${fmt(D.messages)} (#${D.rank})`]);
      if (D.subjects && D.subjects.top && D.subjects.top[0]) disc.push(["🗣️ Favourite subject", `${D.subjects.top[0].emoji} ${D.subjects.top[0].name}`]);
      if (D.nemesis) disc.push(["⚔️ Nemesis", name(D.nemesis.id)]);
      if (D.rot && D.rot.rank) disc.push(["🧠 Rot", `#${D.rot.rank} · ${D.rot.favourite.name}`]);
      if (D.pings && D.pings.total) disc.push(["📢 Mass pings", `${fmt(D.pings.total)}${D.pings.rank ? ` (#${D.pings.rank})` : ""}`]);
      if (D.ride_or_die) disc.push(["💞 Ride-or-die", name(D.ride_or_die.id)]);
    }
    let rows;
    if (compact) {
      // Share 10 slots: Discord gets up to 4, League 2 per account, Krillion the rest.
      const discN = Math.min(disc.length, 4);
      const leagueN = Math.min(league.length, (d.league || []).length * 2, 10 - discN);
      const krillN = Math.min(krill.length, 10 - discN - leagueN);
      rows = [...league.slice(0, leagueN), ...krill.slice(0, krillN), ...disc.slice(0, 10 - leagueN - krillN)];
    } else {
      rows = [...league, ...krill, ...disc];
    }
    if (!rows.length) rows.push(["League", "—"], ["Krillion", "—"], ["Vibes", "Immaculate"], ["Grass touched", "Yes"]);
    return rows;
  }

  function summaryHtml(d) {
    return (
      inn(0, `<div class="kicker">That's a wrap 🎬</div>`) +
      inn(
        1,
        `<div class="summary"><h2>${esc(d.name)}'s ${d.year} Wrapped</h2><div class="grid2">${summaryRows(d, true)
          .map(([t, v]) => `<div><div class="t">${esc(t)}</div><div class="v">${esc(v)}</div></div>`)
          .join("")}</div><p class="small">${esc((d.verdicts || [])[0] || "")}</p></div>`,
      ) +
      inn(3, `<div class="btns interactive"><button class="btn" id="replay">↺ Replay</button><button class="btn ghost" id="copy">📋 Copy summary</button></div>`) +
      inn(4, `<p class="small">See you in ${d.year + 1}. Same rank, probably.</p>`)
    );
  }

  function summaryEnter(d) {
    return (el) => {
      el.querySelector("#replay").addEventListener("click", (e) => {
        e.stopPropagation();
        go(0);
      });
      el.querySelector("#copy").addEventListener("click", async (e) => {
        e.stopPropagation();
        const text = `🎁 ${d.name}'s ${d.year} Chungus Wrapped\n` + summaryRows(d).map(([t, v]) => `${t}: ${v}`).join("\n");
        try {
          await navigator.clipboard.writeText(text);
          toast("Copied. Share at your own risk.");
        } catch {
          toast("Couldn't copy. The krill blocked it.");
        }
      });
    };
  }

  // ---------------------------------------------------------------- player
  let slides = [];
  let index = 0;
  let current = null;
  let bars = null;

  function toast(text) {
    const t = document.createElement("div");
    t.className = "toast";
    t.textContent = text;
    frame.appendChild(t);
    setTimeout(() => t.remove(), 2200);
  }

  function rain(emojis, n = 26) {
    if (reduced || !emojis || !emojis.length) return;
    const layer = document.createElement("div");
    layer.className = "rain";
    for (let i = 0; i < n; i++) {
      const s = document.createElement("span");
      s.textContent = pick(emojis);
      s.style.left = `${Math.random() * 100}%`;
      s.style.fontSize = `${18 + Math.random() * 26}px`;
      s.style.animationDuration = `${2.4 + Math.random() * 2.6}s`;
      s.style.animationDelay = `${Math.random() * 1.4}s`;
      s.style.setProperty("--r", `${Math.random() * 720 - 360}deg`);
      layer.appendChild(s);
    }
    frame.appendChild(layer);
    setTimeout(() => layer.remove(), 6500);
  }

  function animateCounts(el) {
    el.querySelectorAll(".count").forEach((c) => {
      const to = Number(c.dataset.to), dec = Number(c.dataset.dec), sign = c.dataset.sign === "1", suffix = c.dataset.suffix || "";
      const render = (v) => (c.textContent = `${sign && v > 0 ? "+" : ""}${fmt(v, dec)}${suffix}`);
      if (reduced) return render(to);
      const start = performance.now() + 350, dur = 1400;
      const step = (now) => {
        const t = Math.min(1, Math.max(0, (now - start) / dur));
        render(to * (1 - Math.pow(1 - t, 3)));
        if (t < 1 && c.isConnected) requestAnimationFrame(step);
      };
      requestAnimationFrame(step);
    });
    setTimeout(() => {
      el.querySelectorAll("[data-w]").forEach((f) => (f.style.width = `${f.dataset.w}%`));
      el.querySelectorAll("[data-h]").forEach((f) => (f.style.height = `${Math.max(2, f.dataset.h)}%`));
    }, 120);
  }

  function paint(i) {
    const [a, b, c] = PALETTES[i % PALETTES.length];
    bg.style.background = `radial-gradient(120% 80% at 20% 10%, ${a} 0%, transparent 60%), radial-gradient(120% 90% at 90% 90%, ${c} 0%, transparent 65%), linear-gradient(160deg, ${b}, ${c})`;
    document.getElementById("b1").style.background = a;
    document.getElementById("b2").style.background = b;
    document.getElementById("b3").style.background = c;
  }

  // Shrink a slide's content until it fits the screen (small phones, long names, revealed
  // answers). Zoom keeps layout and taps right; the width is set back to the full screen so nothing spills sideways.
  function fit(slide) {
    const box = slide.firstElementChild;
    if (!box) return;
    box.style.zoom = "";
    box.style.width = "";
    const cs = getComputedStyle(slide);
    const room = slide.clientHeight - parseFloat(cs.paddingTop) - parseFloat(cs.paddingBottom);
    const across = slide.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight);
    let zoom = 1;
    for (let tries = 0; tries < 4; tries++) {
      const height = box.getBoundingClientRect().height;
      if (height <= room + 1) break;
      zoom = Math.max(0.62, zoom * (room / height) * 0.99);
      box.style.zoom = zoom;
      // A pixel width (not a percentage) scales with zoom the same way in every browser.
      box.style.width = `${across / zoom}px`;
      if (zoom === 0.62) break; // Past this, the slide scrolls instead.
    }
  }
  function fitWhenChanged(slide) {
    fit(slide);
    // Fonts and images can change the height after the first layout.
    requestAnimationFrame(() => fit(slide));
    setTimeout(() => fit(slide), 400);
    slide.querySelectorAll("img").forEach((img) => img.addEventListener("load", () => fit(slide), { once: true }));
    // Quiz answers and reveals add content later.
    new MutationObserver(() => fit(slide)).observe(slide.firstElementChild, {
      childList: true, subtree: true, attributes: true, attributeFilter: ["hidden"],
    });
  }
  addEventListener("resize", () => current && fit(current));

  function go(i) {
    index = Math.max(0, Math.min(slides.length - 1, i));
    const s = slides[index];
    paint(index);
    // The oversized background makes the frame scrollable; a focused button must not shift it.
    frame.scrollLeft = frame.scrollTop = 0;
    if (current) current.remove();
    frame.querySelectorAll(".rain, .hint").forEach((n) => n.remove());
    current = document.createElement("section");
    current.className = `slide ${s.cls || ""}`;
    current.innerHTML = `<div class="fit">${s.html}</div>`;
    frame.appendChild(current);
    fitWhenChanged(current);
    if (s.hint) {
      const h = document.createElement("div");
      h.className = "hint";
      h.textContent = s.hint;
      frame.appendChild(h);
    }
    [...bars.children].forEach((bar, j) => {
      bar.className = j < index ? "done" : j === index ? "now" : "";
    });
    animateCounts(current);
    if (s.rain) rain(s.rain);
    if (s.onEnter) s.onEnter(current);
  }

  function next() {
    if (index < slides.length - 1) go(index + 1);
  }
  function back() {
    if (index > 0) go(index - 1);
  }

  function mount(data) {
    slides = buildSlides(data);
    status.remove();
    bars = document.createElement("div");
    bars.className = "bars";
    bars.innerHTML = slides.map(() => "<i><b></b></i>").join("");
    frame.appendChild(bars);
    const brand = document.createElement("div");
    brand.className = "brand";
    brand.innerHTML = `<span>Chungus Wrapped</span><span>${esc(data.year)}</span>`;
    frame.appendChild(brand);
    frame.addEventListener("scroll", () => (frame.scrollLeft = frame.scrollTop = 0));
    // Tap the left third to go back, anywhere else to advance; buttons keep their clicks.
    frame.addEventListener("click", (e) => {
      if (e.target.closest(".interactive, button, a")) return;
      const r = frame.getBoundingClientRect();
      (e.clientX - r.left < r.width * 0.3 ? back : next)();
    });
    addEventListener("keydown", (e) => {
      if (e.key === "ArrowRight" || e.key === " " || e.key === "Enter") { e.preventDefault(); next(); }
      if (e.key === "ArrowLeft") { e.preventDefault(); back(); }
    });
    let sx = null;
    frame.addEventListener("touchstart", (e) => (sx = e.touches[0].clientX), { passive: true });
    frame.addEventListener("touchend", (e) => {
      if (sx == null) return;
      const dx = e.changedTouches[0].clientX - sx;
      sx = null;
      if (Math.abs(dx) > 60) (dx < 0 ? next : back)();
    });
    go(0);
  }

  load()
    .then(mount)
    .catch((err) => {
      paint(5);
      status.innerHTML = `<div><div class="spinner">🦐</div><p class="mid" style="margin-top:12px">${esc(err.message)}</p></div>`;
    });
})();
