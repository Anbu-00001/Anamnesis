# CLAUDE.md — orientation for an agent working on Anamnesis

This file exists so a future Claude (or any agent) can re-grasp this repo in one
read instead of re-deriving it from source every session. Keep it true; update it
when the shape of the code changes.

## What this is

`ana` is a local-first, offline, no-LLM CLI for fighting self-deception. You log a
falsifiable belief with a probability (binary) or a credible interval (numeric)
*before* the outcome is known; you resolve it later; the engine scores your
calibration. The thesis: **being able to tell true from false (discrimination) is
not the same as knowing how sure to be (calibration).** The report shows both.

## Architecture (one line each)

- [src/scoring.rs](src/scoring.rs) — **pure `std` math, no I/O.** Brier, log score,
  the CORP Brier decomposition (`corp_brier`, isotonic, reported against its
  noise floor; the exact-value Murphy grouping survives only as a deprecated
  alias), rank-based AUC,
  Lichtenstein–Fischhoff overconfidence, Winkler interval score, coverage, Wilson
  interval, empirical-Bayes shrinkage, an **anytime-valid calibration e-process**
  (`calibration_eprocess`: a mixture of betting martingales, valid under
  continuous peeking — answers "is the miscalibration real, or n-too-small noise?")
  and a **ridge-shrunk logistic recalibration map** (`fit_recalibration` →
  `Recalibration::apply`: `p ↦ σ(a+b·logit p)`, the mechanical self-correction),
  a **bootstrap Brier band** (`brier_ci_bootstrap`, seeded SplitMix64 → reproducible),
  a **recency-weighted EWMA Brier** (`ewma_brier`, a descriptive "lately" trend — *not*
  a control-chart alarm, which false-alarms at an agent's n), a
  **confidence-vocabulary** count (`distinct_forecasts`), a **selective-prediction
  risk–coverage curve** (`risk_coverage`: error among your surest calls vs all — when
  to trust your own judgement), a **stake-weighted Brier** (`brier_weighted`: are you
  miscalibrated on the calls that *matter*?) and a **dialectical-bootstrapping**
  aggregator (`dialectical_mean`: average a first estimate with a "consider the
  opposite" second — an elicitation aid, not a score) and a **conformal interval
  recalibration** (`conformal_width_factor`: the multiplier on your credible-interval
  half-widths that makes them hit nominal coverage — the numeric analogue of the
  recalibration map, the split-conformal quantile of standardized residuals) and a
  **sensitivity simulation** (`detection_rate`: how often the e-process would flag a
  forecaster `SENSITIVITY_SHRINK` too extreme on these very forecasts — printed beside
  "no miscalibration found" so a quiet test is not read as a clean bill). This is
  the load-bearing core; everything else is plumbing. Types: `Sample` (binary),
  `NumericSample` (interval). Tier 3 reuses the e-process two more ways: per-`kind:`
  (multicalibration — which prediction *type* is really miscalibrated, anytime-valid
  so tiny subgroups can't false-alarm) and on interval coverage (`prob=level`,
  `outcome=contained`) to gate the width correction; `fit_recalibration`'s `(a,b)`
  doubles as the Cox calibration slope/intercept the report reads aloud. The
  **decision gate** `decide` (`Act::{Proceed,Verify,Abstain}` + `Decision`) is the
  operational end: recalibrate the stated `p`, then apply Chow's reject threshold
  `τ = 1 − verify_cost/stake` (proceed iff `p̂ ≥ τ`; abstain below even odds) — a
  number becomes an action, and the bar climbs with the stakes. `mean_boldness`
  (outcome-free `mean(max(p,1−p))`) and `asmd` (absolute standardized mean
  difference, the covariate-balance / missing-not-at-random effect size) feed the
  report's **resolution-discipline** check — is the calibration computed on a fair
  sample of your calls, or a self-selected one? (An effect size and no test: the report
  speaks only past two standard errors of a chance split.) `no_order_rate` says how often
  the same forecasts would show no order if each were right; "your confidence sorts
  nothing" is a finding only where that is rare, and never where every call came out one way.
- [src/evidence.rs](src/evidence.rs) — **the order the sequential test consumes
  claims in**, and the single most subtle thing in the repo. Claims enter by a
  *due key* fixed at creation (`resolve_by`, else creation + a per-kind horizon
  stored on the claim). Ordering by *resolution time* — which shipped before, and
  looks chronological — is not a prefix of any fixed order, and made a perfectly
  calibrated forecaster false-alarm in 100% of simulated runs when the report was
  re-read as claims resolved (0% now). Do not "simplify" this back.
  A due-but-ungraded claim is **priced, not skipped and not fatal**: it multiplies
  in the smallest factor it could possibly have contributed. It used to halt the
  sequence, which was safe but useless — any prefix rule gives `(1−g)/g` usable
  claims, so a 35%-ungraded ledger got 23 of 309 graded calls into the test, and
  partitioning cannot fix that (K short sequences, K-fold mixture penalty).
  Pricing keeps all 236 and reports what the backlog costs. Validity is unchanged:
  the two possible factors average to exactly 1 under the null, so the min is ≤ 1
  and ≤ the true factor, making the wealth a non-negative supermartingale that
  Ville still bounds. Gaps can only *lower* the e-value, never invent an alarm.
- [src/hook.rs](src/hook.rs) — `ana hook <session-start|user-prompt|post-tool|stop>`.
  The Claude Code hooks, in the binary: one code path, no `jq`, and the wording
  comes from `report::verdict_from` so the hooks cannot disagree with the report. The
  post-tool hooks auto-resolve `kind:tests-pass` claims **from a plain test run's exit
  status**, recording `resolved_by: "auto"` — the part of a self-graded ledger that
  does not rest on the agent's word. Claude Code sends no status: success is
  `PostToolUse`, failure is `PostToolUseFailure` with the code inside `error`, so both
  events are registered, and `test_run` refuses anything a pipe, `||`, `;` or `&` could
  make lie. Tested against real captured payloads (`tests/fixtures/`), never against
  payloads this repo wrote for itself: the old hook read a field Claude Code never
  sent, and graded nothing for a release cycle. The user-prompt checkpoint is a
  **micro-randomized trial**: `checkpoint_drawn` hashes (session, prompt number) to a
  1-in-N draw and `checkpoints.jsonl` logs every draw (never the prompt), so
  `validation/effect_report.py` can test whether it changes anything (`docs/MEASUREMENT.md`,
  addendum 3). Its one confirmatory reading, 2026-12-06, found no effect (p = 0.62). Don't
  turn it back into a fixed period: that removes the only comparison. Every hook's first line names the engine that
  wrote it (`(ana X.Y.Z)`), and both launchers (`plugin/hooks/_run.sh`,
  `plugin/mcp-server.sh`) run the newest engine available rather than the first on
  `PATH` — an older `ana` earlier on `PATH` once made every hook on a machine run
  0.3.0 for a whole release cycle, silently. They never start one that lies inside the
  project, which a repository could have brought along. A session opens with at most
  `OPENING_MAX` bytes of the tool's own (`opening`): one `finding` about the record, what is due in
  the project, and the rule. That nothing was found is not said, because it is no news. The finding
  counts `who:claude` (CLI protocol) and `who:claude-code` (what Claude Code calls itself over MCP) as
  one agent; the ledger keeps the true client on every claim. The due claims take
  turns (`due_in_turn`): naming the oldest five every time hid the rest for good.
- [src/pin.rs](src/pin.rs) — `ana hook pre-tool`: refuses the first bare test run of a
  session once, and writes `protocol.jsonl`. What counts as a run is decided here
  (`test_run_in`, `ana_run_in`), deliberately wider than the grader's `hook::test_run`: a
  reminder can be generous, a grade cannot. `parts` cuts the command as a shell would and fills
  in the variables it sets itself. **Never widen the grader to match.** Every shape it
  recognises came from replaying real transcripts, and any new one must be replayed the same
  way, reading what is gained and what is lost, because a false `ana_run` flatters the
  compliance figure and a false refusal costs a turn. `origin_here` stamps claims with their
  session. `ana try` counts as `ana_run` in both logs, and its claim's id is read from its output
  (`tried`), since the command does not hold one. The line that a refusal says to type (`one_line`)
  has PROB in it and never a number: the number in an example is the one that everybody gives. See `docs/MEASUREMENT.md`, addenda 1 and 2.
- [src/named.rs](src/named.rs) — what failed in a run, by the names each runner gives, kept beside a
  FALSE grade (`Claim::failed_tests`), shown by `ana run`, `ana show` and `ana report` (`failed_most`).
  Labels for a reader: no grade rests on them, they never go into `outcomes.jsonl`, and the hook
  tells them to the person, not the model, which has just been given the output. The format of
  another runner goes in with a captured run and its names read by hand (`failed` in the fixture).
- [src/seen.rs](src/seen.rs) — how a run ended by the runner's own closing line. The outcome log
  takes it as it is (`seen`, `seen_by`): agents pipe or chain nearly every run, so the exit status
  a grade needs is hidden, and before this the log could say how none of 4,366 replayed runs had
  ended. The grader never takes it alone. `hook::judge` holds it against the exit status
  (`Reader::ended`), to tell a failed test from a runner that merely stopped, and a pass from a
  run of nothing. Only a line that closes a run counts: `FAILED x::y` has no counterpart when x
  passes, and a log that sees failures more easily than passes is biased. For the same reason one
  answer beside a second run whose end is hidden is `unknown`, a failure as much as a pass. A new
  format comes with a captured pass and a captured failure in
  `tests/fixtures/runner_output.json`, or for a runner nobody here can run, with the line quoted
  from its documentation. The same file says how `ana run` should grade each run (`graded`).
- [src/bet.rs](src/bet.rs) — the person's bets on the agent (`?70` typed as a whole prompt):
  blocked by the UserPromptSubmit hook so it never reaches the model, stored in `bets.json`
  (never the agent ledger, which the agent's tools read), graded by the first test run after
  an edit from the next turn on, and reported to the person only. Never put a bet where a
  model-facing line can list it.
- [src/trial.rs](src/trial.rs) — the weekly ON/OFF crossover (MEASUREMENT.md, addendum 4):
  `trial.json` written once by `ana trial start`, `arm_on` per UTC date, and `speaks`, the one
  gate every model-facing hook output and the MCP instructions consult. An unreadable file
  reads as no trial, so a fault can only leave the tool ON. Grading and the logs
  (`outcomes.jsonl`: one line per test run and per edit, `pin::log_outcome`/`log_edit`) run in
  both arms; never gate them, they are the measurement. The trial's outcome is a line's `graded`,
  else its `seen` (addendum 4, note of 2026-12-25). For seven weeks no line had one, and the
  report's self-test did not notice, because it read lines it had written itself:
  `the_trial_report_finds_its_outcome_in_the_lines_the_hooks_write` feeds it real ones.
- **Audit sampling** (`pin::audit_rate`, `ANAMNESIS_AUDIT_RATE`, opt-in): the hook draws a
  turn with chance π from a hash of session and prompt, so rewording cannot redraw it, and
  refuses that turn's bare after-edit test runs until they are pinned. **`ana where`** reads
  `counters/hook-<Event>.stat`: runs, last run, and bytes sent to the model, per event.
- [src/check.rs](src/check.rs) — `ana add --check` / `ana run`: a claim pinned to the
  command that settles it, graded from that process's own exit status (`hook::judge_run`
  shares the hook's runner rules). The hook leaves a pinned claim to `ana run`. `ana try` has
  the words of its command and not the line: `pin_words` stores them so that a shell makes the same
  words of them again. `effective` is
  what a command comes down to, past `nice`, `env A=1` and `sh -c "one command"`: both the
  refusal of a check that cannot fail and the grade go by it, since agents wrap most runs.
  `hidden_by` finds a script whose last command says nothing of a test run before it (`cargo test |
  tail -3`, `cargo test; npm test`). What npm, make or a loop lets off shows only in the output, so
  `hook::lets_off` leaves those open at grading. The rules for a known test run (nothing tested,
  stopped, a failure let off) do not reach a program that is not one: its status is its author's.
  With `--fails` the claim is that the command fails. `hook::answer` settles it, and TRUE takes a
  test that was seen to fail (`seen::Ended`), since code that does not build tests nothing. It is
  stored as `check_fails`, so that an older engine refuses the claim instead of grading it
  backwards. Read a pin through `Claim::pinned`.
- [src/demo.rs](src/demo.rs) — the fictional demo ledger, shared by `ana demo` and
  `examples/seed.rs` so they cannot drift.
- [src/model.rs](src/model.rs) — domain types + serde. `Claim` is a palimpsest
  (forecasts appended, never overwritten). `ClaimKind::{Binary,Numeric}`. `Forecast`
  holds `Option<prob>` xor `Option<interval>`; `Resolution` holds `Option<outcome>`
  xor `Option<value>`. A `stake` field (serde-default 1.0, not serialised when
  default → old ledgers stay byte-identical) weights consequential calls;
  `compose_reasoning` weaves the outside-view reference class + dialectical
  estimates into the stored `because`. `Ledger::index_of` resolves id prefixes.
- [src/store.rs](src/store.rs) — one JSON file, atomic write (temp + rename, at the file a link
  leads to, not over the link),
  missing file = empty ledger.
- **Grouping** (in `src/report.rs`) — `pick_grouping` materialises each candidate
  tag namespace once, collapses candidates that induce the same partition of the
  record, then applies the documented rule. One selector result feeds the
  breakdown table, `K`, the alarm threshold and the hook; `by_tag` is emptied when
  it would repeat the chosen partition. Duplication is a property of the partition,
  never of the namespace's name.
- [src/report.rs](src/report.rs) — **compute once into `ReportData`, render five ways**
  (`render` = rich text, `render_json` = JSON, `render_plain` = plain-English bridge
  with a four-mood **calibration cat** `mood`, `render_html` = self-contained offline
  card, `render_badge_svg` = embeddable README badge). The HTML/SVG are pixel-faithful
  to a Claude Design handoff (`CARD_CSS` is verbatim; gauge `pos = 50 + gap·100`).
  Never compute metrics in a renderer; `plain_summary` builds the plain prose once so
  the text, HTML, and badge views can't drift. Also
  home of `earned_recalibration` (the shared evidence gate: fitted map + whether the
  e-process has earned it, next to the `RECAL_*` constants) reused by the CLI and the
  MCP `recalibrate`/`decide` tools so the gate is defined exactly once. `compute`
  takes `today: NaiveDate` (threaded through `render`/`render_json`; real clock in
  the CLI/MCP, a fixed date in tests) for the **`ResolutionDiscipline`** selection-bias
  check — resolution rate, overdue count, and the boldness `asmd` of graded vs
  ungraded calls — rendered up top as the honesty caveat on every number below.
  `worst_group` is the one search for a group proven off (`EVIDENCE_ALARM × K`), and
  `ranges_proven_off` says it of the number ranges, of which the verdict does not speak;
  every view and the hook ask both before they say that nothing is off.
- [src/main.rs](src/main.rs) — clap CLI: `add/try/run/update/resolve/void/amend/list/show/report/decide/demo/import/where/hook/mcp`,
  global `--data` and `--json`. `ana try` is `add --check` and `run` in one line and shares
  `settle` with `run`. An id that the default ledger does not have is looked for in the agent's
  (`path_of`), since the hooks and MCP name claims of that one. `decide --prob --stake` is the decision gate (below);
  `report --plain` (plain-English + cat), `--html` (offline card), `--badge` (README
  SVG) pick the renderer; `list --tag` filters by tag; the agent ledger is `~/.anamnesis/agent.json`
  (`ANAMNESIS_AGENT_DATA`).
- [src/mcp.rs](src/mcp.rs) — `ana mcp`: a hand-rolled Model Context Protocol
  server over newline-delimited JSON-RPC stdio (no new deps), exposing
  predict/**update**/resolve/calibration/**recalibrate**/**decide**/list as tools for any MCP
  agent. `recalibrate` returns a stated probability unchanged until the e-process
  finds real evidence; `decide` corrects it through that map then applies a
  stake-aware threshold (proceed/verify/abstain) — the operational end of
  calibration, the documented fix for "agents verbalize uncertainty but act anyway".
  Both share `report::earned_recalibration` via the thin `fit_and_gate` helper. The
  cross-agent reach surface; reuses scoring/report as the single source of truth.
- [bindings/python/](bindings/python/) — **PyO3 + maturin** binding exposing the
  pure `scoring` core to Python as an `abi3` wheel (`import anamnesis`). It is a
  *standalone* crate (its own empty `[workspace]`) depending on the core lib by
  path, so a bare `cargo build`/`clippy`/`test` of the core never touches pyo3.
  Thin delegates only — **one implementation, two languages, zero drift**. Build:
  `cd bindings/python && maturin develop && pytest`. Don't reimplement metrics
  here; wrap `anamnesis::scoring`.
- [examples/seed.rs](examples/seed.rs) — backdated demo ledger generator.
- [tests/cli.rs](tests/cli.rs) — drives the compiled binary end-to-end.

## Invariants you must not break

1. **`scoring` stays pure** — no I/O, no serde-only logic, no clap. It is the part
   that must be trustworthy and is the easiest to unit-test. Keep it that way.
2. **No NaN in serialized output.** serde_json silently turns `NaN`/`Inf` into
   `null` and cannot read it back. Model any undefinable metric as `Option<f64>`
   (→ `null`). `report::finite()` enforces this for floats that might be NaN.
3. **Both decompositions are exact identities; don't range-bin either.** The
   headline is CORP (`scoring::corp_brier`: `MCB − DSC + UNC == Brier`). The older
   exact-value grouping (`f64::to_bits`) survives only as a deprecated alias, and
   `decomposition_identity_holds_exactly` still asserts `REL−RES+UNC == Brier`.
4. **A ledger with unscorable numbers or unsafe ids is refused at load, and never written**
   (`store::validate`, asked by `load` and by `save`): a probability outside 0..1, an interval
   that `NumericForecast::check` refuses, a value or stake that is no finite number, or an id
   that is not letters, digits, `.`, `_` and `-` (at most 64). MCP `update` once wrote a level
   of 0, and nothing could open that ledger again. What may be typed is one rule for the command
   line and the MCP server: `NumericForecast::parse`, `Outcome::from_word`,
   `evidence::check_deadline`.
   Scoring bad numbers does not fail — it silently produced a confident verdict from a
   probability of 1.7 — and every message names a claim by its id, so a hostile id would
   reach an agent through every one of them.
5. **Backward compatibility**: old ledgers have no `kind`, bare `prob` numbers, and
   string `outcome`s. The serde `default` + `Option` fields keep them loading. The
   `legacy_binary_json_still_loads` test guards this. Don't make those fields
   required.
6. **The integration test depends on exact output substrings**: `added [id]`,
   `30% → 60%`, `resolved TRUE`, `already resolved`, `between 0 and 1`,
   `no claim matches`. If you change these strings, update [tests/cli.rs](tests/cli.rs).
7. **The headline score grades the FIRST forecast** (`Claim::sample`), never the
   last. `sample_final` exists for display only. Scoring the final forecast let a
   claim logged at 0.5, updated to 0.99 and resolved YES score 0.000 and be
   congratulated for it.
8. **Never the words "well calibrated"** — `scripts/check-banned-phrases.sh`
   fails CI if they become reachable, in `src/` or in anything shipped under
   `plugin/` (the 0.3.0 hook scripts are where the phrase actually reached users). A quiet e-process is absence of evidence.
   The two instruments have opposite blind spots: the e-process is strong on sharp
   patterns and weak on gentle shrinkage toward 0.5; MCB against its floor measures
   the size of an error but cannot establish it is real, and since that floor is a
   95th percentile, crossing it is what a calibrated forecaster does one look in
   twenty. So the report prints the **ratio**, not a crossing, and reserves prose
   for `MCB_RATIO_NOTABLE`. This defect has arrived three times by three routes.
9. **One verdict** (`report::verdict_from`). The plain report, the cat, the badge, the
   card, `--json`, the MCP `calibration` tool and the hooks all read it. They used
   to each key off the confidence gap, in which over- and under-confidence cancel:
   a ledger with a −0.520 Brier skill had a gap of −1e-15 and was announced as
   `[DIALED IN] · well calibrated`. Never derive a pass/fail from the gap. What the
   evidence test calls real (e ≥ 20) is the verdict, however small the error is. Between "nothing
   found" and "found" there is one test too, `signs_short_of_proof`: over such a record no
   surface may say that nothing is off or that nothing needs correcting. The
   verdict is also **withheld** (`Verdict::Withheld`) when more than one in ten of the
   settled claims were voided or reworded (`ana amend --statement`), at whatever time,
   with at least three of them
   (`evidence::VoidAccount`): every score drops voided claims, so past that line they
   describe a tidied record. **Count every void, not only late ones**: a due date is
   the latest an answer can arrive, not when it does, and voiding the visible misses
   early read Brier 0.010 with no warning until 0.5.0. Withheld outranks "not enough
   data". Every surface reads that too, and none may print a reading under it.
10. **Every mutating command holds the lock** across load and save
   (`Cmd::mutates()`, `store::lock`). Without it, 40 parallel `ana add` calls left
   7–19 claims of 40, almost silently. The exceptions are `ana run` and `ana try`: a
   test run can take minutes, so neither holds the lock while the command runs. `ana try` takes
   it to log the prediction, and both take it to write the answer (re-checking the claim first). **Never execute `Claim::check`**:
   it is stored text, compared against the command the caller typed and nothing more.
11. **Tests as oracles**: the fast `auc` is validated against a self-evidently
   correct `O(n²)` `auc_pairwise` in tests. When optimising a metric, keep the slow
   version as a test oracle rather than deleting it.
12. **Ledger text reaches a model only through `untrusted::line`.** A statement, tag
   or id is whatever its author wrote, and the hooks and the MCP server hand it to
   an agent. It goes out as one bounded line, with markup and the `⟢` header mark
   neutralised, labelled as stored data (`untrusted::FRAME`, or its last words on the hooks'
   one line of due claims). Do not interpolate `c.statement` or `c.tags` into hook or MCP
   output directly.
13. **A Stop hook never returns context.** Claude Code reads `additionalContext` from a Stop
   hook as "the conversation continues so Claude can act on it", so returning it while
   anything is overdue forced a new model turn after every turn: live, one overdue claim
   made a one-word prompt run 13 assistant messages and hit the turn cap, and it shipped in
   the plugin for two releases. The Stop hook speaks to the person (`systemMessage`): once per
   session of what is overdue, once a day of a check that has never failed
   (`check::never_failed`). It says nothing when `stop_hook_active` is true.

## Build / test / lint

```bash
cargo build --release            # binary: target/release/ana
cargo test                       # unit + integration
cargo clippy --all-targets -- -D warnings
cargo run --example seed -- seed.json && ./target/release/ana --data seed.json report
./scripts/check-versions.sh      # Cargo.toml == plugin.json == marketplace.json
./validation/repro.sh            # the measured defects, against the built binary
cd bindings/python && maturin develop --release && pytest -q
cargo package --list             # what a publish ships: the `include` allowlist in Cargo.toml
```

On crates.io the package is **`anamnesis-diary`** (`anamnesis` there is an unrelated crate);
the library is still `anamnesis` (`[lib] name`) and the binary `ana`, so code and docs say
`anamnesis::`. A publish is permanent. A file a unit test reads at compile time
(`include_str!`) must be in `include`, or `cargo test` on the published crate cannot build.

No dependency may be added without a real reason; current deps are clap, serde,
serde_json, chrono only, and `scoring` touches none of them.

## How to extend (recipes)

- **A new metric**: add a pure fn to `scoring.rs` with a unit test (ideally against
  a hand-computed value or a slow oracle). Surface it as a field on
  `report::ReportData`, then render it in both `render` and (free) JSON.
- **A new command**: add a `Cmd` variant in `main.rs`, handle `cli.json`, keep
  error messages friendly (they go to stderr, exit code 1).

## For Claude: use this tool ON YOURSELF

Anamnesis is built for a mind that forgets — which is exactly what you are. Use it
to calibrate your own engineering judgement across sessions. This is not a gimmick;
it is the point.

- Your self-ledger (the agent ledger) is the canonical `~/.anamnesis/agent.json`;
  bare `ana` already defaults there via the `ANAMNESIS_DATA` env, so a stray
  `ana add` lands in the right place. (A legacy copy at
  `~/.claude/projects/.../memory/anamnesis_self_ledger.json` is a claim or two
  behind — prefer the agent ledger.) The SessionStart hook reads it to greet every
  session with your standing over/under-confidence; a `UserPromptSubmit` hook
  (`plugin/hooks/user-prompt.sh`, mirrored live at `~/.anamnesis/hooks/user-prompt.sh`)
  then re-injects it as a **self-introspection checkpoint on about one prompt in 7**, drawn at random and logged
  (`ANAMNESIS_INTROSPECT_EVERY`; `checkpoints.jsonl`, so `validation/effect_report.py` can
  measure whether it helps) — mechanical, because you will not
  remember to self-audit on your own. When that checkpoint fires, actually run
  `ana report --tag who:claude` and adjust; don't just acknowledge it.
- **Protocol**: at the start of a non-trivial task, log honest predictions *before*
  acting — "tests pass first try", "this needs N tool-calls" (`--interval`), "the
  migration is backward compatible". Tag them `who:claude,session:<date>`. Resolve
  each the moment reality answers, *before* you rationalise. Then
  `ana --data <self> report --tag who:claude` to see your standing miscalibration.
- The lesson compounds: if your `personal`/self predictions are overconfident (they
  were, in the demo seed), plan with more slack next time.

### Research the risky points before you build on them

A point is risky when a mistake would not show in `cargo test` or `validation/repro.sh`, and
you hold it below 80% (96% before a release, a ledger-format change, or a claim in docs).
In this repo the risky points are:
- **What a runner's exit status means** (`hook.rs` judging, `check.rs`, `pin.rs`). pytest
  exits 5 when it collected nothing; cargo exits 101 for a missing manifest too. A new runner
  rule cites that runner's exit-code page and is replayed on captured output.
- **What Claude Code sends and runs** (payloads, events, matchers, shells). The hooks page is
  the primary source, and a captured payload in `tests/fixtures/` outranks it. Hooks run in
  Git Bash on Windows, or in PowerShell when Git Bash is missing, so every `.sh` launcher is a
  platform claim.
- **A statistical guarantee** (`scoring.rs`, `evidence.rs`, METHODS.md, MEASUREMENT.md). Read
  the theorem's assumptions on the paper's own page, then keep a simulation in `validation/`.
- **A claim about another project, paper or number.** Give the URL, keep what a README claims
  apart from what the code does, and mark anything unverified.

Local first: the code index, `--help`, the real binary with `ANAMNESIS_DATA` on a temp file.
Then up to 3 searches in one message and 1-3 primary pages, asking for the exact line. Log the
belief first as `kind:external-fact` and resolve it from the page; `ana decide --tag
kind:external-fact` then moves the bar with the record. These claims enter addendum 3's
primary outcome (MEASUREMENT.md, dated note). The beliefs research overturned are its yield,
not proof that research improves the work: the agent picks what to research, so nothing is
compared.

## Design rationale & decisions (folded from the agent's working memory)

*Distilled from the session memory that lived only on one machine
(`~/.claude/.../memory/`) so the **why** survives in the repo — across accounts,
devices, and re-clones — not just the **what**. Captured 2026-06-09.*

### The corrected thesis: mechanical, not motivational

The calibration win is **mechanical, not motivational**. Lean on the recorded track
record + a deterministically-applied recalibration map ("I feel 60% → log 80%"), not
on nudging a model to "introspect harder" — introspection is unreliable. **Inputs
dominate downstream math:** elicitation quality and logging compliance matter more
than any new metric — which is why the scoring core is deliberately small and now
*saturated*. Everything in `scoring.rs` stays pure `std` (no deps, no LLM, no
network); elicitation lives in the workflow/`predict` layer.

### Why each pillar exists (the external evidence, not recalled intuition)

A 2023–2026 literature review drives the design:
- **Models have little self-knowledge** (Generalized Correctness Models, arXiv
  2509.24988): in that paper's setting (static QA and SQL tasks, a trained predictor of
  correctness) a model predicting its own correctness does no better than an unrelated
  one, while a predictor trained on correctness *history* from many models does better.
  That is evidence introspection is weak, not a measurement of coding agents, and the
  "history" there is training data, not a track-record summary like ours.
- **Verbal feedback can improve an agent without weight updates** (Reflexion, arXiv
  2303.11366): an agent that reflects on a failure and keeps the reflection does better
  on its next attempt at the same task. It is not a calibration result, and the paper
  itself discusses false-positive self-tests as a failure mode, which is why exit-status
  grading matters. The checkpoint on one prompt in 7 is inspired by this; the one reading
  of it found no effect.
- **Training rewards confident guessing** (OpenAI 2025): models are pushed toward
  overconfidence, so an external instrument is the counter-pressure. Whether
  token-probability or *verbalized* confidence calibrates better is not settled: the
  ranking changes with the evaluation protocol (arXiv 2605.27752, small models, QA).
  What we log is verbalized, which is a reason for a mechanical recalibration layer, not
  a result.
- **Anytime-valid e-processes** (Arnold–Henzi–Ziegel, *Sequentially valid tests for
  forecast calibration*, arXiv 2109.11761, for calibration; Henzi–Ziegel arXiv
  2103.08402 is the companion for comparing two forecasts; Ramdas): a fixed-n test is
  **invalid when it is read after every outcome**, and the e-process (a running
  product, valid under optional stopping) is why "Is it real?" stays honest when you
  check it every session. It replaces a fixed-n Spiegelhalter-style test as the gate.
  The false-alarm rates under peeking are this repo's own measurements
  (`docs/METHODS.md`, `validation/peeking.py`), not figures from those papers.
- **Crowd-within** (Herzog–Hertwig 2009): one deliberate "consider the opposite"
  estimate recovers ~half the gain of a second person (consider **2** counter-reasons,
  not 10) → `dialectical_mean` + the `predict` protocol.
- **Multicalibration** (Hébert-Johnson 2018): per-`kind:` calibration, made peek-proof
  by running the e-process *within* each subgroup so a tiny fluky group can't false-alarm.

### The 2026 frontier — why the decision gate is the centerpiece

The literature has moved from *measuring* confidence toward *acting on it*. One strand
finds that stated confidence and decisions come apart: RiskEval (arXiv 2601.07767,
question answering, not agents) reports models that are not cost-aware in their
abstention. Another defers by uncertainty: ReDAct (arXiv 2604.07036) lets a small cheap
model act by default and hands a step to a larger one when the small model's
token-level uncertainty is high. That is a different mechanism from ours (token
uncertainty, between two models, no Chow rule); it shows gating on uncertainty is a
live idea, not that this tool's version works. `scoring::decide` is our version:
recalibrate the stated `p` (evidence-gated), then apply Chow's reject threshold
`τ = 1 − verify_cost/stake` → **Proceed / Verify / Abstain**, the bar climbing with the
stakes. Ferrer & Ramos (arXiv 2408.02841) argue for judging probabilities by proper
scoring rules and decision-theoretic metrics rather than ECE, in general, and say
nothing about LLMs. A Monte-Carlo study
(`bindings/python/validation/validate_guarantees.py`) finds the gate lowers expected
decision cost in simulation (100% win-rate, ~8% cheaper) **under its own assumed
distributions**. It is not a measurement on real agents; that effect is unmeasured.

### Deliberately NOT built (don't re-litigate)

- **CRPS** — for the interval format we log, the Winkler score already *is* its
  specialization (WIS → CRPS as #intervals → ∞); CRPS needs a distribution shape we
  never recorded = more math, no new truth.
- **CUSUM / control-chart alarms & Adaptive Conformal Inference** — they false-alarm at
  an agent's small n; the EWMA "lately" line is descriptive only, and the static pooled
  `conformal_width_factor` is more stable than ACI's learning-rate knob.
- **A bespoke LangChain binding** — `ana mcp` is already consumed by LangChain/LangGraph
  via `langchain-mcp-adapters` with zero custom code. The real gap was the *scoring core
  as a numpy-friendly Python lib* (the PyO3 binding). Extend it by wrapping
  `anamnesis::scoring`, **never** by reimplementing math in Python.
- **An incomplete-beta exact coverage interval** — Wilson ≈ Jeffreys at small n, and the
  e-process is the better peek-proof gate.

### Status, surfaces & the working agreement

- **Not at saturation, and the 0.3.0 note claiming otherwise was wrong.** A
  pre-launch audit driving the real binary found five defects that the test suite
  did not: hindsight-exploitable scoring, an inflated calibration term, an evidence
  test blind to symmetric overconfidence, an outcome-dependent evidence order, and
  silent data loss on concurrent writes. All are fixed in 0.4.0 and pinned by
  `tests/hn_scenarios.rs`. The lesson generalises: **the defects were in what the
  numbers MEANT, not in the arithmetic**, and only appeared when the tool was
  driven as a user drives it. Before believing this file, run
  `./validation/repro.sh`.
- **Five renderers, one computation:** `report` (rich) · `--plain` (plain English + the
  calibration cat) · `--html` (offline card) · `--badge` (README SVG) · `--json`. The
  HTML/SVG are pixel-faithful to a Claude Design handoff; `plain_summary` builds the
  prose once so the views can't drift.
- **Python:** one PyO3/maturin `abi3` wheel wrapping the pure core — one implementation,
  two languages, zero drift.
- **Working agreement:** the **user handles ALL git** (commit, branch, push) — never
  commit or push; stage at most, and only when asked. Never commit secrets/`.env`, the
  local `.claude/` config, or large models/datasets. The tool is built first for the
  agent itself: log predictions *before* acting, resolve *before* rationalising.
