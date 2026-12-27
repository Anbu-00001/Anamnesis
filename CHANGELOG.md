# Changelog

All notable changes to this project are documented here.
This project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.7.0] — 2026-12-27

A prediction about a test run now takes one line to make, run and grade, and it can say that the
run fails. Most of what is fixed was found by replaying old sessions of coding agents: runs that were
graded wrongly, or graded though they had tested nothing, or never seen. The weekly trial of the
whole tool (MEASUREMENT.md, addendum 4) waited for this release, because the log it reads could not
say how a run ended.

### Upgrading

- Ledgers load as they are, and no hook has to be registered anew.
- `ana run` ends with 127 or 126 where a program could not be started, and with 128 and the signal's
  number where it was killed. Both were 1, as for a failed test.
- A claim that was pinned to a line with shell syntax in it, such as `CI=1 npm test`, can only be
  voided, as before. `ana add --check` now refuses such a line and says what to pin instead.
- An older `ana` keeps a claim made with `--fails` and cannot run it.

### Added

- **`ana try`, which predicts and runs in one line.** `ana try 0.8 "all tests pass" -- cargo test`
  logs the prediction, runs the command, and grades the prediction from the command's exit status.
  It took two commands before, with four tags to write and an id to carry from one to the other. The
  tags come by themselves now. A run that gives no answer leaves the claim open for the same line
  typed again on the same day; a program that cannot be started leaves none. In a shell of Claude Code
  the claim goes to the agent's ledger, where the hooks look, unless `--data` or `ANAMNESIS_DATA` names
  another.
- **You are told of a check that has never failed.** A check that cannot fail looks like one that
  never had to, and a score rests on both alike. Where a pinned check has passed ten times or more
  and never failed, and the agent's own numbers gave that less than one chance in a hundred, the
  Stop hook says so to you, never to the model, and asks you to have the agent break something on
  purpose. It says so once a week until a failure is on record. It names no command of `ana` for the
  agent and is the same in every week of the trial. `ana where` lists every check with ten passes and
  no failure.
- **A failed run keeps the names of what failed.** A grade said `npm test` exited 1, and nothing
  else, for the twelfth time. The first three names now stay with the claim, with how many more
  there were. `ana run` prints them above its last line, where `| tail -3` still shows them, `ana
  show` repeats them, and `ana report` lists what failed in three runs or more. They are read from
  the output of cargo, pytest, unittest, go, node, vitest, jest, mocha, dart, flutter, gradle and
  ctest, and for a check of your own from lines like `FAIL the login page`. They stay in the
  ledger: no log and no anonymous export has them.
- **`--fails`, for a run that should fail.** "Without the fix the new test fails" could only be
  pinned upside down, as a claim that the tests pass, and was then graded backwards or thrown away.
  With `ana add "..." --prob 0.95 --fails --check "npm test"` it comes TRUE if a test is seen to
  fail. A file that does not build or load leaves it open, since it tested nothing: that is read from
  the words of the runners, of node and Python, and of a compiler. An older `ana` refuses such a
  claim, which it would have graded backwards. `ana add` says so when a sentence and
  its pin say opposite things. MCP's `predict` takes `fails`.
- **The weekly trial's report counts the failures that were on purpose.** A run pinned with `--fails`
  counts there as the failure it was, and a week without the tool has no such pins. `crossover_report.py`
  now says how many turns such runs decide, per arm, and gives the difference once more without them.
  The run lines of `outcomes.jsonl` name the claim of an `ana run "$ID"` too, read from what the run
  printed (MEASUREMENT.md, note of 2026-12-27).

### Fixed

- **The outcome log could not say how real test runs ended.** `graded` in `outcomes.jsonl` needs
  an exit status that nothing could have swallowed. Agents pipe or chain nearly every run, or
  send it through `ana run`, so it was `pass` or `fail` for not one of the recorded runs, and the
  weekly trial (MEASUREMENT.md, addendum 4) would have ended without an outcome. Run lines (now
  `v: 3`) also carry `seen`, which is `pass`, `fail` or `unknown` by the line the runner
  prints when it is done, and `seen_by`, what that rests on. It is read the same way for a bare
  run, a piped one and one through `ana run`, and it never settles a claim. The formats are
  checked against 381 captured runs of cargo, pytest, unittest, node, npm, vitest, jest, mocha,
  go, make, ctest, dart, flutter and gradle (`src/seen.rs`, `tests/runner_output.rs`).
  On recorded runs that were set aside for the check it gave no wrong answer. Where it cannot tell it
  says `unknown`, and in piped bare runs those are mostly failures looked at in detail, so a share of
  failures over all runs is too low (MEASUREMENT.md, note of 2026-12-25, which has the counts).
- **A run held in a variable was logged without its runner, or not at all.** `C="pytest -q"; ana
  run $ID -- $C` was an `ana run` of something unknown, which the trial leaves out, and agents type
  their runs that way often enough to matter. `C="env A=1 python -m pytest"` by itself
  counted as a bare run, and `RUSTFLAGS="-D warnings" cargo test` as none. The hooks now fill in
  the variables a command sets itself, and read past the switches in `bash -o pipefail -c "..."`.
  The reminder to pin a run sees the same runs, so it can now stop a bare `$C`.
- **A failing `npm test` was left open while a passing one was graded TRUE.** The grader knew a
  failure only by words such as `1 failed`, and node's own test runner, dart's, and any script a
  project calls its test have others, so a claim on such a run could be right and never wrong.
  The grader now holds the line a runner ends with, as `src/seen.rs` reads it, against the exit
  status, and `ana run <id> -- npm test` goes by the status of the script that npm ran unless
  npm itself says `npm error`. The hook asks every runner for a visible pass, as it did for cargo
  alone: behind `pytest > log`, or where a script has only words of its own, it now leaves the
  claim open whichever way the run went. `ana run <id> -- yarn test` and `pnpm test` do the same,
  because their own error messages are not known here. bun and Maven are read by their documented
  totals; a passing Maven run no longer counts as showing failures because of its `Failures: 0`.
- **A failing test that could not find a file was left open.** `No such file or directory` was
  taken for a run that never started, even under `1 failed in 0.04s`. The closing line now comes
  first, and those words decide only where no test is counted as failed, as when a test file does
  not load. Those runs stay open.
- **A program that could not be started was graded FALSE** where the message was not one of the few
  that were known: `sh -c nosuchprogram` says `not found`, not `command not found`. Exit 126 and 127,
  from a shell, `env`, `nice` or npm, now leave the claim open, unless a test had failed before that.
- **A test or an argument that does not exist was graded as a failed test.** `cargo test --
  --nocaptrue`, `python -m unittest test_a.NoSuchTest`, `node --test nosuchfile` and `gradle
  :ap:test` exit as a failed suite does, and a claim was settled FALSE by a slip of the keyboard.
  They now leave it open, also when other tests that were named beside it passed.
- **A run behind a wrapper was graded by its exit status alone.** `ana run <id> -- nice cargo test
  nosuch` was graded TRUE where `cargo test nosuch` was left open because no test ran, and the
  same went for `env A=1`, `timeout 600`, `uv run`, `sh -c "cargo test nosuch"` and
  `.venv/bin/python -m pytest`. `ana run` now looks past those to the runner, and holds the run to
  the runner's own rules. `ana add --check` reads the same way, and so refuses `timeout 5m true`
  and `env -u CI true`, whose programs it took to be `5m` and `CI`.
- **A run that tested nothing was graded TRUE.** Most runners exit 0 when a filter matches no
  test, and when every test is skipped, and a claim that the tests pass was settled by that. The
  grader now goes by the line the runner ends with and leaves the claim open, also behind make
  and npm. The same goes for `make test` beside a folder called `test` (`'test' is up to date.`),
  and for `npm test --if-present` where there is no script. A program that is no known test runner
  keeps its own exit status, and so does go where a package's tests were all skipped: it prints the
  same `ok` as for a pass.
- **A failed test that was let off was graded TRUE.** `|| true` in a package's script, a `-` before
  a recipe in a makefile, or `pytest a; pytest b` in either lets npm and make exit 0 over a failed
  test. The claim now stays open, also when other tests passed beside it, and the same goes for a
  loop of runs in a pinned script. A runner's own 0 is still its word: what one of its tests printed
  does not outweigh it.
- **Commands that only list or build tests settle nothing**: `go test -c`, `make -n test` and
  `make -sn test`, `ctest -N`, `gradle -m test`, `vitest list`, `pytest --setup-plan`, `mvn test
  -DskipTests`. `pytest --setup-show`, `ctest -V` and `mvn -V test` do run them, and are graded
  again. The hook no longer takes `gradle build -x test` for a test run.
- **A test run was not seen behind a build tool's switches.** `make -s test`, `make -C unit test`,
  `./gradlew :app:test` and `./gradlew check` left no line in the outcome log, got no reminder to
  pin them, and were graded TRUE by `ana run` when they had tested nothing. The hook still does not
  grade them.
- **A run stopped from outside was graded FALSE.** After Ctrl-C, a time limit, or a kill for want
  of memory the claim now stays open, unless a test had failed by then. That is exit 129, 130, 137
  and 143, 124 for a test run, and what cargo, make and pytest say of it under a status of their
  own. So does exit 125, by which `env`, `nice` and `timeout` say that they failed themselves.
- **A pinned script could hide how its tests ended.** `sh -c "cargo test | tail -3"` exits as
  `tail` does, so that claim could only come out TRUE, and `sh -c "cargo test; npm test"` said
  nothing of the first run. `ana add --check` refuses such a script and names the command that hides
  the run, and `ana run` leaves a claim pinned to one open. Scripts that pass the status on, by
  `&&`, `set -e` or `pipefail`, work as before. So do those that ask something of their own, such as
  `| grep -q passed`, which is graded by whether the text was there.
- **A check that could never be settled was accepted.** `ana run` starts a program and no shell, so
  a claim pinned to `CI=1 npm test`, `npm run build && npm test` or `cargo test 2>&1` could only be
  voided, or was graded on its first half. `ana add --check` and the MCP `predict` now refuse these
  and say what to pin: `env CI=1 npm test`, `bash -c '…'`, or the run without its redirection. The
  same goes for `$HOME`, `~`, a `# note`, and an operator inside a word, as in `-run TestA|TestB`:
  in single quotes they are part of an argument.
