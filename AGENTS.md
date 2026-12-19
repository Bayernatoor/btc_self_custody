# AGENTS.md, we_hodl_btc

Rust/Leptos site behind <https://www.wehodlbtc.com/>. Crate `we_hodl_btc` v0.5.0, edition 2021.

House rules: `~/programming/AGENTS.md`. Tech stack and structure: `README.md`. Architecture:
`docs/ARCHITECTURE.md`. Data fields: `docs/DATA_DICTIONARY.md`. This file covers what an agent
needs that those do not: commands, the traps, and where to look.

## Commands

### Stop `cargo leptos watch` before an agent session touches the data path

**It writes to the same database and the same `target/site` the work does**,
so a dev server left running during a schema or parser change corrupts both,
silently and in ways the tests pass through. Twice on 2026-11-16:

- A rebuild wrote `target/site/pkg` while watch was serving it, so the browser
  fetched a `.js` and a `.wasm` from different builds and every observatory
  page died with `tachys hydration.rs:163 unreachable` on a page nothing had
  touched. It reads as "the last change broke everything".
- `BACKFILL_VERSION` was bumped mid-change, watch restarted on the half-fixed
  binary, and its sweep stamped **2,278 rows at the new version with 535 of
  them empty**. `heights_needing_backfill` selects
  `backfill_version < BACKFILL_VERSION`, so those rows were excluded from
  every future sweep. The repair is another version bump, which costs a
  full-chain re-sweep.

The second one is the dangerous shape: a background writer stamping rows as
done with values a later fix would have changed. Nothing fails, nothing warns,
and the rows are unreachable afterwards.

So: stop watch first, run the server by hand against a **copy** of the
database when a change needs exercising, and bump the version again if a
sweep ran on code that then changed.

    cargo leptos watch                  # dev server on 127.0.0.1:8000, live reload on 3002
    ./target/debug/we_hodl_btc          # the built binary, which listens on 3000, not 8000
    cargo leptos build --release         # production build

Before pushing, the same three things CI runs, in order:

    cargo fmt --check
    cargo clippy --features ssr --all-targets -- -D warnings
    cargo test --features ssr

`git config core.hooksPath .githooks` wires those up: `pre-commit` runs fmt only (about a
second), `pre-push` runs all three. Green locally then means green in CI. Bypass with
`--no-verify` if you must.

**`cargo test` cannot see JavaScript, and one JS path renders attacker-controlled bytes.** So
`deploy.yml` runs a fourth gate:

    node scripts/test-heartbeat-feed-escaping.mjs

It evaluates `heartbeat-sse.js` against a DOM shim whose `innerHTML` setter **throws**, feeds six
XSS payloads through the notable-tx feed, and asserts each comes back as text in both the visible
cell and the title. The `innerHTML` trap is the part that matters: it catches payloads nobody
thought of, because it fails on the technique rather than on a blocklist.

Verify the harness itself whenever you touch it, by running it against the pre-fix file:

    git show 9f5ce03:assets/js/heartbeat-sse.js > assets/js/__mutant.js
    node scripts/test-heartbeat-feed-escaping.mjs ./assets/js/__mutant.js   # MUST exit non-zero
    rm assets/js/__mutant.js

A guard nobody has watched fail is not a guard, and this project has shipped five tests that
passed while proving nothing.

**Those three prove the code compiles and does what its tests assert. They prove nothing about
what an endpoint returns.** Run the app and call it before pushing:

    cargo leptos watch                  # one terminal
    bash scripts/probe-endpoints.sh     # another; read-only, all 37 endpoints

On 2026-09-08 that found five bugs the three gates had passed clean, across twelve reviewed
branches and 268 tests:

- `/api/stats/signaling?bit=99` returned **nothing at all**. `1i64 << bit` from an unvalidated
  query parameter panics in a debug build and takes the connection with it; in release it masks
  to `bit % 64` and answers as a different bit, which is worse.
- Ten server functions answered a reversed range with `500`, at twelve call sites. A wrong status
  is still a valid response, so no test noticed. Only half of this is fixable here: `server_fn`
  0.8.11 hardcodes `INTERNAL_SERVER_ERROR` for every `ServerFnError`, so these still return 500.
  They now log at `warn` instead of `error`, which was the part doing damage, since a caller's
  bad range was burying real faults. A true 4xx needs a custom `FromServerFnError` type.
