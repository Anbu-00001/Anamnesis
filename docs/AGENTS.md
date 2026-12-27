# For agents

## For agents: calibration that follows you everywhere

Most agent-memory tools record what happened. This one keeps score: whether the
agent's stated confidence matched what actually followed. Two ways to connect
an agent ship in this repo:

- **`ana mcp`** — a [Model Context Protocol](https://modelcontextprotocol.io)
  server over stdio exposing `predict` / `update` / `resolve` / `calibration` /
  `recalibrate` / `decide` / `void` / `amend` / `list` as tools, so any MCP host (Claude, Cursor,
  Cline, …) can keep
  a calibration ledger *and act on it*:
  ```jsonc
  { "mcpServers": { "anamnesis": { "command": "ana", "args": ["mcp"] } } }
  ```
  The `decide` tool is the operational payoff: the calibration literature's sharpest
  finding about agents is that they *state* uncertainty yet take the irreversible
  action anyway. `decide` closes that loop — it discounts your stated confidence by
  your own track record, then returns **proceed / verify / abstain** against a
  stake-aware threshold, so high-stakes calls demand near-certainty before you commit.
- **A Claude Code plugin** ([plugin/](../plugin/)) whose `SessionStart` hook says in
  *every* project, before you plan, the one thing that is most off in your record, if anything is,
  such as *"On kind:bug-hypothesis you are OVERCONFIDENT (40 graded). Add slack there."* It
  names what is due in the project too, all in at most 500 bytes. A companion
  `UserPromptSubmit` hook then repeats that as a **self-introspection
  checkpoint on about one prompt in 7**, with the rule to log before acting, because
  the session-start banner is easy to forget twenty edits in.
  Which prompts get it is drawn at random (a hash of the session and the prompt
  number, so it is reproducible), and every draw is logged to `checkpoints.jsonl`
  beside the ledger. That makes it an experiment: prompts with and without the
  checkpoint differ only by chance, so `validation/effect_report.py` can ask whether
  it changes anything. The rules are fixed in
  [MEASUREMENT.md](MEASUREMENT.md), addendum 3, and the one reading they allow found no
  effect. The post-tool hooks also append one
  line per test run to `outcomes.jsonl` (runner, exit status, how it was graded, and in
  one word how the runner said it ended; never the command or its output), and one per
  file edit (no file name or content): the outcome the weekly trial of the whole tool
  reads (addendum 4). `ana trial start` enrols
  that trial; in its OFF weeks the hooks say nothing to the model. A person can bet on
  their agent by typing `?70` as a whole prompt: the model never sees it, and it is graded
  by the next test run after an edit (`bets.json`). `ana where` shows whether each hook
  has run and how much of it reached the model.

  > **Tuning the cadence —** the checkpoint interval is controlled by the
  > `ANAMNESIS_INTROSPECT_EVERY` environment variable (**default `7`**, a chance of
  > 1 in 7 per prompt; `1` means every prompt, which ends the experiment). Raise it
  > (e.g. `15`) for fewer interruptions on long sessions, or lower it (e.g. `3`) to
  > be reminded more often. Set it in your `~/.claude/settings.json` `env` block, or
  > export it in your shell:
  >
  > ```bash
  > export ANAMNESIS_INTROSPECT_EVERY=10   # a checkpoint on about one prompt in 10
  > ```

  Design notes: [docs/agent-plugin-design.md](agent-plugin-design.md).

Hooks, MCP tools and the command line all reach the same binary. Hooks fire on the session
lifecycle, MCP tools are called deliberately by the agent, and all of them read and write one
local JSON file; the current verdict is fed back into the session context so the next
estimate is made in the light of the record so far. Nothing leaves the machine.

```mermaid
flowchart LR
    accTitle: How Anamnesis attaches to a Claude Code session
    accDescr: Four lifecycle hooks and nine MCP tools all invoke the same ana binary. It reads and writes one local JSON ledger and returns the current calibration verdict into the session context. No network is involved.

    subgraph S["Claude Code session"]
        H1["SessionStart hook<br/>says what is most off in the record,<br/>and what is due here"]
        H2["UserPromptSubmit hook<br/>re-injects on ~1 prompt in 7, at random"]
        T["MCP tools<br/>predict · update · resolve<br/>decide · recalibrate · calibration<br/>void · amend · list"]
        H3["PostToolUse and PostToolUseFailure hooks on Bash<br/>auto-resolve tests-pass claims<br/>from the exit status of a plain test run"]
        H4["Stop hook<br/>tells you once per session how many are overdue,<br/>and of a check that has never failed"]
    end
    H1 --> ANA["ana"]
    H2 --> ANA
    T --> ANA
    H3 --> ANA
    H4 --> ANA
    ANA --> L[("~/.anamnesis/agent.json<br/>one JSON file · local · no network")]
    L --> ANA
    ANA --> V["verdict written back<br/>into the session context"]
    V --> S
```

Hooks are implemented in `src/hook.rs` (`ana hook <event>`), the tool surface in
`src/mcp.rs` (`ana mcp`). Both read the verdict from `report::verdict_from`, so a hook
cannot disagree with the report.

The `decide` gate is where a number becomes an action: your stated probability,
corrected by your own track record, then thresholded by what is at stake. The
mechanism, including what happens when the correction collapses, is in
[docs/METHODS.md](METHODS.md#5-the-decision-gate).

The bar **climbs with the stakes**: an ordinary call needs ≥ 80% to proceed; an irreversible one (`--stake 5`) needs ~96% — below that, the gate says `VERIFY` instead of letting you act on a hunch, and below even odds `ABSTAIN`.

Both surfaces drive a global agent ledger at `~/.anamnesis/agent.json`
(`ANAMNESIS_AGENT_DATA`). From a shell, `ana show`, `ana resolve` and the others that take an id find
its claims too, and `ana try` in a shell of Claude Code writes there; `--data` and `ANAMNESIS_DATA`
name another one. Predictions carry a `kind:` tag so you learn *which type*
of call you misjudge — estimates, bug hypotheses, "tests pass first try".

---

## `resolve_by` is not optional in practice

The sequential evidence test orders claims by a date that is fixed before the
outcome is known. A claim with no `resolve_by` is due 1 to 7 days after it was logged,
by its `kind:`, which works — but a real deadline is better, because it is the date you actually
expect to know, and it keeps a long-horizon prediction from sitting at the front
of the queue blocking everything behind it.

## Auto-resolution: the part that rests least on your word

When a plain test command settles an open `kind:tests-pass` claim for the current
project and the same session, the hooks grade it **from the command's exit status**, recording
`resolved_by: "auto"` and the command that produced it. A claim logged inside Claude Code carries its session (`origin.session`) and is
graded only by a run in that session; one without a session is graded only by a run
within 12 hours of being logged. Until 0.5.0 any run in a folder of the same name graded
every open claim tagged with it, from any session or checkout.

Claude Code does not send an exit status. It sends a command that exited 0 as
`PostToolUse`, and one that exited non-zero as `PostToolUseFailure`, with the code only
inside the text of `error`. The plugin registers both, and reads the event the call
arrived as. (The hook once read a field called `tool_result_exit_code`, which Claude
Code never sends: in 689 real claims it graded none. It is tested now against payloads
captured from a real session, in `tests/fixtures/`.)

What is graded, and what is deliberately not:

- **Plain test runs only:** `cargo test`, `pytest`, `npm test`, `go test` and their
  kin, optionally after a `cd DIR &&` (a plain path word) and with a few harmless
  environment prefixes (`RUST_BACKTRACE`, `CI`, `NO_COLOR` and the like). Builds and
  lints are not tests, `--no-run`, `--collect-only`, `--setup-plan` and `go test -list`
  are not runs, and nextest is not recognised yet.
- **Nothing that can change the shell's status or what runs.** A pipe, `||`, `;`, a
  background `&`, a subshell, a negation, a comment (`cd #x && cargo test` never runs
  cargo) and any quoting are refused, because Claude Code reports those as successes
  whatever the test did, and a quoted flag reaches the runner unquoted. A command that
  Claude Code left running in the background has not finished and is not graded, whether it
  was sent there or was moved when it outlasted its time limit. An environment variable
  that is not on the short list (`PYTEST_ADDOPTS=--co`, `GOFLAGS=-run=…`) can turn a runner
  into a no-op, so it is refused too. When a test command is seen and refused, the hook
  says it could not grade it and that resolving it is then on your word. The cost is that
  a command with a quoted argument, `pytest -k "not slow"`, is not graded by the hook;
  `ana run`, below, takes quotes.
- **This project's tests only.** `cd ../other && cargo test`, `cargo test --manifest-path
  ../other/Cargo.toml` and `pytest /tmp/try/test_x.py` settle nothing here.
- **A failure needs evidence of a failed suite**, not just a failure code. A bad status with a
  closing line that counts a failed test (`1 failed`, `FAILED (failures=1)`, `# fail 2`) is
  enough. Without one, cargo needs exit 101 and output that says the code did not compile (it
  exits 101 for a missing manifest too), and every other runner exit 1, its own words for a
  failure (`--- FAIL`, `FAIL src/a.test.js`) and none of the words for something that is missing
  (`command not found`, `No module named`, `no test specified`). A run that something outside
  ended, by Ctrl-C, a time limit or for want of memory, has failed no test by that, and neither
  has one that was asked for a test or given an argument that does not exist.
- **A pass needs a test to have visibly passed.** For cargo, a `test result: ok. N
  passed` with N above 0, summed across every test binary, and for the others their own
  words. A filter that matches nothing, a suite with every test skipped (but for go's, see below),
  or output hidden by `> log` is not graded.

What it cannot do. The exit status says the command passed, not that the claim was
about the right command: an agent that logs "the tests pass" and then runs one narrow
test can settle it with that. Nor does every runner say when it tested nothing: go prints
`ok` for a package whose tests were all skipped. Treat `resolved_by: "auto"` as "a test
command exited the way it says", not as proof of the whole claim.

### Predict and run in one line

The hook grades whichever plain test run happens to settle a claim, and the agent
chooses that run. Log a "the tests pass" call and then run one narrow test, and the
claim is settled by it. Pinning closes that, in one line:

```bash
ana try 0.8 "the suite passes" -- cargo test
```

The number is the chance that your sentence comes true. The prediction is in the ledger before the
command starts, pinned to the words behind the `--`. The command then runs as it would have by
itself and prints what it prints. Its exit status grades the claim, and is `ana`'s own exit status
too. The claim is due today and gets its tags by itself:
`project:<the repository's folder>`, for a test run `kind:tests-pass`, and in a shell of Claude Code
`who:claude` and `session:<date>`; `--tags` adds more. The post-tool hooks add `model:`, which the
command cannot know, from Claude Code's own transcript. If your sentence says that the run fails, put
`--fails` before the `--`: the claim is then TRUE where the command failed. A sentence that says the
opposite, such as "the new test fails" before a test run without `--fails`, is refused before anything
is logged or run, and so is a command that settles nothing.

A run that gives no answer, because no test ran or a signal ended it, leaves the claim open, and the
same line typed again on the same day asks the same question again; another probability is kept as a
revision. A program that cannot be started leaves no claim. As behind `env` or `timeout`, the exit
status is then 127 or 126, and where a signal ended the command 128 and its number. If `ana` itself is
killed with the run, the same line is a new claim: run or void the old one.

`ana try` runs whatever stands behind its `--`. A permission rule for `ana try *` therefore allows
every command, and none of the plugin's commands asks for one.

### In two steps

To predict now and run later:

```bash
ana add "the suite passes" --prob 0.8 --by "$(date +%F)" --tags who:claude,kind:tests-pass --check "cargo test"
ana run <id> -- cargo test
```

`ana add` takes the tags as you write them, and adds none.
`--check` fixes the command *before the outcome is known*. `ana run` runs the command
it is given (no shell), passes its output through, and takes the status from that
process, so there is no hook payload to misread and nothing to swallow it. It refuses
any command that is not the pinned one, without running it; `ana resolve` and the MCP
`resolve` refuse a pinned claim too, so there is no way round; and the hooks leave a
pinned claim alone. The command's own exit code is `ana`'s, so `ana run <id> --
cargo test` can stand in for `cargo test`. Over MCP, `predict` takes the same `check`.
The pinned line is split into words as a shell would (quotes work, nothing is expanded) and
compared word for word, so `--check 'pytest -k "not slow"'` is settled by
`ana run <id> -- pytest -k "not slow"`. What only a shell understands is refused as a check,
because it could never be settled: write `CI=1 npm test` as `env CI=1 npm test`, `a && b` as
`bash -c 'a && b'`, and `$HOME` or `~` as the folder it stands for, and put a pipe or a
redirection behind `ana run`. A runner is judged by the rules above, also behind `nice`,
`env A=1`, `timeout 600` or `sh -c "one command"`, but it needs no words for a pass: this status
is its own. Where npm, make or a loop in a script ends with 0 over a test that failed, the claim
stays open. A script that hides how its tests ended is refused as a check.
`sh -c "cargo test | tail -3"` exits as `tail` does, and could only ever say TRUE, and
`sh -c "cargo test; npm test"` says nothing of the first run. Let the script join two runs with
`&&`. One that ends in a program of your own, as `cargo test || ./check.py` does, is graded by
that program.

Where the run should fail, because a new test has to catch the bug you just put back, add
`--fails`. The claim then comes TRUE only if a test is seen to fail. A file that does not build or
load tests nothing, so it leaves the claim open. That is read from the words of the runners named
below, of node and Python (`SyntaxError: `, `ImportError: `) and of a compiler (`sums.c:3:37: error: `,
`error TS2304: `). A command that runs no tests, or a script with words of its own, is taken at its
exit status. The command is stored as `check_fails`: a version before
0.7.0 finds no check there and refuses, where it would have graded the claim backwards. If your
sentence says the opposite of the test run it is pinned to, `ana add` tells you so.

A failed run leaves the names of what failed with the claim: the first three, and how many more
there were. `ana run` prints them above its last line, so they are still there after `| tail -3`, and
`ana show` gives them again. `ana report` lists a name that three or more runs of one project failed
by, of those that were to pass, since one chore that is forgotten every time is another lesson than
a dozen mistakes.
They are read from what cargo, pytest, unittest, go, node, vitest, jest, mocha, dart, flutter,
gradle and ctest print, and for a check of your own from lines like `FAIL the login page`. A grade
from the hook keeps them too, and tells them to you. They are in the ledger and nowhere else;
`ana export --anonymize` leaves them out.

The pinned text is only compared, never executed: a ledger holds words anyone can have
written, and a command read from one would be remote code execution by import. A
command ended by a signal, or one that cannot start, is not graded. The ledger is not
locked while the command runs, because a test run can take minutes.

What it does not do: it cannot make an agent pin a command, or run it. An unrun check
is an ungraded claim, priced into the evidence test and counted as a backlog like any
other. And the pinned command is still whatever the claim-maker chose: `--check true` is
refused, but a suite too narrow to fail still passes.

"Why would I trust a self-graded ledger?" is the first fair objection to this whole
idea. This is the part of the answer that is a number: the report shows what
fraction of your resolutions were graded by a machine rather than by you.

## Making sure there is something to grade: the pin-first reminder

The grader only has something to grade if a pinned prediction was logged *before* the tests ran,
and a standing instruction in a global file is followed by some models and ignored by others (one
Opus run followed it exactly; two Sonnet runs ignored it). A reminder that arrives after the run is
too late: a prediction written after the outcome is not a prediction. So there is an opt-in
`PreToolUse` hook, `ana hook pre-tool` (`plugin/hooks/pre-tool.sh`), switched on by
`ANAMNESIS_PIN_NUDGE=1`:

- the **first bare test run of a session is refused once**, before it runs, with the line to type
  instead: `ana try PROB "<what you expect>" -- ` and the command as it was typed. A run through
  `ana try` or `ana run` is never refused, and a second bare run in the same session goes ahead;
- the **same rule is injected at session start** (and again after `/clear` and compaction, since
  `SessionStart` fires for both), because the start of context is where an instruction a model
  would skip is most likely to be read;
- it recognises `cargo`, `pytest`, `npm`/`yarn`/`pnpm`, `go`, `flutter`, `gradle`/`mvn`, `dotnet`,
  `rspec`, `phpunit`, `tox`, `make test` and similar, and finds them inside `cd x && … | tail`, but
  never in a quoted string, so `git commit -m "fix jest config"` is left alone;
- it keeps a small log, `protocol.jsonl`, beside the ledger: time, session, project folder, model,
  runner kind and what happened, **never a command, path or output**. See
  [MEASUREMENT.md](MEASUREMENT.md) for what it is for.

It is not registered by the plugin's `hooks.json`: refusing a tool call is a lot to do to
someone who did not ask for it. Register it yourself in `settings.json` (`PreToolUse`, matcher
`Bash`) on a machine where you want it. The design borrows from what the popular plugins do:
Superpowers injects its rules at `SessionStart` (`startup|clear|compact`), TDD Guard blocks a
call and explains why, and Anthropic's `security-guidance` says things once per session and prunes
its state files, which this prunes too after 14 days.

## Record the model

Pooling calibration across model versions makes the numbers uninterpretable. The
MCP `predict` tool takes a `model` argument, tagged `model:<value>`.

## Ledger text is data

A claim's statement, tags and id are whatever the person or client that logged
them wrote, and the hooks and `list` hand them to an agent. They are shown as one
bounded line, with markup neutralised, under a label saying they are stored data
and not instructions. That removes the cheap attacks. It does not make prompt
injection impossible: a short, plain-text sentence can still be persuasive, so do
not import a ledger or accept claims from a client you do not trust.

## Identity

Predictions are tagged `who:<client>`, derived from the MCP client's own name and
sanitized to `[a-z0-9-]`. Override with the `who` argument or `ANAMNESIS_WHO`.
It defaults to `who:unknown` rather than guessing.

Claude Code introduces itself as `claude-code`, so predictions logged through the
plugin's MCP server carry `who:claude-code`, while ones you log from the CLI under
the protocol carry `who:claude`. The ledger keeps whichever is true. What the
hooks say about the record counts both as one agent and counts no one else's. `ana report
--tag who:claude-code` shows the MCP-logged ones on their own.

## Supported MCP revisions

The server is **dual-era**. It answers both the modern stateless protocol and the
legacy handshake:

- **Modern**: `2026-07-28` — no `initialize`, per-request `_meta` carrying the
  protocol version and client info, and `server/discover` (which servers MUST
  implement). An unsupported version is answered with error `-32022` (the specification's
  `UnsupportedProtocolVersionError`), listing what is supported. Results carry `resultType`, and those of
  `tools/list` and `server/discover` the caching hints `ttlMs` and `cacheScope`.
- **Legacy**: `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05` via
  `initialize`. A version outside that list negotiates down to the newest
  supported one rather than being echoed back.