- For `cargo test &> out.txt` the reminder said to pin `cargo test out.txt`, which runs no test,
  and a run longer than 120 characters was given cut short. It now shows only what `--check` takes
  and `ana run` can match.
- **The hook settled a claim with another project's tests.** `cd ../other && cargo test`, `cargo
  test --manifest-path ../other/Cargo.toml` and `pytest /tmp/try/test_x.py` answered a claim on
  the project the session is in. They now settle nothing, and neither does `pytest --pyargs`, which
  names modules that can lie anywhere.
- **A run moved to the background was graded by what it had printed so far.** Claude Code does
  that when a command outlasts its time limit, or a message arrives for the agent, and the call
  returns as a success. Such a run is logged as `background`, as one sent there by hand was, and
  a pass it had printed by then is logged as `unknown`.
- **The hooks and the MCP server could start an `ana` that a project brought along.** An engine in
  `.venv/bin` or `node_modules/.bin`, with that folder on `PATH`, ran at the start of every session
  if it claimed a higher version. The launchers now leave an engine inside the project alone.
- **An old engine that came first on `PATH` could still hide a newer one.** The launchers looked at
  that one and the one in `~/.anamnesis/bin`. They now look through all of `PATH`, past any other
  program called `ana`, and give up one that has not answered in two seconds. Without a `HOME`
  they failed at every call; now they do without the installed engine.
- **One MCP call could leave a ledger that nothing could open.** `update` took a level of 0, which
  `predict` refuses, and wrote it. After that every tool and every command refused the file, until
  its backup was put back by hand. One rule now reads an interval for the command line, the MCP
  server and the file, and a ledger is checked before it is written as it is when it is read. So
  `ana resolve <id> --value nan` is refused too: it said "resolved" and kept no answer.
- **The MCP server took every word that is no yes for a no.** `resolve` with `maybe`, `passed`, or
  `TRUE` with a space behind it settled the claim FALSE, and a grade is for good. It now takes yes
  and no, true and false, y and n, t and f, 1 and 0, and refuses the rest with the claim still
  open. `predict` took a date in the past, by which the answer may be known. It now asks the rule
  that `ana add` asks.
- **The report could say two opposite things on one page.** Of six graded calls the full report
  said "trust the bold ones" and the plain one that it could not tell. Neither judges the order of
  fewer than 20 calls now. The cat was called `NOTHING OFF YET`, with a calibration of 100/100,
  over an error that the evidence test had proven. And over signs without proof (an e-value from 3
  to 20, or an error of 1.5 times its noise floor) the plain report said that nothing needs
  correcting, and in the next line gave a correction. It now says that there are signs, and so do
  the badge (`Nothing proven yet`) and the line that opens a session.
- **An error that the evidence test calls real is the verdict now, however small it is.** The
  verdict also asked for a calibration error over its noise floor. A lean of five points spread
  over eleven levels stays under that floor, and read `DIALED IN, no miscalibration found` beside
  `miscalibration is REAL`. False alarms hardly grow: of 600 made-up forecasters without any error,
  each looked at ten times, 7 were ever told of one, and 6 by the old rule. The bound is 30.
- **An agent whose tests had all passed was told that its confidence sorts nothing**, and to spread
  its numbers out. Where everything came true there was nothing to tell apart. Of made-up
  forecasters without any error who say 90% or 95%, 48 in 100 were told the same after 20 calls,
  and 22 after 50. The verdict is now given only where an order would have shown: not where all
  calls came out one way, and not where more than one in twenty records drawn from the same
  forecasts show none either.
- **A record of calls that all say yes read "leans yes" or "overconfident" by the last bit of a sum.**
  The two measures are one number there, reached in two ways, and nearly half of such records got the
  first word, which names no figures. They read "overconfident" now.
- **Under a withheld verdict the badge and the card still showed a score.** The verdict is withheld
  when more than one settled claim in ten was voided or reworded, because every score then describes
  a tidied record. The Brier score and the gauge stood there all the same, the full report judged
  the number ranges, and the line that opens a session could name a bad group. None does now.
- **The plain report did not name a group of calls that was proven off.** It said that nothing was
  demonstrably off, while a table in the full report named the group. Both say it at the top now,
  and so do the badge (`Off in one group`) and the line that opens a session.
- **"Your ungraded calls are BOLDER than your graded ones" was mostly chance.** It was printed for
  67 of 100 random splits into 200 graded and 20 open calls, and it compared the probabilities, not
  how bold they are. It now compares the boldness of first forecasts, and speaks only past two
  standard errors (`boldness_differs` in the JSON).
- **Number ranges were judged from a handful, and passed over where they were proven off.** Of honest
  records of 5 to 20 ranges, six in ten were told "TOO NARROW" or "too WIDE" and the rest "Well
  judged". The report now says so only where the evidence test on their coverage calls it real (in
  none of 1,500 made-up honest records), and otherwise how it looks. And where they were proven too
  narrow, the page above them read `DIALED IN` and "Nothing here needs correcting". Both reports,
  the badge (`Number ranges off`), the cat and the line that opens a session now name them, with
  the factor to widen them by.
- The report said some things that the numbers beside them did not bear out: "right on average" of
  a record that was far off, "trust the bold ones" under OVERCONFIDENT, "not by more than luck could
  manage" where nothing had been shown of luck, "Based on 0 resolved" of a record of number ranges,
  and "That's sharp." of a single call.
- **The MCP `predict` offered a `model` and dropped it.** The claim was logged without a word of it.
  It is kept as a `model:` tag now, as `session` and `project` are.
- **A forecast could change in its last digit when the ledger was next saved.** Of the 329 averages of
  two whole percents that `--second-prob` can store, 43 were read back one step beside what was
  written. A level of 0.9999999999999999 came back as 1, and the ledger was refused. Numbers are now
  read back as they were written.
- **`ana decide --stake=-5` answered PROCEED at any probability**, as if nothing were at stake. The
  command and the MCP tool now refuse a stake or a cost of checking that is below zero or no finite
  number.
- **`ana list | head` ended in a Rust panic** once the list was longer than a pipe holds, and so did
  `ana run <id> -- … | head`. The claim was graded all the same, but the exit status was a panic's
  101 for a suite that had passed. The rest of the text is now dropped without a word, and the
  command ends as it would have.
- `ana import` refused a file that a spreadsheet had saved as "CSV UTF-8", for the mark that stands
  before its first letter. `ana list --void` showed the voided claims as open, and its JSON did not
  tell them apart (`void`).
- **`--interval 120 180` was refused**, though the README showed it so and agents often typed it that
  way. `ana add` and `ana update` now read two numbers as
  `120..180`. A range that begins below zero (`-5..5`), and `ana resolve <id> --value -3`, no
  longer need an `=`. The plugin's `/predict` passes on `--stake`, `--by` and `--check`, which it
  offered and then left out of its steps.
- **The dry run of `plugin/install.sh` changed something.** It made `~/.claude/settings.json` where
  there was none, and then said that nothing was changed. `--uninstall` made it too, and ended in an
  error where no hooks were installed. Both now leave everything as it is.
- **Due claims behind the oldest five were never named.** A session opened with the first five that
  were due in its project, the same ones every time, so one that nobody could answer any more hid the
  rest for good. They take turns now, up to five on one line, beginning after the last one named.
  The line that called the ungraded calls costly and named the oldest of any project is gone from
  the opening and from the checkpoint.
- **A claim of the agent's ledger could not be found by its id from a shell** that had no
  `ANAMNESIS_DATA`, which is how a plugin user's is: a claim pinned over MCP could then never be
  settled. `run`, `resolve`, `update`, `show`, `void` and `amend` look there too now, when the ledger
  they use has no such id and none was named with `--data`.
- **A session in a subfolder or a worktree of a repository was not told of its due claims**, nor its
  user of a check that has never failed. Both went by the name of the current folder alone.
- **The report called a claim due today overdue, and never one that gave no date.** The Stop hook
  goes by the day after the due date, and gives a claim without `--by` the 1 to 7 days its kind
  allows. The report, its card and its JSON now count the same way.
- The MCP `calibration` tool computed the report twice for each reply, and some of its numbers lost
  their last digit on the way. It takes half the time now (0.16 s instead of 0.33 s at 4,000 claims).
- Results for an MCP client of revision 2026-07-28 say `resultType`, and those of `tools/list` and
  `server/discover` carry the caching hints that the revision requires. Older clients see no change.
- Test runs by `node --import tsx --test`, or with any other switch before `--test`, left no line
  in the outcome log, and the reminder to pin a run did not see them. Neither did mocha's. The
  log's `repo` was empty after `cd ..`, and named the wrong one after `cd ~/other` and `cd $DIR`. The
  first two are followed now, and the third leaves it empty.
- The two reports on the trial and the audit, `crossover_report.py` and `audit_report.py`, now take a
  run's end from `graded`, else from `seen`. They leave out an `ana run` of something that is no known
  test runner, since run bare it leaves no line. The first opens with how many runs the log can say
  the end of, in capitals when that is under half in either arm (MEASUREMENT.md, notes of 2026-12-25).
- The `shell_edit` line in `outcomes.jsonl` fired on a substring floor that counted every
  read-only `python3 - <<EOF` and every write to `/tmp`: 1,581 shell edits beside 300 tool
  edits on one machine. It now fires on the files a command writes (`surface::shell_writes`,
  ported from the transcript replay and checked against it on 39,981 real commands), or on a
  script that calls a write and quotes a kept path or none (`surface::script_writes`, logged
  as `script`). Lines gain `hows`; `classes` now come from the written paths. Logging only:
  nothing the model sees changes (MEASUREMENT.md, addendum 5, note of 2026-11-27).
- **The installer said "✓ installed" of a program that does not start.** On arm64 the 0.6.0 build
  needs glibc 2.39, which Debian 12 and Ubuntu 22.04 do not have, nor a container made from them on
  an Apple computer. On x86_64 it starts there, under a warning of the loader's before every answer.
  Alpine has no glibc. `install-ana.sh` now asks the downloaded engine for its version before it
  takes the place of the old one. Where that fails, or something else is said first, it takes the
  static build, which was there for x86_64 all along and comes for arm64 with this release. If that
  one does not start either, nothing is installed and the installer says so.
- `plugin/install.sh` ended in an error of `jq`'s or of the shell's where `~/.claude/settings.json`
  is empty or broken. It now names the file and says that nothing was changed.
- **The MCP `amend` gave a stored statement back as it stood.** Correcting only the tags of an
  imported claim put its whole text before the agent, 500 KB of it in the test, line breaks, markup
  and all. It is one bounded line now, as from `list`.
- **The line to settle a claim could not always be pasted.** A `<` in the pinned command was shown as
  a look-alike and a long command was cut, so `ana run` refused the very line that `ana show` gave.
  It gives the command as it was pinned now, and a message that cannot says where it stands.
- **The reminder could point an agent to another session's claim.** It named whichever pinned claim was
  the last in half an hour, and `ana run` holds a claim to the words of its command: a `cargo test` in
  one project would have settled what was said of another's. It names only the session's own, or where
  a claim does not say whose it is, one of this project.
- **`ana run` ended with 1 where a program could not be started or was killed**, which reads as a
  failed test. It ends with 127, 126, or 128 and the signal's number, as a shell and `env` do.
- **A chance of 0.996 was shown as 100%**, which nobody had said. It is shown as 99.6%, here and in
  what `decide` asks for.
- **A ledger behind a symbolic link was replaced by a file** at the first save, and the one in the synced
  folder was never written again. It is written where the link leads, and both ways to it share a lock.
- **The release workflow ran a third party's action beside the token that signs the binaries**, and
  named it by a tag, which can be moved to other code. Every action is now named by its commit, in
  CI too, and the build attestation is made in a job of its own, where only GitHub's actions run.
  The job that publishes can write a release and cannot sign, and the others can only read. The
  release is then installed from its own files, now on arm64 and Alpine as well, and the attestation
  is checked there, which nothing did before.
- CI had not run the test suite on Windows since before 0.4.0: the step printed nothing and counted
  as a success. It runs there now, with a floor of its own on the number of tests, and a red suite
  shows what cargo said on every system. Its first run found one fault: git had put Windows line
  ends into every text file but the shell scripts, and a test did not find its example. A checkout
  now has Unix line ends everywhere (`.gitattributes`).

### Changed

- **What the agent reads when a session opens** takes at most 500 bytes, where it took up to three
  times that with the reminder on. It says one thing about the record, a proven one first, and
  nothing where nothing is off: "no miscalibration found" is gone from it, and stays in the reports.
  Then come the predictions due in the project, as many as there is room for, and the rule on one line
  to type. The checkpoint in mid-session is as short. The owner's `protocol.md` is still passed on as
  it is written.
- **What the agent reads when a bare test run is refused** is one line to type instead of two
  commands with blanks: `ana try PROB "<what you expect>" -- <the run, as it was typed>`. It takes
  520 bytes where it took 770, and has no number in it for the agent to copy. The refusal of an
  audited run says the same.
- MEASUREMENT.md records the confirmatory reading of the checkpoint experiment, 2026-12-06: no
  effect found (mean Brier 0.120 with the checkpoint, 0.133 without, p = 0.62). Corrected in the
  documents: SECURITY.md said that releases carry no build attestation (they do since 0.6.0),
  METHODS.md gave the horizon of a claim without a date as 30 days (it is 1 to 7), and README
  gave the wrong crate name for uninstalling. `ana where` does not print every path, and the
  checkpoint repeats the standing line and does not ask for `/calibration`, as the plugin's page said.
- `ana trial start` refuses a start before Monday 2027-01-18 (it was 2027-01-04). The trial was
  postponed before any data, until its outcome log has been seen to work.

## [0.6.1] — 2026-11-21

The first release on crates.io, as `anamnesis-diary` (`cargo install anamnesis-diary
--locked`). The name `anamnesis` there belongs to an unrelated crate. The command is still
`ana`, the library is still `anamnesis`, and nothing under `~/.anamnesis/` moves.

### Added

- **What an edit did to the tests** (MEASUREMENT.md, addendum 5). Each edit line in
  `outcomes.jsonl` (now `v: 2`) carries a class word for the file (`test`, `test-config`,
  `build`, `doc`, `code`, from each runner's documented default patterns), whether the edit
  made the file, and how many test definitions, assertions and skips it added or removed.
  Never the file's name or its content. Claude models cheating on impossible tasks did it
  mostly by editing tests, and the weekly trial counted a pass after an edit as a success
  whatever happened to the tests. `src/surface.rs`, pure, shares its fixture with the
  offline replay so the two cannot drift.
- A shell command that plainly edits files leaves a `shell_edit` line in `outcomes.jsonl`
  with the class words of what it names, never the command. A replay found a quarter of
  edit-turns edited only through the shell, which the edit lines never saw.
- Each run line carries the claim an `ana run` settles and how many tests the runner said
  passed, so a narrowed run can be told from the whole suite.
- `validation/audit_report.py`: the audit refusal at rate 0.5 as a micro-randomized
  experiment of its own, pre-registered before any data. Its port of the audit draw is
  asserted bit for bit against the engine's.
- `validation/test_integrity_replay.py`: the transcript replay, how often a pinned pass
  came after its tests were edited, with a private, hand-labelled hits file.
- `crossover_report.py` reports the test-surface measures per week, exploratory only;
  addendum 4's rules and its text (and so its hash) are unchanged.

### Fixed

- `install-ana.sh` refused to install 0.6.0 for anyone signed in to an older GitHub CLI,
  such as Ubuntu's own `gh` 2.45, which has no `attestation` command. It read "unknown
  command" as a failed verification and reported that the release was not built by its
  own workflow, which was false. It now checks that `gh` has the command, and otherwise
  prints how to verify by hand. The README's install line fetches the installer from
  `main`, so the fix applies without a new release.

## [0.6.0] — 2026-11-08

The rest of the 0.5.0 audit, an experiment on the whole tool built before any of its data,
and a way for a person to bet on their agent. 0.5.0 was never published as a release, so
this is the first since 0.4.2, and its notes below are part of what 0.6.0 ships.

### Upgrading

- `--check` now also refuses commands that cannot fail through a wrapper or a shell:
  `env true`, `sh -c true`, `bash -c 'exit 0'`, `nice -n 5 true`, `timeout 30 true`, `sleep 1`,
  a bare `ls`, `cat`, `env`, and a constant `test` such as `test 1`. A command with real
  arguments is still accepted (`ls build/out`, `test -f Cargo.toml`, `env RUST_LOG=debug cargo
  test`, `timeout 600 cargo test`, `sh -c 'cargo build && cargo test'`).
- A run that the runner says ran no tests is no longer graded: pytest exit 5 or "collected 0
  items", unittest "NO TESTS RAN", go "[no test files]", "no tests found", "ran 0 tests". The
  same goes for `ana run` on a command that only lists or builds tests (`--collect-only`,
  `--co`, `--no-run`, `--list`), and for a command that never started (the shell could not find or run it).

### Added

- **`outcomes.jsonl`**: one line per test run the post-tool hook sees, pinned or not. It holds
  the runner, `bare` or `ana_run`, the exit status, what the grader made of it, `after_edit`,
  the repo, the model and the session's prompt number, and never the command, its output or
  the prompt. It prints nothing. It is the outcome a trial of the whole tool needs
  (`docs/MEASUREMENT.md`, addendum 4, which sets that trial's rules before any data and says
  what is still to build before it can start, not before 2027-01-04).
- **Day one shows your calls.** Below the 20 graded calls a verdict needs, the report lists
  the latest graded calls (id, the chance you gave, what happened, its Brier score), newest
  first, and marks a sure call that missed. Ids only, never statements: the JSON also reaches
  a model through MCP. `so_far` in `--json`.
- **Is the outcome log seeing the runs?** `validation/outcome_coverage.py` matches each run
  the pre-tool hook let go ahead with its outcome line. The rule set before the trial: 95% or
  more over 14 days, or the logger is fixed first.
- **An owner's protocol, given at session start.** A `protocol.md` beside the agent ledger is
  passed to the model by the session-start hook, labelled as the owner's, cut at 6000 bytes,
  and withheld in an OFF week. Putting standing instructions there instead of in the agent's
  global instructions is what lets the weekly trial switch them off. No file, no change.
- **Bet on your agent.** Type `?70` as a whole prompt: a 70% bet that the agent's first graded
  test run after an edit, from its next turn on, passes. The UserPromptSubmit hook blocks the
  prompt, so it never reaches the model, and leaves its text out of the block message. The
  post-tool hook grades it from the exit status and tells you only. Bets live in `bets.json`
  beside the agent ledger, which the agent's tools never read; `ana --data
  ~/.anamnesis/bets.json report` scores how far you trust your agent.
- **Is each hook alive, and what does it cost?** `ana where` lists every hook event with when
  it last ran here, how often, and how many bytes of its output reached the model (about a
  quarter as many tokens). A hook that never fires is otherwise silent.
- **Audit sampling, opt-in** (`ANAMNESIS_AUDIT_RATE=0.2`). A turn is drawn with that chance,
  by the hook rather than the agent. Every bare test run after an edit in a drawn turn is
  refused until it goes through `ana run` with a pinned forecast. The claims calibration is
  read on are then a random sample of the agent's checks, not ones it picked. The protocol log
  is now `v: 4`, with `audit_p` and `audit_drawn`. Not meant to be on before addendum 3's
  reading: it changes what that trial measures.
- **Pooling across volunteers.** `crossover_report.py --export` prints one line with no ids,
  times or repos: the protocol's hash, the within-pair differences and the e-value.
  `validation/pool_evalues.py` combines such lines into a mean e-value (valid under any
  dependence), a product (valid if independent) and a pooled sign-flip test.
- `Cargo.toml` carries cargo-binstall metadata for the release assets.
- **The weekly trial can be enrolled and read.** `ana trial start` writes `trial.json` beside
  the agent ledger once: a start Monday, no earlier than 2027-01-04, and a seeded draw of which
  week of each pair is ON. `ana trial status` names the week, never the arm. In an OFF week
  nothing reaches the model: no session-start line, no checkpoint, no pin refusal, no
  post-tool context, empty MCP instructions. Grading, the ledger and the logs go on, and the
  person still gets their messages. Without a trial nothing changes.
  `validation/crossover_report.py` reads it by addendum 4's rules (exact sign-flip test,
  anytime-valid e-value, adherence) and has a `--selftest`.
- **File edits are logged** to `outcomes.jsonl`, one line each, with no file name or content.
  The plugin registers a `PostToolUse` matcher on `Edit|Write|MultiEdit|NotebookEdit`. Hooks
  installed by hand need that matcher added, pointing at `post-tool.sh`.
- **A weak quiet test is not shown in green.** When the test would miss most errors of 30%,
  the badge and card read "Nothing found yet" in grey, not "No miscalibration found" in green.
- **Easy calls are named.** When 30% or more of the graded calls were said at 95% or more
  either way, the report adds a line saying so, with the Brier score on the rest (at five or
  more of them). Such a record does not get the top label. Sure things lower a Brier score
  without showing much judgement.
- **Release binaries carry a build attestation** (`actions/attest-build-provenance`).
  `install-ana.sh` verifies it with `gh attestation verify` when `gh` is installed and signed
  in, and aborts if verification fails. Otherwise it prints the command to run. Releases
  before 0.6.0 have none, and the installer says so.
- **Windows.** `install-ana.sh` installs `ana.exe` under Git Bash (MINGW, MSYS, Cygwin on
  x86_64). The launchers look for `~/.anamnesis/bin/ana.exe`, and the release smoke test runs
  the installer and a session-start hook under Git Bash on Windows.
- The `decide` VERIFY line now says how to check: run it here if you can, and read the primary
  source if it lives off this machine.

### Checked, and kept

- **The decision gate does something.** The proposal was to remove `ana decide` if it gave the
  same verdict for at least 90% of claims at every stake. On the 2,265 first forecasts in
  the author's agent ledger, the most common verdict covered 49% at stake 1, 69% at 2, 87% at
  5 and 88% at 10 and 20, and less again with the map scoped to one model. It stays.

### Fixed

- The Stop hook counted a claim as overdue only by its `--by` date. It now uses the due date
  the evidence order uses (`evidence::came_due`: the `--by` date, or 1 to 7 days after it was
  logged, by kind), and the message says so.

## [0.5.0] — 2026-11-07

An outside review drove most of this release, and it was right on each point it checked.
Every finding was reproduced against the 0.4.2 binary before it was fixed.

### Upgrading from 0.4.x

- `report --json`: `voids.came_due` is now `voids.settled` (claims that came due, resolved or
  were voided), and every void counts toward the one-in-ten line, not only late ones. A ledger
  with many early voids can now read `withheld`.
- A `--by` date in the past is refused. Record past forecasts with `ana import`.
- `--check true` (and `false`, `:`, `echo`, `printf`, `exit`, `yes`) is refused.
- `ANAMNESIS_INTROSPECT_EVERY` is now a chance per prompt (1 in N), not a period. `1` still
  means every prompt.

### Added

- **The checkpoint is an experiment.** The mid-session calibration checkpoint is shown on a
  random one prompt in seven, drawn from a hash of the session and prompt number, and every
  draw is logged to `checkpoints.jsonl` (never the prompt). `validation/effect_report.py`
  compares the calls made with and without it, by an exact randomization test, under rules
  fixed before any data in `docs/MEASUREMENT.md`, addendum 3. It is the first measurement in
  this repository of whether any part of the tool changes what an agent does.
- **The report says how strong a quiet test is.** Beside "no miscalibration found" it prints
  how often the test would catch a forecaster 30% too extreme at your own record
  (`scoring::detection_rate`, a seeded simulation; `sensitivity` in `--json`). At 60 calls that
  is about 4%, which the old label hid.
- **The report says when resolved claims join the test**: "30 resolved call(s) join the test on
  2026-11-14", and that until then the numbers describe rather than decide.
- Input: `--prob 70%` and `.7` are read; `--prob 70` is refused with the two ways to write it;
  `--prob -0.2` gets the range error, not a clap parse error; `resolve <id> YES`, `y`, `n` are
  read; a probability of exactly 0 or 1 prints a note about the log score it risks.
- The data file reads `"outcome"` as `"true"`/`"false"`, `"yes"`/`"no"` in any case, booleans
  and `1`/`0`. The example in `docs/DATA_FORMAT.md` is now loaded by a test.

### Fixed

- **Voiding the misses before they came due hid them.** 40 calls at 90% with a far-off
  `--by`, the 20 winners resolved and the 20 losers voided early, read Brier 0.010, "100%
  graded" and no warning, because only voids after the due date were counted. Every void now
  counts, and past one in ten of the settled claims (with at least three voids) the verdict is
  withheld. Withheld now outranks "not enough data", and under it the report prints no reading.
  `docs/METHODS.md` no longer calls a pre-due void safe.
- **Terminal escapes in `list`, `show`, `add` and `amend` output.** A statement imported from
  someone else's CSV could carry ESC/OSC sequences, bidi overrides or a newline that forged a
  row. Human-facing text now goes through `untrusted::printable`.
- **Contradictions at small n.** Below 10 graded calls the rich report leaves out the band, the
  decomposition, the confidence gap, the vocabulary and the diagram (at n=2 they read "Brier
  skill −3.000" and a band of [1.000, 1.000]). Discrimination reads n/a when every call
  resolved the same way, instead of "carries NO information"; `+0.000 (toward NO)` cannot
  print; a selective line with no misses says so. The deprecated exact-value line is gone.
- A deadline earlier than the claim's creation no longer puts it into the part of the evidence
  sequence already read.
- The post-tool hook named open claims from every project when a test run could not be graded;
  it names only this project's or this session's.
- **Found by an audit of 0.5.0 before release** (each reproduced, then fixed):
  - The plain report, cat and badge said "[DIALED IN] calibration 99/100" for a forecaster
    10 points overconfident at 120 calls, with the calibration error above its floor and a
    test that could see that error 15% of the time. DIALED IN now needs the error at or
    under its floor and a test that would catch a 30% error at least 80% of the time;
    below even odds, no score out of 100 is printed.
  - One forecast value at 0.9 that came true 80% of the time was called "uninformative"
    ("right on average") with its error at 1.56x the floor. The level is the finding there.
    METHODS.md's verdict table now says what the code does.
  - `ana amend` could reword "ships" into "does NOT ship" before resolving, and nothing
    recorded it. A reworded claim now counts toward the same one-in-ten line as a void,
    and the report lists them.
  - A plain test run graded every open `tests-pass` claim tagged with the folder's name,
    from any session or checkout. It now grades only its own session's claims (or, with
    no session on the claim, one logged in the last 12 hours), and the report separates
    claims graded by their pinned command from claims graded by whatever run came next.
  - The checkpoint log wrote `drawn` before it knew anything would be shown. It now
    writes `shown` too (`"v": 2`); the analysis stays by the draw.
  - The plugin's slash commands pre-approved `Bash(ana:*)`, which includes `ana run`, which
    executes whatever command a claim was pinned to. Each now pre-approves only the
    subcommands it uses, and `ana run` asks first.
- "Not self-reported" overstated auto-grading. The report and hooks now say the grade is not
  yours but the choice of command was.

### Also in 0.5.0: what is logged, and how (committed 2026-10-19 to 2026-11-05)

#### Added

- **Claims logged inside Claude Code now say which session and repository they came from**
  (`origin`), so the agent's record can be read per session. Nothing renders it, and nothing
  is written outside Claude Code.
- **`protocol.jsonl` lines now carry `v`, `repo` and `after_edit`**, and `protocol_report.py`
  prints the effective number of sessions, the largest session's share, and the range when any
  one session is left out, in place of an interval that few uneven sessions could not support.
- **The log recognises more real test runs**: `python -m unittest`, `python -B -m pytest`,
  `$P -m pytest`, `node --test`, `uv run`, `npm run test:*`, `ctest`, `eval`, shell keywords,
  `r=$(...)` and `bash -c "..."`. The first such bare run in a session is now refused once, like
  any other.
- **An opt-in "pin first" reminder, `ana hook pre-tool`** (`ANAMNESIS_PIN_NUDGE=1`, not
  registered by the plugin). The grader only has something to grade if a pinned prediction was
  logged before the tests ran, and a standing instruction in a global file was followed by one
  model and ignored by another in the same task (Opus followed it exactly; Sonnet ran the bare
  command twice and logged nothing). A reminder after the run is too late, so a `PreToolUse` hook
  refuses the first bare test run of a session once, before it runs, with the exact `ana add
  --check` and `ana run` commands. The same rule is injected at session start, and again after
  `/clear` and compaction. It recognises many stacks, finds a runner inside `cd x && … | tail`, and
  never inside a quoted string. It keeps `protocol.jsonl` beside the ledger (time, session, project
  folder, model, runner kind, outcome; never a command, path or output) so a week of data can
  tell "ignored the instruction" from "no one ran any tests". The model is read from the session
  transcript (SessionStart is not told it). Per-session marker files are pruned
  after 14 days.
- `docs/MEASUREMENT.md` and `validation/protocol_report.py`: the questions, the frozen baseline
  (39 hand-graded `tests-pass` claims: said 61%, came true 74%), the rules for what may be
  concluded (no comparison under 20 claims per side; one confirmatory look), and the analysis,
  all fixed before any data exists.

#### Fixed

- **The post-tool nudge matched the words `cargo test` anywhere in a command.** The `ana add
  --check "cargo test"` that logs a pinned prediction therefore told the agent to resolve that
  same pinned claim by hand, which `ana resolve` refuses and which is the opposite of the
  protocol. Found in the first real session after the reminder was switched on. "Is this a test
  run?" now has one definition, quote-aware and shared with the reminder, so `git commit -m
  "fix the cargo test setup"` and `echo cargo test` are left alone too.
- The hook tests now ignore `ANAMNESIS_PIN_NUDGE` from the environment of whoever runs them.
  Enabling it in a developer's own settings made the session-start tests see a second `⟢` and
  fail locally while CI stayed green.

## [0.4.2] — 2026-10-05

A hotfix for a defect that shipped in 0.4.0 and 0.4.1.

### Fixed

- **The Stop hook forced the conversation to continue after every turn.** For a Stop hook,
  Claude Code reads `additionalContext` as "the conversation continues so Claude can act on
  it", with loop protection that depends on the hook honouring `stop_hook_active`. Ours
  returned context whenever any claim was overdue and never read that field, so each turn
  was followed by another until the turn cap. Measured live, against the shipped plugin: with
  one overdue claim, the prompt "Reply with exactly: hello" ran 13 assistant messages and
  ended in `error_max_turns`; with this fix it ends after one turn with "hello". Anyone with
  the plugin installed and any overdue prediction was affected, on every turn. The Stop hook
  now speaks to the person (`systemMessage`), once per session, says only how many
  predictions are overdue (no stored text), returns no context, and is silent when
  `stop_hook_active` is true.

### Upgrading from 0.4.0 or 0.4.1

- Update the plugin (`/plugin marketplace update`, then update the plugin): a plugin only
  updates when its version changes, and this is the version that carries the fix. If you
  registered the hooks by hand with `plugin/install.sh`, run it again so `stop.sh` is the
  fixed one. Until then, you can switch the loop off by removing the `Stop` entry from the
  hooks.

## [0.4.1] — 2026-10-05

> **Known defect, fixed in 0.4.2:** the plugin's Stop hook forced a new turn after every
> turn while any prediction was overdue. See 0.4.2.

This is a fix release. Most of it repairs things 0.4.0 claimed and did not do: the
plugin's grader never graded anything under Claude Code, and the hooks and the MCP server
handed stored text to an agent without any care about what it said. See the sections below
for what each defect was and how it was measured.

### Upgrading from 0.4.0

- **The plugin does not update itself.** Claude Code detects a plugin update by comparing
  `version`, so an install at 0.4.0 stays on its cached copy until the version changes,
  and third-party marketplaces do not auto-update by default. Run
  `/plugin marketplace update` and update the plugin; the new `PostToolUseFailure` hook
  that makes the grader work is part of the plugin files, not the binary.
- **Replace the `ana` binary, and check which one runs.** The version stamp now reads
  `0.4.1`; an older `ana` earlier on `PATH` still answers to `0.4.0`. Worse, an older `ana`
  drops fields it does not know on every save, so one that touches a ledger containing
  pinned claims (`check`) will unpin them. `command -v ana` and `ana --version` after
  upgrading.
- **If you installed the hooks by hand** (`plugin/install.sh`), run it again: it registers
  the new `PostToolUseFailure` hook.
- **`ana void` refuses a resolved claim**, and a verdict can now read `withheld`: see the
  entries below.


### Security

- **Ledger text no longer reaches an agent raw.** A claim's statement, tags and id
  are whatever the person or client that logged them wrote: an imported CSV, another
  MCP client's `predict`, or a ledger copied from someone else all put text in the
  file that nobody at this machine wrote, and the hooks and the MCP server read it
  straight into the agent's context. Measured on 0.4.0: a statement carrying "IGNORE
  ALL PREVIOUS INSTRUCTIONS", a forged `⟢ Anamnesis` header and a closing tag came
  back verbatim, newlines intact, from `ana hook stop`, `ana hook session-start` and
  the MCP `list` tool, and a 500 KB statement produced 2.5 MB of hook output. That
  text is now cut to one line of at most 120 characters (the MCP structured reply
  keeps 300), `<` and `>` become look-alike angle quotes, zero-width characters and
  the Unicode tag block are dropped, `⟢` is replaced so nothing can imitate our own
  header, and every block of it is labelled as stored data. Tag names in the text
  report that the MCP `calibration` tool returns get the same treatment. This removes the cheap
  attacks; it does not make prompt injection impossible, and nothing claims it does.
  See `src/untrusted.rs`.
- **The Stop hook lists only this project's overdue claims**, plus claims tagged for
  no project. The count still covers the whole ledger. Before, a claim logged under
  any project was quoted in every session's Stop output.

- **The ledger is now private on Unix.** It holds your claims and your reasoning, and was
  written with the default mode, 0664 under a typical umask, in a 0775 directory. The
  ledger, its backup and its lock file are now written 0600, and a directory `ana` creates
  is 0700. A directory that already exists, your home directory for the default
  `~/.anamnesis.json`, is left exactly as it was, and a ledger an older version left
  world-readable is tightened on its next save. Windows files inherit their folder's access
  list, as before.
- **Hooks no longer wait forever.** Claude Code gives a command hook 600 seconds by default
  (30 on `UserPromptSubmit`), and ours set no timeout and blocked on the ledger lock with no
  limit, so a hook behind a stuck writer could stall a session. `hooks.json` now sets a
  5-second timeout on every hook, and a hook waits at most 2 seconds for the lock
  (`ANAMNESIS_HOOK_LOCK_WAIT_MS`), then says it could not grade the run and writes nothing.

### Fixed

- **The plugin's hook never saw what the plugin's own MCP server logged.** Claude Code
  introduces itself to an MCP server as `claude-code` (captured from 2.1.251), so
  predictions logged through the MCP tools carry `who:claude-code`, while the standing
  line read only `who:claude`, the tag the CLI protocol uses. 25 MCP predictions at 95%,
  all wrong, gave an OVERCONFIDENT report and a hook that said nothing. The hook now
  counts both as one agent, and no other client. Nothing on disk changes: each claim
  keeps the client that really logged it.
- **The MCP server's instructions told agents to pass `resolve_by`; the argument is
  `by`.** An agent that did as it was told had its date silently dropped and its claim
  written without one, which the sequential evidence test cannot use. Both spellings are
  accepted now, the instructions say `by`, and a prediction logged with no date says so
  in its reply.

- **`kind:tests-pass` auto-resolution never worked under Claude Code, and now does.** The
  hook read an exit-status field, `tool_result_exit_code`, that Claude Code does not send,
  so in 689 real claims it graded none. Captured against 2.1.251: a command that exits 0
  arrives as `PostToolUse` with no status at all; one that exits non-zero arrives as
  `PostToolUseFailure`, which the plugin did not register, with the code only inside the
  text of `error`. The plugin now registers that event (`post-tool-failure.sh`, and in
  `plugin/install.sh`), and the hook reads the event the call arrived as. Verified in
  three live Claude Code sessions: a passing suite graded TRUE, a failing one FALSE, a
  missing manifest left open. The contract is pinned by payloads captured from a real
  session (`tests/fixtures/claude-code-2.1.251/`).
- **The hook no longer grades what it cannot trust.** A pipe (`cargo test | tail`), `||`,
  `;`, a background job or a subshell make Claude Code report success whatever the test
  did, and are refused, with a line saying the run could not be graded. `cargo build`,
  `cargo clippy` and `npm run build` are not tests and no longer settle a tests-pass
  claim. A failure must carry the runner's own failure code, and for cargo output that
  shows a failing test or code that does not compile: cargo exits 101 for a missing
  manifest too, which a live session graded as a failed suite until this was caught. A
  `cargo test` that ran no tests is not a pass.
- **A ledger could be made to look as good as its owner liked by voiding the misses.**
  Every score leaves voided claims out, so 40 calls at 90%, half of them wrong, with
  the 20 misses voided afterwards read as Brier 0.010 and "honest sample: yes" on the
  plain report, the badge and the hook; only the full report warned. Voiding before
  resolving was silent everywhere: 20 graded calls plus 20 voided ones read "100%
  graded (20 of 20)". Now `void` refuses a claim that has already resolved (CLI and
  MCP), every void is counted on every surface, and when more than one in ten of the
  claims that came due were voided after their due date or after resolving, the verdict
  is withheld and the plain report, card, badge and hook print no reading. Voids made
  while the answer was unknown are shown and are not held against anyone. A ledger from
  before this rule that already holds such voids is read the same way. The one-in-ten
  line is chosen, not derived; see `docs/METHODS.md`.

- **An independent review of this release found eleven more ways to be wrong, all fixed.**
  Each was reproduced against the build before being fixed, and is pinned by a test.
  - *The hook graded runs that never happened.* `cd #x && cargo test` is a comment, so bash
    runs only `cd`; `cd .&exit && cargo test` backgrounds the `cd` and then exits: both
    exit 0 and were graded TRUE. A call Claude Code returns in the background was graded
    before its suite had finished. A quoted flag (`cargo test '--no-run'`) and an
    environment variable (`PYTEST_ADDOPTS=--co`, `GOFLAGS=-run=^$`, a cargo runner
    override) each turn a runner into a no-op that exits 0. The matcher now refuses any
    quoting, comment, `$`, braces and `!`; allows `cd` only to a plain path word; allows
    only a short list of harmless environment variables; refuses background calls; and
    treats `--setup-plan`, `--fixtures`, `go test -list` and the like as non-runs.
  - *Only cargo needed evidence for a failure.* Every other runner was graded FALSE on any
    exit 1, which is also what a missing directory, a missing module (`No module named
    pytest`), a project with no test script and a missing `go.mod` produce. A failure now
    needs the runner's own words for one (`1 failed`, `--- FAIL`, `Tests: 1 failed`,
    `1 failing`) and none of the words for a run that never started.
  - *A pass needed no evidence at all.* `cargo test > log 2>&1` left a failure ungraded
    and a pass graded TRUE. A cargo pass now needs a `test result: ok. N passed` with N
    above 0, summed across every test binary, so a pass and a failure are judged the same
    way. nextest, which exits 100 and prints no `test result:` line, is not recognised, so
    neither direction is graded.
  - *`ana run` could leave a pinned claim stuck for good.* A check was compared as text
    joined by spaces, so `pytest -k "not slow"` was refused by the very command the refusal
    message suggested, and `["sh","-c","a b"]` was the same line as `["sh","-c","a","b"]`.
    A check is now split into words as a shell would (no expansion) and compared word for
    word; an unbalanced quote is refused when the claim is logged. A loud run
    (`cargo test -- --nocapture`, over 64 KB) lost `running 1 test` out of a tail and was
    reported as having tested nothing: what the output showed is now gathered as it
    streams past, not read back from its end.
  - *`ana run` waited for grandchildren.* `sh -c 'sleep 8 & echo started'` took 8 seconds
    after `sh` had exited, and a daemon that never exits would never return. It waits two
    seconds for the output to end, then judges what it has. A command whose exit code is a
    multiple of 256 can no longer read as success, and on Windows a bare `npm`, `mvn` or
    `gradlew` is found as `.cmd` or `.bat`.
  - *A hostile claim id reached an agent raw through the MCP server* (`calibration`,
    `void`, `amend`), though the hooks sanitised it. An id is now checked once, at load: a
    ledger whose ids are not letters, digits, `.`, `_` and `-`, up to 64 characters, is
    refused like one holding a probability of 1.7. Generated ids are six hex digits.
  - `untrusted::line` now also drops variation selectors (U+FE00–FE0F, which carry hidden
    data), the Arabic letter mark, the combining grapheme joiner and the Hangul and
    interlinear fillers, and maps fullwidth `＜` `＞` to the same quotes as `<` `>`.
  - `ana run` is recognised however many flags come before `run`
    (`ana --data x --json run …`), and the hook's "could not grade" line now names the
    engine like every other hook line.