- `/blocks/{height}` for a missing height returned `200` carrying `{"error": ...}`.
- A box-drag on any chart zoomed the value axis as well as time, clipping the top bands off a
  stacked chart while the tooltip kept reporting them. The code, the option and the data were all
  correct; only the rendered view was wrong, so nothing static could have caught it.
- Both external price fetches were failing on the dev box, silently degrading the price overlay,
  Almanac prices and the Logbook's price columns to zero rather than surfacing an error. Cause was
  IPv6: hyper has no happy-eyeballs fallback, so a blackholed AAAA route (ProtonVPN's leak
  protection here) stalls a request that curl completes fine over IPv4. Observed on localhost and
  never tested against prod, which does not run ProtonVPN, so production may be unaffected.

Assert status codes in the integration tests when you add an endpoint, and keep the probe script
current: a check that only ever runs by hand is one that stops running.

The probe lives in `scripts/` rather than `notes/` on purpose. `notes/`, `tasks/` and `docs/` are
all gitignored, so anything referenced from this file has to sit somewhere tracked or the
instruction is dead on a fresh clone.

### Run the checks CI cannot, because one had been failing since September

**17 tests are `#[ignore]`d because they need the real database or the real node**, neither of
which exists on a runner. That is correct, and the cost of it is that nothing runs them unless
someone remembers. Nobody did: on 2026-11-19 `the_copy_still_matches_the_chain` turned out to
have been failing since **September**. A chart said P2PK outputs appear in roughly one block in
seven hundred; a burst starting 2026-11-15 had made it one in a hundred, and the guard that
existed to catch exactly that had never been asked.

    scripts/check-against-chain.sh                # copy against the chain, parity against Core, Heartbeat regtest smoke
    scripts/check-against-chain.sh --with-sweep   # plus the 3 sweep-safety tests, on a copy of the database
    python3 scripts/test-heartbeat-regtest-smoke.py [--poll-reorg]  # standalone Heartbeat SSR smoke against ephemeral regtest
    python3 scripts/record-heartbeat-regtest.py                     # regenerates tests/fixtures/heartbeat-core-sequence.json

Run it before a deploy, or weekly. It sources `.env` itself, prints SKIP with a reason for any
prerequisite it cannot meet, and counts skips separately from passes, because a check that
quietly does not run is the failure it exists to prevent. It exits non-zero on a real failure,
verified by breaking a drift row and watching it go red rather than by assuming.

**A filter matching no test counts as a failure, not a pass.** `cargo test` exits 0 when a
filter selects nothing, and the first real run of this script hit exactly that: two tests live
under `fifth_review_fixes::`, the filters did not say so, and one was reported green having run
nothing. So `run` counts the harness lines rather than trusting the exit code.

Two things it deliberately skips, both known gaps rather than oversights:

- **The classifier oracle**, `the_classifier_agrees_with_core` and `oracle_new_columns`. Their
  fixture is a hand-built list of (script hex, Core's label) that lived at
  `/tmp/claude-1000/script_oracle.json`. **Nothing in the repo regenerates it**, so a wiped
  `/tmp` means these cannot pass on any machine again. Either write the generator or delete the
  tests; leaving them is a third red that teaches people to ignore the other two.
- **The sweep tests**, which insist on `SWEEP_DRY_DB` pointing at a copy rather than the live
  file. `--with-sweep` makes the copy and removes it afterwards, and it is opt-in only because
  the copy is most of a gigabyte.

The four remaining `#[ignore]`d items are `dump_*` and are not tests: they assert nothing and
print data for a human. Leave them out.

`cargo run --bin backfill_missing_heights` is a one-shot maintenance utility and needs
`--features ssr`.

### The debug binary can fail to link, and the fix is `debug = 0`

**Observed 2026-09-14.** `cargo build --features ssr --bin we_hodl_btc` failed at the link step
with

    rust-lld: error: ...(.debug_str): section too large

and, at `debug = "line-tables-only"`, with hundreds of

    relocation R_X86_64_32 out of range: 4313024424 is not in [0, 4294967295]

which is the same cause seen twice: the debug info across the linked rlibs exceeds the 4 GB
addressable by 32-bit relocations. At full `debug = 2` on thunder it did not reach the linker at
all, getting SIGKILLed by the OOM killer instead (31 GB RAM, ~17 GB free).

`target/debug/incremental` had grown to **46 GB**, which is worth clearing on its own, but doing so
did not fix the link. What works:

    CARGO_PROFILE_DEV_DEBUG=0 cargo build --features ssr --bin we_hodl_btc

That is the probe as well as the fix, and it links in about 90 seconds. Nothing is committed to
change the profile, because a debugger-less dev build is the wrong default to impose; reach for the
env var when you need to run the binary.

**Untested:** whether `cargo leptos watch` hits the same wall. It builds the same bin, so expect
it to, and use the env var there too if it does. The lib, all tests and both `cargo check` targets
are unaffected, so the three CI gates never see this.

## The toolchain pin is deliberate

`rust-toolchain.toml` pins **1.97.1 exactly**, and nothing in `.github/workflows` names a
toolchain, so that file is the only place it is defined. It is an exact version rather than a
channel on purpose: with `stable`, a machine that has not run `rustup update` gets an older
clippy than the CI runner, so lints fire in CI that cannot be reproduced locally.

Bumping it is its own change: edit the version, run fmt and clippy, fix what the newer lints
find, commit that alone.

## Feature flags: the main trap

Two builds from one crate:

- `ssr` (default), server. Pulls in axum, tokio, rusqlite, r2d2, reqwest, zeromq, sha2,
  tower-http, tracing-subscriber, thiserror, futures.
- `hydrate`, the WASM bundle. None of the above exist.

**Anything touching `stats::{db,rpc,config,ingest,zmq_subscriber}` is ssr-only.** Referencing it
from code that also compiles to WASM breaks the hydrate build, and the error surfaces as a
confusing wasm-bindgen or missing-symbol failure rather than a clear one. Check both builds
before assuming a change is fine. `cargo clippy --features ssr` alone will not catch it.

## Leptos, WASM and JS interop

Each of these cost a real debugging session. They fail silently or with an error pointing
somewhere else, which is why they are written down.

**No inline content inside `<script>` tags in the `view!` macro.** Especially JSON or raw
strings. It breaks hydration and the whole app goes non-interactive with no error. Use external
`.js` files.

**`class:` directives cannot take Tailwind classes containing `/` or `[]`.** So no
`class:bg-white/10` or `class:bg-[#f7931a]`. Use a computed attribute instead:
`class=move || format!(...)`.

**A `forwards`-filled opacity animation keeps its stacking context after it finishes, so a
`fixed` overlay inside one cannot escape it.** `ObservatoryPage` wraps every observatory page in
`<section class="... opacity-0 animate-fadeinone">`. That section goes on creating a stacking
context long after the fade ends, which confines any `position: fixed` descendant to it, and the
sticky navbar (`z-30`, root stacking context) then paints over the descendant no matter how high
its z-index goes. The chart drawer sat at `z-index: 10003` and still lost. Probe, three cases side
by side in one static HTML file rendered headless: a `fixed` child of a plain ancestor overlays the
navbar, a child of the finished animation does not. Fix is `leptos::portal::Portal` to `<body>`
(precedent: the `stepper_v2` lightbox). Note `Portal` takes children as `Fn`, so build any `Vec`
inside the closure rather than capturing one, or you get `E0525 ... only implements FnOnce`.

**Never offset a fixed overlay by a hardcoded navbar height.** `top-[48px]` on the chart drawer was
already short of the ~53px navbar (~65px at `2xl`, from `py-4` plus `text-2xl`), and the advisory
banner sits *above* the navbar, so it pushed the navbar down and buried the drawer's first ~120px.
Anything anchored below the navbar has to be full-height-with-a-portal, or measured. The mobile
menu in `navbar.rs` carries the same lesson: it uses `absolute top-full` against the sticky navbar
rather than `fixed top-12`.

**`#![recursion_limit = "512"]` must be in both `lib.rs` and `main.rs`.** The bin crate compiles
separately and does not inherit the lib's limit. Testing only the lib locally means this first
appears in a CI or Docker build.

**A `<Show>` that is not in the SSR HTML does not get event handlers attached** when inserted
after hydration. The heartbeat hint overlay must start `signal(true)`; starting it `false` and
toggling after init produced an undismissable overlay because the click handler never attached.

**For JS touching Leptos-rendered `inner_html`, poll rather than observe.** `MutationObserver`
does not reliably catch Leptos hydration timing; `setInterval` does. Applies to the lightbox and
collapsible sections.

**Compute in Rust, not JS.** JS is for rendering and animation only. `heartbeat.js` reported
average block time as always 10 minutes because it re-derived a value Rust already had correct
from `LiveStats`. Pass computed values into JS; do not recompute them there.

**`prop:value` on a `<select>` does not survive SSR.** It is applied after hydration, so a page
rendered with a selection paints the control empty until WASM loads. Pair it with `selected` on
the options, which is an attribute and does render.

**A native `<select>` popup ignores your CSS.** The browser draws the option list, so a dark
`<select>` opened to a white list with white text, invisible. `[color-scheme:dark]` on the select
is what actually fixes it; explicit `bg-`/`text-` on each `<option>` and `<optgroup>` is the
fallback for platforms that honour one and not the other.

**Anything absolutely positioned inside arbitrary copy has to reset what it inherits.** A tooltip
placed next to a label picked up `white-space: nowrap` from an ancestor and ignored its own
width, running off the screen. Reset `whitespace`, `text-transform`, `font-weight`, `letter-spacing`
and text alignment on a floating element, not just its colours. Related: open such a thing
**downward**. Upward overflow at the top of the page goes behind the navbar and then off the
document, where it cannot be scrolled to; downward overflow is always reachable.

**`node --check` proves nothing about a JS module.** It validates syntax, and an undefined
reference is valid syntax. A broken heartbeat page shipped on 2026-08-07 because a scripted
`replace()` matched nothing (its anchor comment had already been rewritten), leaving `PARAMS`
referencing five constants that were never declared. `node --check` passed, `cargo check` passed,
and the page died at module-eval time. ESM failure is fatal to the whole graph, so
`heartbeat-audio.js` throwing meant `heartbeat.js` never defined its `window.*` functions and the
page hung on "Mining blocks..." with an unrelated-looking error.

After touching a module's top level, actually evaluate it:

    # /tmp/claude/probe.mjs
    globalThis.localStorage = { getItem: () => null, setItem: () => {} };
    globalThis.window = {};
    const m = await import(process.argv[2]);   # file:// URL

Two habits that follow: assert on every scripted replacement so a stale anchor fails loudly, and
prefer an editor-style edit over `sed`/`python` rewrites when the anchor may already have changed.

## ECharts

Three things about the library that are not bugs in our code and cost a session each to work out.

**A log axis labels every decade only when its bounds are exact powers of the base.** Otherwise it
labels the minimum, 1, and the maximum, and nothing else, however wide the span. Measured
2026-09-15 in Chrome 153 against ECharts 5.6.0, reading `axis.getViewLabels()` off the model:

    min 1,        max 1e8     -> 9 labels, one per decade
    min 0.000285, max 2.29e7  -> 3 labels: min, 1, max      (same span, fitted bounds)

`splitNumber` makes **no difference to either case**, at any height from 200px to 3200px. An
earlier version of this section said it was "a hint it can only honour by choosing how many
decades to step", which sounds right and is not what governs the label count. ECharts 5 has no
explicit tick list for a value or log axis, so bounds are the only lever, and **minor ticks**
(`minorTick` plus `minorSplitLine`, at 2, 3, 4 within each decade) are the only way to add
structure between labels.

That makes the sparse axis a direct cost of fitting bounds to data, which `set_axis_scale` does
deliberately: over 1Y difficulty spans 140T to 160T, under one decade, and rounding out to
enclosing decades pins every point to the axis floor. A span-dependent rule would get both.

Two consequences worth knowing before touching axis code. **The bound you set is not the bound
ECharts reports**, because a log axis holds its extent as an exponent: 22,900,000 comes back as
`10^log10(22900000)` = 22900000.00000002 and prints in full, and 140e12 comes back as
139,999,999,999,999. An `axisLabel.formatter` is therefore load-bearing rather than cosmetic on
every log axis. And the site loads **`echarts@5`, a floating major**, so there is no pinned
version; `echarts.version` reported 5.6.0 on 2026-09-15 while a version string inside the bundle
reads 5.6.1. Trust the runtime value.

Probe: `notes/chart-quality-2026-09-15/runs/axis-label-probe.md` and the pages beside it.

**A JS function cannot be serialised from Rust, so use a sentinel.** Rust writes a marker string
where the function belongs, and `stats.js` swaps in the real one. Used for SI axis labels, date
formats and the calendar-tick `axisLabel.interval` predicate. Any new one needs its constant
declared on both sides and a test asserting the option carries both halves.

**A time axis takes a per-level format object**, keyed `year`/`month`/`day`/`hour`/..., which is
plain JSON and needs no sentinel. Without it every tick level is formatted by one string, so a
one-day range shows no clock time and a one-week range shows bare day numbers.

## Content and data rules

The site is meant to read as authoritative reference, not as a blog.

**Verify every number.** Never take a block height, txid, fee, date or record from training data.
Query the local database first (`SELECT height, size FROM blocks ORDER BY size DESC LIMIT 1`), or
verify against multiple sources. A previous "largest block" claim was wrong: training data said
774,628, the database says 836,964 at 3.99 MB. Inaccurate data destroys the site's credibility.
If uncertain, flag it rather than guessing.

**No opinions on `/observatory` pages** unless mathematically provable or undisputed. Not
"Bitcoin's most significant upgrade since its creation" but "one of Bitcoin's largest protocol
upgrades". Stick to verifiable facts: heights, dates, tx counts, BIP numbers.

**Tone:** professional and objective but not boring. Hedged where hedging is honest (can,
suggests, tends to, indicates). No absolutes unless factual, nothing exaggerated or superfluous.
Match the existing copy rather than introducing a new voice.

## Layout

    src/app.rs              router, HTML shell, meta
    src/guides.rs           wallet/level/platform definitions, single source of truth
    src/guides_v2.rs        the v2 guide model
    src/routes/             pages; routes/observatory/ is the data-visualisation section
    src/stats/              the whole data subsystem, ssr-only
    src/stats/charts/       chart builders per topic
    src/extras/             shared UI (navbar, footer, stepper, accordion, spinner, schema)
    src/helpers/markdown.rs markdown rendering for faqs/
    src/faqs/               markdown content loaded at runtime
    style/tailwind.css      Tailwind v4 config, fonts, animations
    tasks/                  todo.md, lessons.md, refactor-tracker.md (live state; todo.md scanned by master-list)
    docs/                   architecture, data dictionary, heartbeat designs, ops runbooks
    notes/                  design system, guide specs, mockups

## Data subsystem

Reads from your own bitcoind over RPC and ZMQ into SQLite. Configuration is entirely by
environment:

    BITCOIN_STATS_DB_PATH          BITCOIN_STATS_RPC_URL
    BITCOIN_STATS_RPC_USER         BITCOIN_STATS_RPC_PASSWORD
    BITCOIN_STATS_RPC_CONCURRENCY  BITCOIN_STATS_INITIAL_INGEST
    BITCOIN_STATS_ZMQ_BLOCK        BITCOIN_STATS_ZMQ_TX
    BITCOIN_STATS_ZMQ_SEQUENCE

`*.db`, `*.db-shm`, `*.db-wal` are gitignored. `bitcoin_stats.db` is ~500 MB locally and is not
reproducible quickly, so do not delete it casually.

**`WHERE height % 2016 = 0` cannot use an index, so generate the heights instead.** A recursive CTE
producing multiples of 2,016 and joining `blocks` by primary key measured **2.1ms warm against
19.3ms** for the modulo form on 967,000 rows (2026-09-16); `query_retargets_for_window` is the
worked example. The same shape applies to any "every Nth height" question.

**A daily mean cannot recover a per-block event, and difficulty is the worked example.** A retarget
lands at an arbitrary moment, so the day holds blocks from two epochs and its mean is neither of
them. Worse, block 899,136 is stamped 2025-05-31 00:01:30, so that day carries only the new
difficulty and is indistinguishable from a blend day. Read the event's own row; do not infer it
from `daily_blocks`.

### The Runes classifier changed at `BACKFILL_VERSION` 15 without a re-sweep

**Do this on the next bump, whatever prompts it.** On 2026-11-18 `classify` stopped treating any
OP_RETURN of six bytes or fewer as Runes. A runestone is `6a5d` (OP_RETURN OP_13) and was already
caught by the prefix test above it, so the length branch only ever added errors. Sampled against
the node over three windows spanning the whole Runes era:

| blocks | `6a5d` runestones | caught by the length rule |
|---|---|---|
| 840,000-840,009, Runes launch | 39,418 | 4 |
| 900,000-900,009 | 12,691 | 5 |
| 975,880-975,899 | 103,774 | 15 |

What it caught was `6a00` (an empty push), `6a046e6f7065` ("nope") and similar: 0.01% to 0.04%,
none of it Runes.

**The version was deliberately not bumped**, because 0.04% is well under the chart's visual
resolution and a full-chain sweep is not worth spending on a rounding error. The cost of that
choice is a discontinuity: earlier rows count those outputs as Runes, later ones as DataCarrier.
It moves `runes_count`, `runes_bytes` and `runes_fees` down a hair and `data_carrier_count` up
the same; `op_return_count` is unaffected, since both classes are OP_RETURN either way.

**Where the split falls is known, because of what production was doing that day.** A 13 to 15
sweep was running during the deploy, and `heights_needing_backfill` orders `height DESC`, so it
had already re-written everything from the tip down to about height 449,000 under the old rule,
the whole Runes era included. Every block still queued was below 840,000, where the rule never
fired, so the deploy changed nothing about the rest of that sweep. **The old classification
therefore covers 840,000 up to the tip as it stood on 2026-11-18, and only blocks after that
use the new rule.**

So the next sweep silently fixes it, and until then nothing warns. Which is the shape the watch
trap above is about, arrived at on purpose this time rather than by accident.

## Deployment

`.github/workflows/deploy.yml` on push to master: builds on the runner, runs `cargo test --lib`,
bumps the service-worker cache version, then rsyncs the binary and `target/site` to the droplet.
`scripts/deploy-remote.sh` then swaps them in atomically, keeping `.prev` copies, restarts the
`wehodlbtc` service, health-checks it, and rolls back to `.prev` on failure.

**The running app lives in `target/` on the droplet.** `cargo clean` there deletes production.
That constraint is remote-only; locally `target/` is disposable and worth cleaning, it reaches
tens of GB.

**The droplet is 2 vCPU / 4GB RAM / 80GB NVMe** (resized 2026-07-21 from 2GB/60GB, which swapped
continuously). Treat 4GB as the memory budget rather than headroom: the SSE heartbeat history
payload is tens of MB per build, and any RPC response parsed into a `serde_json::Value` instead
of a typed struct spikes proportionally to the response (`rpc::call_typed` exists for exactly
that reason). This lives here rather than only in `docs/ARCHITECTURE.md` because `docs/` is
gitignored, so nothing in it reaches a fresh clone or another machine.

## Color discipline

The site uses a dark editorial palette anchored by the navy surface ladder (`#071320`, `#081525`,
`#0a1a2e`, `#0d2137`) and Bitcoin orange (`#f7931a`, hover `#f4a949`). Semantic status tokens live
in `@theme` inside `style/tailwind.css`:

- `safe` (`#3cb37c` dot / `#7ed4ab` text / `#3cb37c` tint): confirmed, active, live, safe
- `caution` (`#e0a53c` dot / `#edc474` text / `#e0a53c` tint): pending, exposed, warning
- `alert` (`#d96363` dot / `#efa1a1` text / `#d96363` tint): negative, evicted, broken, error
- `info` (`#4c94c4` dot / `#8dc3e6` text / `#5ba0cf` tint): neutral secondary comparison, info

Rules for UI chrome (cards, pills, badges, callouts, navigation):

- **No raw Tailwind rainbow utilities** (`emerald-*`, `cyan-*`, `sky-*`, `indigo-*`, `violet-*`,
  `purple-*`, `fuchsia-*`, `pink-*`, `rose-*`, `lime-*`, `teal-*`, `red-*`, `green-*`, `blue-*`)
  and **no `#00e676`** in UI chrome. Use the `@theme` tokens above.
- **Categories and tags stay monochrome** (`bg-white/[0.05] text-white/75 border-white/10`).
  Color is reserved for interactive state (`#f7931a`), genuine status (`safe` / `caution` / `alert`),
  or neutral two-way comparisons (`btc` vs. `info`).
- **Multi-series charts and diagrams** may use distinct data colors from the curated 6-series
  editorial instrument palette (`#f7931a`, `#3b96c8`, `#34b37a`, `#e5b83b`, `#d96363`, `#9b6de0`), never
  for decorative UI chrome.

## Conventions

- **No infrastructure scripts in this repo.** iptables rules, cron jobs, systemd units, WireGuard
  configs and node setup scripts belong on the server or in a separate infra repo. Reference
  material for the Start9 and droplet setup goes in `docs/` as documentation, or stays local.
- `master` is kept linear. Rebase feature branches; never merge master into one.
- Never push without being asked. Stage work and hand over the commit command; GPG signing
  fails in sandboxed runs. **The handed-over command takes `-s`**, so it carries a
  `Signed-off-by` line: `git commit -s -m "..."`.
- **Just-in-time modularity (before every medium+ feature):** Check `tasks/refactor-tracker.md`
  (and any linked subsystem spec such as `notes/heartbeat-modularization-spec.md`) while scoping
  and ask explicitly: *"Which >2,500 LOC file is this feature about to touch, and should we carve
  out that seam first?"* Never mix pure structural code motion with new behavior in one branch —
  ship a zero-behavior preparatory split first (`git diff --color-moved`, identical re-exports,
  unchanged tests), put new domain logic in its own pure single-responsibility module from day 1,
  and update `tasks/refactor-tracker.md` when a split ships or a file crosses 2,500 LOC.
- **Self-review before handing over `git commit`.** After tests and clippy go green, switch out
  of builder mode and inspect `git diff --cached` as a hostile reviewer before presenting the
  commit command:
  1. **Sibling sweep:** `rg` for an existing sibling category, flag, or raw bitmask literal (not
     just the new symbol) so hardcoded SQL `UNION ALL` / `CASE` lists and JS switch tables stay
     in sync.
  2. **Restart and future-data check:** For any `init_schema` migration, cache, or background
     writer, verify what happens on restart #2 and with future rows (one-shot data migrations
     belong behind `schema_migrations`, never re-run unconditionally).
  3. **Fresh-eyes pass on large diffs:** For changes touching 10+ files, DB schemas, or parsers,
     run a read-only review subagent over `git diff --cached` before handing back.
- Comments explain why the current code is as it is, never how it got there.
- Prefer writing under 50 lines to adding a dependency. Lock exact versions.
- **That rule does not cover implementing a standard someone else has already vetted.** The point
  of this site is that the data comes from our own node; it is not that we hand-roll consensus
  parsing, cryptography or encodings to avoid a crate. Where a vetted implementation of a
  specification exists, use it and pin it. The rule exists to stop casual dependency growth for
  things we could write correctly in an afternoon, not to make us reimplement the block format.
- Never drop a table. `ALTER TABLE` plus a backfill.
- Compute in Rust, not JS. JS is for rendering only.
- `tasks/lessons.md` gets updated right after a correction, not at session end.

## Known gaps

- `Cargo.toml` sets `end2end-dir = "end2end"` but the directory on disk is `e2e/`, so
  `cargo leptos end-to-end` looks in a path that does not exist. Playwright config lives in
  `e2e/playwright.config.ts`; `.github/workflows/e2e.yml` runs it directly.
- `pathfinder/` and this repo were the only `active/bitcoin` projects without an `AGENTS.md`.
  This file closes half of that.