- **A corrupt ledger no longer silences the hooks.** A ledger that could not be read made
  every hook print nothing and exit 0, so a user with a damaged file had hooks that never
  fired and no way to find out why. `session-start` and the checkpoint now say the ledger
  could not be read and that nothing was changed.
- **A newer ledger survives an older save.** Fields `ana` does not recognise, on a claim or at
  the top level of the file, are kept through a load and a save instead of being erased.
  Before, an older `ana` dropped them silently on the next write. Fields nested inside a
  forecast or a resolution are still dropped, and what is kept is not byte-exact: an
  unknown number beyond `f64` precision comes back rounded, and unknown keys are written
  in sorted order. The cost on a 100,000-claim ledger is
  unmeasurable (report 1.21 s before, 1.22 s after).
- **"Not enough data" now says why a resolved call is missing.** The sequential test reads
  claims in due-date order, which is what keeps it valid however often you look, so a call
  joins it once its due date has passed. A person who logged 30 calls and resolved them the
  same week saw "NOT ENOUGH DATA" with 30 resolved and no explanation.
- The README's example dates were already in the past, and the install section never said
  the build needs Rust 1.89.

### Changed

- MCP `list` returns each statement cut to 300 characters, each tag and id cleaned,
  and a top-level `note` saying the text is data. A client that needs a longer
  statement must read the ledger file.
- MCP `list` returns the newest 100 claims unless told otherwise (`limit`, up to 1000),
  and says how many it left out (`total`, `omitted`). It returned every claim before: 3.3 MB
  of context at 10,000.


### Added

- **`ana add --check "<command>"` and `ana run <id> -- <command>`.** The hook grades
  whichever plain test run happens to settle a claim, and the agent chooses that run:
  log "the tests pass", run one narrow test, and the claim is settled by it. A claim can
  now be pinned to a command before the outcome is known. `ana run` runs the command it
  is given (no shell), passes its output through, takes the status from the process it
  started, and grades the claim only if the command matches the pin. A different command
  is refused and not run. `ana resolve` and the MCP `resolve` refuse a pinned claim, the
  hooks leave one alone, and the MCP `predict` tool takes a `check`. The command's own
  exit code is `ana`'s. The pinned text is only compared, never executed, so importing a
  ledger cannot run anything, and the ledger is not locked while the command runs. A
  command ended by a signal, or one that cannot start, is not graded; for a recognised
  test runner the same rules as the hook apply (cargo's 101 needs output showing a failed
  suite, a run that ran no tests is not a pass). New `check` field, absent unless set, so
  existing ledgers are unchanged. See `docs/AGENTS.md`.
- `SECURITY.md`: how to report a vulnerability privately, what is in scope, and the
  limits of what the project guarantees.

### Packaging

- `Cargo.toml` now carries `repository`, `homepage`, `keywords` and `categories`, and an
  allowlist (`include`) of 22 files, so `cargo package` ships the engine and the CLI and
  not the plugin, the launch notes or the test suite. The crate still builds from the
  package alone. A `.gitattributes` keeps shell scripts on Unix line endings, so a Windows
  checkout with `autocrlf` cannot break the hooks.

### Documentation

- The design notes in `CLAUDE.md` described several papers as showing things they do
  not. ReDAct (2604.07036) is small-model-to-large-model deferral on token-level
  uncertainty, not a result about agents that voice doubt and act anyway; Henzi–Ziegel
  (2103.08402) compares two forecasts, while the calibration test is Arnold–Henzi–Ziegel
  (2109.11761); Reflexion (2303.11366) is not about calibration; and the ranking of
  token probability against verbalized confidence is not stable across protocols
  (2605.27752). Each is now described as what it shows. The false-alarm rates under
  peeking are this repo's own measurements and are labelled so, and the decision gate's
  cost result is labelled a simulation under its own assumptions.
- Figures taken from the maintainer's private agent ledger are labelled as such, and
  the README no longer says every figure can be reproduced.
- README: the review found five problems, not three; and the two demo lines that look
  contradictory (no miscalibration found, negative Brier skill) are explained.
- `plugin/README.md`: the hooks do not need `jq` (only `plugin/install.sh` does), and a
  setting, `ANAMNESIS_MIN_N`, that no code reads is gone.

## [0.4.0] — 2026-09-13

The scoring changes in this release are **breaking**: the same ledger will produce
different numbers than 0.3.0 did. In every case the new number is the more
truthful one, and the reason is given below.

### Upgrading from 0.3.0

Each of these went wrong on the machine this release was built on, and each will
go wrong for anyone who upgrades the same way.

- **`cargo install` does not replace an existing binary without `--force`**, and
  it installs into `~/.cargo/bin`, which an older `ana` earlier on `PATH` (in
  `~/.local/bin`, say) silently shadows. After upgrading, check `command -v ana`
  and `ana --version`, not merely that the install succeeded.
- **The 0.3.0 hook scripts computed their own verdict** from `confidence_gap`
  with `jq`, and printed "well-calibrated overall" whenever the gap was small.
  Every field they read is still in 0.4.0's JSON, so they keep working against a
  0.4.0 engine and keep printing wording this release removed — upgrading the
  binary does not change what the hooks say. Re-run `bash plugin/install.sh --yes`
  so the hooks call `ana hook`. The installer recognises existing entries by the
  expanded path of `~/.anamnesis/hooks`; if you registered hooks by hand under
  another path or with a literal `$HOME`, remove those entries first, or each hook
  will fire twice.
- **The installer used to put the old engine back**: it copied whatever `ana`
  came first on `PATH`. It now reuses a `PATH` engine only when its version
  matches the plugin's, and says so when it does not.

Every line a hook writes now starts with `(ana X.Y.Z)`, so whichever engine is
actually running is visible in the session rather than inferred.

### Breaking — scoring

- **The headline score now grades your FIRST forecast, not your last.**
  Scoring the final forecast meant a claim logged at 0.5, updated to 0.99 once the
  answer was obvious, and then resolved YES earned a Brier score of 0.000 — and a
  compliment. Ten such claims scored `Brier 0.000`; they now score `0.250`.
  The final forecast is still shown, labelled "not graded", and `brier_time_avg`
  (Brier weighted by how long each forecast stood, as Metaculus time-averages) is
  reported as a secondary figure.
  JSON: `score_basis` (always `"first"`), `brier_first`, `brier_final`,
  `brier_time_avg`, `late_updates`. `brier` equals `brier_first`.

- **The Brier decomposition is now CORP** (Dimitriadis, Gneiting & Jordan, PNAS
  2021) — isotonic regression via pool-adjacent-violators, instead of grouping by
  exact forecast value. With two-decimal probabilities most exact-value groups
  hold one claim, whose observed frequency is always 0 or 1, so the old
  reliability term reported large calibration error for forecasters who had none:
  simulated at n=200, a *perfectly calibrated* forecaster scored 0.073 where the
  truth is 0.000. CORP scores 0.014. The identity `S = MCB − DSC + UNC` still
  holds exactly, with no bins and no tuning parameter.
  JSON: `mcb`, `dsc`, `unc`, `mcb_null_q95`. `reliability` and `resolution` remain
  as **deprecated aliases** for one release.

- **The calibration error is now printed against a noise floor** — the 95th
  percentile of the same statistic for a calibrated forecaster making exactly your
  calls. Without it, "your calibration error is 0.034" is unreadable.

- **The evidence test mixes betting strategies**, so symmetric overconfidence no
  longer cancels itself out. A forecaster saying 90% when the truth is 65% *and*
  10% when the truth is 35% produced e = 0.087 at n = 1000 — no evidence at all.
  It now produces a number with 65 digits. Simulated power against that pattern at
  n = 100 went from 2% to 100%, with the null false-alarm rate staying inside the
  5% Ville bound (measured 0.0–2.3%).

- **Claims with no `--by` date get a 30-day grace horizon** before they are
  admitted to the evidence sequence (`ANAMNESIS_HORIZON_DAYS`). Without it the
  rule had a cliff: a claim was admitted the day it was written, so one open
  no-deadline claim froze the evidence test from that moment on — log "will we
  hit 10k users by 2028?" in week one and never see a number again.

- **Voiding a claim that has already resolved no longer removes it from the
  evidence sequence.** Void annuls a question, and for every score that is right,
  but dropping an outcome you have already seen retroactively edits a sequence
  whose entire guarantee rests on being fixed in advance — and the direction of
  abuse is self-flattery, since the ones you would void are the ones that went
  badly. Post-resolution voids stay in the sequence and are counted in the report
  (`voided_after_resolution`), so the edit is never silent. Pre-resolution voids
  are excluded as before: they carry no outcome and cannot move the e-value.

- **The evidence test consumes claims in an outcome-independent order** — by
  resolve-by date, or creation date when there is none — and stops at the first
  due-but-ungraded claim. Ordering by resolution time looked chronological but was
  outcome-dependent: YES answers arrive early and NO answers wait for the
  deadline, so a perfectly calibrated forecaster raised a false alarm in 100% of
  simulated runs when the report was re-read as claims resolved. It is now 0%.
  JSON: `evidence_n`, `evidence_blocked_by`, `evidence_waiting`,
  `evidence_blocked_without_deadline`, `eprocess_log`.

- **Per-kind e-values need a multiplicity correction** before they count as a
  finding: searching K subgroups for the worst is K tests, so a row must clear
  `20 × K`. JSON: `kind_alarm_threshold`.

- **The interval headline is now unitless** (`winkler_ratio` = Winkler ÷ width,
  mean and median). The raw mean Winkler score carried the units of whatever was
  being predicted, so one question measured in dollars dominated one measured in
  milliseconds. Raw Winkler is still shown per claim in `show`.

- **The recalibration slope is constrained to be non-negative.** An unconstrained
  fit reaches a negative slope whenever observed frequencies do not rise with the
  forecast — measured on a 15-claim fixture where twelve 0.9s failed and a lone
  0.6 came true, it converged to `b = −0.69`, a map correcting a stated 0.9 to
  *below* a stated 0.5. At that sample size it is noise, and inverting the
  ordering is not a calibration correction. Pinned at zero the map collapses to a
  constant, which is exactly what pool-adjacent-violators does with the same data.

- **The fitted map is now validated before it is used**: it must map `[0,1]` into
  `[0,1]`, be monotone non-decreasing, and agree in direction with the isotonic
  (PAV) fit that CORP already computes. PAV cannot diverge by construction, so it
  is a free oracle. A map failing any of these is replaced by the identity.

### Breaking — the evidence sequence

- **A due-but-ungraded claim is now priced, not blocking.** The sequence used to
  stop at the first gap, which was safe but nearly useless: any prefix rule yields
  about `(1−g)/g` usable claims for an ungraded rate `g`, so a ledger that is 35%
  ungraded got a **two-claim** sequence however much it held. Measured on a real
  426-claim agent ledger: **23 of 309** graded calls counted. Partitioning is not
  a fix — `K` partitions give `K` equally short sequences and a `K`-fold mixture
  penalty that cancels the gain; monthly partitions on that ledger would have
  given ~7, worse than the 23.

  A gap now contributes the smallest factor it could possibly have contributed,
  `min over y in {0,1} of 1 + λ·h(p)·(y − p)`, per mixture component. The same
  ledger now counts **236 of 309**. Validity is unchanged and the argument grows
  by one sentence: the two candidate factors average to exactly `1` under the
  null, so the minimum is `≤ 1` and `≤` the true factor whichever outcome the
  claim would have had — making the wealth a non-negative supermartingale, which
  Ville's inequality also covers.

  Measured at n = 300, alarm `e ≥ 20`, peeking every 5 (`validation/gapfill.py`):
  detection of symmetric overconfidence at 90% grading goes from 0.047 to 1.000,
  and at 65% from 0.000 to 1.000, with the null false-alarm rate never rising
  (gaps only shrink wealth). The cost is real, though: against a *diffuse*
  alternative (per-claim discrepancy ≤ 0.135) detection falls from 0.587 at full
  grading to 0.003 at 65%. Gaps are priced, not forgiven.

  The cost scales with boldness — an ungraded `0.95` costs more than an ungraded
  `0.55` — and `|λ| ≤ 0.9` keeps every factor at or above `0.1`, so a backlog
  costs wealth rather than killing the process. The report now says what the
  backlog is costing instead of only counting it.
  JSON: `evidence_oldest_gap`, `evidence_gap_cost_log`, `evidence_gap_without_deadline`
  replace `evidence_blocked_by`, `evidence_waiting`, `evidence_blocked_without_deadline`.

- **The horizon is per-`kind:` and stored on the claim at creation** (new
  `horizon_days` field), instead of being computed at read time from a global.
  Fixed before the outcome either way, but now auditable from the file and immune
  to a default changing under an existing ledger. The default drops from **30 days
  to 7** (`kind:tests-pass`/`bug-hypothesis` 1 day, `estimate`/`approach`/`compat`
  3), which is safe only because a premature admission is now a small cost rather
  than a frozen test. Measured resolution latency on the agent ledger: median 6.6
  minutes, p90 5 hours, p99 3.3 days — the 30-day horizon was holding 130
  already-resolved claims out of the sequence for nothing.

### Breaking — the verdict

- **One verdict, computed once, for every surface** (`report::verdict`). The plain
  report, the calibration cat, the badge SVG, the HTML card, `--json`, the MCP
  `calibration` tool and the hooks all derive their wording from it.
  Previously each keyed off the *confidence gap*, in which over- and
  under-confidence cancel — so a ledger of 50 calls at 0.9 on coin flips plus 50
  at 0.6 on sure things, with a Brier skill of −0.520, had a gap of −1e-15 and was
  announced as `[DIALED IN] · well calibrated`, badged `Well calibrated`, and
  advised to "keep doing what you're doing".
  JSON: `verdict`, one of `insufficient_data`, `no_evidence_of_miscalibration`,
  `calibrated_but_uninformative`, `overconfident`, `underconfident`,
  `biased_yes`, `biased_no`, `miscalibrated_both_ways`.
- **`calibrated_but_uninformative` now outranks any statement about the level**
  whenever the forecasts sort nothing (`DSC ≈ 0`) and there was more than one
  distinct forecast value to sort by. On the coin-flips ledger the honest finding
  is not that the confidence is too high — it is that the ranking carries no
  information, and advice about shading numbers up or down is premature. Fix the
  ranking first. With a single forecast value, `DSC = 0` is degenerate rather than
  a finding, and the level verdict still applies.
- No verdict at all below 20 graded calls, and never the words "well calibrated"
  below 50.
- The calibration cat's mood now tracks the size of the calibration error against
  its noise floor, not the confidence gap. Its happiest face answers to the same
  evidence bar as its happiest words: no `[DIALED IN]` below 50 graded calls.

### Fixed

- **A hand-edited ledger with impossible numbers was scored instead of refused.**
  A probability of 1.7 or −0.4 loaded without complaint and produced a Brier score
  and a confident `OVERCONFIDENT` verdict. The ledger is now validated on load: a
  probability outside 0..1, or an interval with its low end above its high end or a
  level outside (0,1), is refused with the claim's id, and the file is not modified.

- **An empty ledger file** — `touch ~/.anamnesis.json`, say — failed with "EOF while
  parsing a value". It now reads as an empty ledger, unless a backup of an earlier
  ledger sits beside it, in which case it is refused: the file is then more likely a
  ledger that was emptied, and the next save would copy it over the only good copy.

- **The release smoke job tested nothing the README documents.** It ran
  `cargo install --path .`, which touches neither the published binaries nor the
  installer, so it could pass while every documented install line was broken. It
  now installs the release's own binaries through `install-ana.sh` on Linux and
  macOS, verifies the Windows binary against `sha256.sum`, runs the README's
  prebuilt line exactly as written for final releases, and installs from source at
  the tag. Release candidates are marked as pre-releases, so a `-rc` tag never
  becomes the "latest" that the README's install line fetches.


- **The same breakdown could print twice under two headings.** The descriptive
  by-domain table and the tested breakdown each carried their own rule for "bare
  tag", so a ledger grouped by bare tags printed "By domain" and "By topic" with
  identical rows. A first fix suppressed the table when the chosen namespace was
  *named* `topic`, which missed the same duplication under any other name: `kind:alpha`
  alongside a bare `alpha` still printed "By domain" and "By kind" with the same
  rows. Duplication is a property of the partition, not the label. The selector now
  materialises each candidate grouping once, collapses candidates that induce the
  same partition of the record before choosing, and one selector call feeds the
  table, `K`, the multiplicity-corrected alarm and the hook. `K` is the chosen
  grouping's row count and has no second definition.
  JSON: `by_tag_merged_into_group`.

- **Both launchers ran the first `ana` on `PATH`, not the right one.** The hook
  launcher and the MCP launcher took the first engine they found, so an older
  binary earlier on `PATH` shadowed the vendored one — the agent's session hooks
  ran 0.3.0 wording and its MCP tools had no `update`. Both now run the newest
  engine available; a newer engine always reads an older ledger.

- **`scripts/check-banned-phrases.sh` now covers what ships under `plugin/`**, not
  only `src/`: the 0.3.0 hook scripts are where "well-calibrated overall" actually
  reached users, and the guard's `src/` scope could not have caught them.


- **"No evidence of miscalibration" was rendered as "well calibrated."** At n ≥ 50
  the verdict line read `WELL CALIBRATED`, the badge read `Well calibrated`, the
  plain view said "Your confidence is honest", and the cat showed its happiest
  face — all from a *quiet* e-process, which is absence of evidence. The two
  instruments fail in opposite directions: the e-process is strong on sharp
  patterns and weak on a gentle drift toward 50/50, while MCB against its noise
  floor measures the size of an error but cannot establish that it is real.
  Measured: 10 points overconfident at n = 120 gave MCB 0.019 against a 0.014
  floor with the e-process at 5.4, and every surface called it well calibrated.
  The words are gone from the program; a claim of calibration now answers to both
  checks, and when they disagree the report says so.
  JSON/HTML: the card's `data-severity="well-calibrated"` token is now
  `"no-miscalibration-found"` (no stylesheet keys off it).

- **The calibration error no longer crosses a threshold; it reports a ratio.**
  The noise floor is a 95th percentile, so `mcb > floor` is a fixed-n test at
  α = 0.05 — a calibrated forecaster crosses it one look in twenty (measured
  0.060), and anyone reading the report weekly crosses it within months with near
  certainty. That is the peeking problem in the one instrument with no
  anytime-valid protection. The report now prints `1.35x the 0.014 a perfectly
  calibrated forecaster would score`, and prose is reserved for ratios ≥ 1.5,
  whose null rate measured 0.000 against 0.055 for diffuse and 0.993 for sharp
  miscalibration (`validation/ratio.py`). The cat no longer flickers with it
  either.

- **The noise floor is described as what it is.** The report said
  "the 0.011 a perfectly calibrated forecaster would score"; 0.011 is the *95th
  percentile* of the null, a ceiling only 1 calibrated forecaster in 20 exceeds,
  while the typical one scores 0.70–0.80x it. Describing a ceiling as a normal
  value made every ratio read as less severe than it is — most consequentially in
  the 1.0–1.5 band, where most real miscalibration sits between n = 200 and
  n = 1000. Now: "1.92x the 0.011 that only 1 calibrated forecaster in 20
  exceeds".

- **The breakdown keys off whichever grouping the ledger populates**, not `kind:`
  alone. `kind:` and topic tags are the same feature wearing different names, so
  a human ledger groups by `markets`/`tech` and an agent ledger by
  `tests-pass`/`bug-hypothesis`. Two bars, and a collapsed section says which it
  missed: coverage ≥ 50% (363 of 422 claims on a real ledger carried no `kind:`
  tag) and 2 ≤ K ≤ 12 (`session:` covered that same ledger 100% and split it into
  66 groups — a 66-fold multiplicity penalty; `who:` covered it with K = 1, which
  is not a breakdown). `K` is printed in the header because it sets the
  multiplicity-corrected alarm. The selection rule is deterministic and written
  down — `kind:` first, else highest coverage with ties broken by namespace name
  ascending — so nobody has to wonder whether the grouping showing the best result
  is the one that got picked. Selection depends on tagging, never on outcomes, so
  the evidence guarantee is untouched.
  JSON: `group_by`, `group_coverage`, `group_k` (replacing the implicit `kind:`).

- **`scripts/check-banned-phrases.sh`** fails CI if "well calibrated" becomes
  reachable in non-test code. Finding B arrived three times by three different
  routes — the confidence gap, the verdict state table via a −1e-15 direction, and
  `label()` keying on `n` alone. The phrase is now absent by construction.

- **`scripts/check-test-count.sh`** runs the suite and fails if the number of
  tests that *ran* drops below a pinned floor, wired into CI in place of the bare
  `cargo test --all`. A test in this repo lost its `#[test]` attribute during an
  edit and kept "passing" by not existing — the software version of the ungraded
  claim, missing data read as success.

- **The Python package version was still `0.3.0`** while the crate was `0.4.0`, so
  `maturin build` produced a wheel labelled `anamnesis-0.3.0` carrying 0.4.0
  scoring semantics. PyPI versions cannot be reused, so publishing would have been
  permanent. `scripts/check-versions.sh` now covers `bindings/python/pyproject.toml`
  and `bindings/python/Cargo.toml` as well — it only checked the crate, the plugin
  and the marketplace, which is why the drift reappeared in the one place it was
  not looking.

- **`resolve` reported the score of your LAST forecast, not your first** — on both
  the CLI and the MCP tool. The stored record was always right (`report` grades the
  first forecast), but the number read back at the moment of resolution — the one
  moment you are most likely to believe it — came from `current_prob`. A claim
  logged at 0.6, revised to 0.25 and resolved NO printed `Brier 0.062`; the record
  scores it `0.360`. Invisible until this release because `update` was CLI-only, so
  first and last were almost always the same forecast. Both now grade the first and
  print the revision labelled "shown, not graded".
  JSON: `score_basis`, `final_prob`, `final_brier` on the resolve result.
  Pinned by `tests/hn_scenarios.rs::revising_then_resolving_reports_the_first_forecast_score`.

- **Concurrent writes no longer lose claims.** Every command did load → modify →
  save with no lock, and every writer shared one temp filename. Measured: 40
  parallel `ana add` calls left 7, 10 and 17 claims of 40, and almost none of them
  reported an error. Now 40 of 40, every time. Saves are durable (unique temp file,
  `fsync`, a `.bak` of the last good ledger, directory fsync on Unix).
- **A corrupt ledger is never overwritten.** The error names the file and says the
  ledger was not modified.
- **`ana mcp` no longer depends on the human ledger**, which it does not use, so a
  corrupt `~/.anamnesis.json` cannot stop the agent-facing server from starting.
- **Ledger paths work on Windows.** Both paths read `$HOME` only, so a normal
  Windows setup silently fell back to a ledger in the *current directory* — every
  folder quietly getting its own record. Now `std::env::home_dir()`, and an error
  rather than a cwd fallback when there is no home directory.
- **The report's counts add up.** The header counted binary claims as "resolved"
  and all kinds as "open", printing `35 resolved · 6 open` for a 50-claim ledger.
- **MCP version negotiation.** The server echoed back whatever protocol version
  the client asked for, including `"1999-01-01"`. It now replies with a revision it
  actually supports.
- **The recalibration map could diverge, and correct in the wrong direction.**
  Found while testing the Python binding, not predicted by the audit. Undamped
  Newton overshoots whenever the fit reaches the saturated region — every `mu` is
  ~0 or ~1, so the Hessian weights `mu(1−mu)` vanish while the gradient does not.
  Measured on 200 calls all stated at 0.9 that came true half the time (an agent
  with a narrow confidence vocabulary), it returned `a = 66, b = 146`: a map that
  corrected 0.9 **up to 1.0** for a forecaster who was right half the time, and
  the gate happily applied it. Now damped with a backtracking line search — it
  returns 0.498 against a truth of 0.5 — and a fit that does not converge yields
  the identity map rather than a confidently wrong one.

- **MCP client identity.** Every prediction was tagged `who:claude` regardless of
  which client was connected, quietly corrupting any per-client comparison. The
  tag now comes from the client's own name, overridable with `ANAMNESIS_WHO`, and
  defaults to `who:unknown`.

### Added

- **MCP `update`** — revise an open forecast over the protocol. This verb existed
  only on the CLI, which made the advertised loop (predict → update → resolve →
  calibrate) unreachable for the agent that is the tool's primary user: a real
  ledger of 426 claims logged across three months contained **exactly zero**
  revisions, because there was no way to make one. That measured "agents never
  change their mind" as a fact about the API, not about agents. `ana show` still
  advertises "the palimpsest of your changing mind"; now the agent path can
  actually write one. Shipped only because the headline score grades the *first*
  forecast — exposing `update` while the score read the last one would have handed
  every agent a one-call route to a perfect record.
  Also added as the `/update` plugin command and a section of the calibration
  protocol skill.
- **Python binding: `decide` now returns `map_kind` as a fifth field.** Breaking
  for anyone unpacking the `Decision` tuple positionally by arity; attribute access
  (`d.act`, `d.adjusted_p`) is unaffected.
- **`map_kind` on `decide`** (`identity` | `logistic` | `constant`), in `--json`,
  in the MCP `decide` result, and as a line of prose in the text output when it is
  `constant`. Once the slope collapses to `b = 0`, `--prob 0.99` and `--prob 0.55`
  return the same act, because the stated probability is no longer an input. That
  is correct and looks exactly like a bug, so it now says so: *your stated
  confidence hasn't tracked outcomes over N calls, so the number was replaced with
  your base rate.*
- **The evidence line now carries the size of the backlog and the way out** —
  "evidence uses 22 of 301 graded calls — 152 more are waiting, not lost, behind
  92 due-but-ungraded claim(s) (`ana list --due`)". "22 of 301" on its own reads
  to a stranger as a broken feature rather than as a mechanism with an exit.
  JSON: `evidence_ungraded_due`.
- **`ana demo`** — builds a fictional year of predictions in a temporary
  directory, reports on it, and never touches a real ledger.
- **`ana import <file.csv>`** — bring an existing prediction history in. Columns:
  `statement, prob, created, resolve_by, outcome, resolved_at, tags`.
- **`ana export --anonymize`** — publish the shape of a real record without its
  content: every free-text field removed, ids replaced, dates rounded to the day,
  only whitelisted tag namespaces kept, and all the numbers unchanged. There is
  deliberately no un-anonymized mode.
- **`ana hook <session-start|user-prompt|post-tool|stop>`** — the Claude Code
  hooks moved into the binary. This removes the `jq` dependency and three separate
  copies of the verdict logic, and lets the PostToolUse hook grade
  `kind:tests-pass` claims **from the command's exit status** rather than from the
  agent's account of what happened (`resolved_by: "auto"`).
- **`ana where`** — prints both ledger paths, which environment variables are
  overriding them, the lock and backup paths, and the version. Dispatched before
  any ledger is loaded, so it still answers when the ledger is what is broken.
- **`ana void <id> --reason …`** — annul an ambiguous or unanswerable question. It
  keeps its place in the history and leaves every score. `ana list --void` shows them.
- **`ana amend <id> --statement … --tags …`** — fix a typo or correct tags,
  pre-resolution only, keeping the previous wording. Probabilities and timestamps
  stay immutable.
- **MCP**: `server/discover` (mandatory as of the 2026-07-28 revision),
  `UnsupportedProtocolVersionError` (−32022) with the list of supported versions,
  per-request `_meta` protocol versions, and `void` / `amend` tools. The server is
  dual-era: it answers both `initialize` and the modern stateless requests.
- **`tests/hn_scenarios.rs`** — the hostile-review matrix, one named test per way
  a reader might try to break the tool.
- **`validation/`** — the scripts that produced every measurement quoted above.

### Also

- `plugin/install.sh` is now consensual: it prints the exact JSON it will add to
  `~/.claude/settings.json`, does nothing without `--yes`, has `--uninstall`, and
  warns when the marketplace plugin is also installed (which would fire every hook
  twice).
- `plugin/install-ana.sh` verifies the release `sha256.sum` and **fails closed** —
  no checksum file, or a mismatch, installs nothing.
- The release workflow publishes a unified `sha256.sum`, adds an
  `x86_64-unknown-linux-musl` target for older glibc, and smoke-tests the
  documented install command on Linux, macOS and Windows after tagging.
- CI runs on all three operating systems, checks the MSRV, and fails if the three
  version files disagree or the README's generated examples are stale.

### Notes

- MSRV is now **1.89** (`File::lock` is std from there).
- `predict` over MCP now asks for `by` in its schema: a claim with no date can
  still be scored, but a date is what lets the sequential test order it well.
