//! What the outcome log reads from a test run's output (`src/seen.rs`), against output that
//! real runners printed over toy projects.
//!
//! `fixtures/runner_output.json` holds the runs. Each says how the run really ended (`ended`,
//! judged by hand from the project and the exit status) and what should be read from the
//! output alone (`seen`). The reading may miss an answer. It may not invent one, and it may
//! not find failures more easily than passes, because a trial counts them.

use anamnesis::check::{pin, split_command};
use anamnesis::hook::{answer, judge_run, RunFacts, RunJudgement};
use anamnesis::seen::{read, Seen};
use std::path::Path;

struct Run {
    name: String,
    cmd: String,
    typed: String,
    code: i64,
    ended: String,
    out: String,
    seen: Seen,
    facts: RunFacts,
    graded: String,
    failed: Vec<String>,
}

fn captured() -> Vec<Run> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runner_output.json");
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let text = |v: &serde_json::Value| -> String { v.as_str().unwrap().to_string() };
    let word = |v: &serde_json::Value| -> &'static str { text(v).leak() };
    doc["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| Run {
            name: text(&r["name"]),
            cmd: text(&r["cmd"]),
            typed: text(r.get("typed").unwrap_or(&r["cmd"])),
            code: r["code"].as_i64().unwrap(),
            ended: text(&r["ended"]),
            out: format!("{}\n{}", text(&r["stdout"]), text(&r["stderr"])),
            seen: Seen {
                outcome: word(&r["seen"][0]),
                by: word(&r["seen"][1]),
            },
            // As `ana run` reads them: each stream by itself, then together.
            facts: {
                let mut facts = RunFacts::of(&text(&r["stdout"]));
                facts.merge(&RunFacts::of(&text(&r["stderr"])));
                facts
            },
            graded: text(&r["graded"]),
            failed: serde_json::from_value(r.get("failed").cloned().unwrap_or_default())
                .unwrap_or_default(),
        })
        .collect()
}

fn run_named(name: &str) -> Run {
    captured()
        .into_iter()
        .find(|r| r.name == name)
        .unwrap_or_else(|| panic!("no captured run named {name}"))
}

fn outcome(cmd: &str, out: &str) -> &'static str {
    read(cmd, out).outcome
}

#[test]
fn every_captured_run_is_read_as_recorded() {
    let runs = captured();
    assert!(runs.len() >= 370, "only {} runs were read", runs.len());
    for r in &runs {
        assert_eq!(read(&r.cmd, &r.out), r.seen, "{}: `{}`", r.name, r.cmd);
    }
}

/// Where the output says something other than what happened, the reader is wrong with it.
/// These are the ones known; a new one has to be named here.
const MISREAD: [&str; 9] = [
    // The test itself printed `test result: FAILED. 0 passed; 3 failed;` under --nocapture.
    "cargo-fake-summary-nocapture",
    // go prints `ok` for a package whose every test was skipped, only listed or filtered out
    // beside `-bench`, exactly as it does for one that passed.
    "go-all-tests-skipped",
    "go-list-dot",
    "go-bench-no-benchmarks",
    // `BUILD FAILED`, before any test: a library could not be fetched.
    "gradle-library-not-there",
    // Something outside killed the test, and its runner counts that as one that failed. Not one
    // of the 7,464 recorded commands with a test run in them met this.
    "ctest-test-killed",
    "go-test-killed",
    "jest-worker-killed",
    "node-file-killed",
];

#[test]
fn a_reading_is_what_happened_or_unknown() {
    for r in captured() {
        let right = match read(&r.cmd, &r.out).outcome {
            "unknown" => true,
            said => said == r.ended,
        };
        assert_eq!(
            right,
            !MISREAD.contains(&r.name.as_str()),
            "{} ended {}: `{}`",
            r.name,
            r.ended,
            r.cmd
        );
    }
}

/// Runners that can print something good and then something bad below it: cargo closes each test
/// binary with a line of its own, mocha puts `1 failing` under `1 passing`, and vitest puts
/// `Errors  1 error` under `Tests  1 passed`. `| head -N` can stop between the two, and nothing
/// left on the screen says so.
const HEAD_HIDES: [&str; 4] = [
    "cargo-unit-pass-int-fail",
    "mocha-fail",
    "mocha-two-fail",
    "vitest-error-outside-a-test",
];

/// Two runs behind one command, of which the first failed and was let off. `| tail -N` can leave the
/// second's line alone, and nothing in it says that there was another. Not one of the recorded
/// commands cut a loop of runs short.
const TAIL_HIDES: [&str; 4] = [
    "loop-of-runs-fail",
    "make-s-fail",
    "make-test-two-runs-fail",
    "npm-test-two-runs-fail",
];

/// `| tail -N` and `| head -N` may hide the answer. They may not turn it round.
#[test]
fn cutting_the_output_short_never_turns_a_pass_into_a_failure_or_back() {
    for r in captured() {
        if MISREAD.contains(&r.name.as_str()) || r.cmd.contains('|') || r.ended == "none" {
            continue;
        }
        let lines: Vec<&str> = r.out.trim_end().lines().collect();
        for n in 1..=lines.len() {
            let last = lines[lines.len() - n..].join("\n");
            let first = lines[..n].join("\n");
            for (cmd, out, hides) in [
                (
                    format!("{} 2>&1 | tail -{n}", r.cmd),
                    last,
                    TAIL_HIDES.contains(&r.name.as_str()),
                ),
                (
                    format!("{} 2>&1 | head -{n}", r.cmd),
                    first,
                    HEAD_HIDES.contains(&r.name.as_str()),
                ),
            ] {
                let said = outcome(&cmd, &out);
                assert!(
                    said == "unknown" || said == r.ended || hides && said == "pass",
                    "{} ended {} and `{cmd}` reads {said}:\n{out}",
                    r.name,
                    r.ended
                );
            }
        }
    }
}

/// A filter as it is typed, and whether it lets a line through.
type View = (&'static str, fn(&str) -> bool);

/// What agents put behind a test run to read less of it. The patterns are the ones real
/// transcripts show most.
const VIEWS: [View; 13] = [
    ("grep -E '^# (pass|fail)'", |l| {
        l.starts_with("# pass ") || l.starts_with("# fail ")
    }),
    ("grep -E '^# (tests|pass|fail)'", |l| {
        ["# tests ", "# pass ", "# fail "]
            .iter()
            .any(|p| l.starts_with(p))
    }),
    ("grep -E '^# (pass|fail)|^not ok'", |l| {
        ["# pass ", "# fail ", "not ok"]
            .iter()
            .any(|p| l.starts_with(p))
    }),
    ("grep -E 'ℹ (tests|pass|fail)|✖'", |l| {
        ["ℹ tests ", "ℹ pass ", "ℹ fail ", "✖"]
            .iter()
            .any(|p| l.contains(p))
    }),
    ("grep 'test result'", |l| l.contains("test result")),
    ("grep -E 'test result|FAILED|panicked'", |l| {
        ["test result", "FAILED", "panicked"]
            .iter()
            .any(|p| l.contains(p))
    }),
    ("grep -E 'passed|failed'", |l| {
        l.contains("passed") || l.contains("failed")
    }),
    ("grep -iE 'pass|fail|error'", |l| {
        let l = l.to_lowercase();
        ["pass", "fail", "error"].iter().any(|p| l.contains(p))
    }),
    ("grep -E '^(FAIL|ERROR):|^Ran|^OK|^FAILED'", |l| {
        ["FAIL:", "ERROR:", "Ran", "OK", "FAILED"]
            .iter()
            .any(|p| l.starts_with(p))
    }),
    ("grep -E '^(ok|FAIL|---)'", |l| {
        ["ok", "FAIL", "---"].iter().any(|p| l.starts_with(p))
    }),
    ("grep Tests", |l| l.contains("Tests")),
    ("grep -E 'passing|failing'", |l| {
        l.contains("passing") || l.contains("failing")
    }),
    ("grep BUILD", |l| l.contains("BUILD")),
];

/// Runs in which nothing was tested, or not to the end, and whose totals look like those of a
/// small run once a filter has taken away the line that says so.
const LOOKS_LIKE_A_RUN: [&str; 33] = [
    // node counts a file without tests as one that passed, and names the file above.
    "node-file-without-tests",
    "node-name-pattern-matches-nothing",
    "npm-test-name-zzz-pass",
    "npm-test-name-zzz-fail",
    // `BUILD SUCCESSFUL` without `> Task :test NO-SOURCE`, and the like.
    "gradle-check-no-tests",
    "gradle-dry-run",
    "gradle-m-dry-run",
    "gradle-no-test-sources",
    "gradle-project-not-there",
    "gradle-task-in-project-not-there",
    "gradle-task-name-too-short",
    "gradle-task-not-there",
    "gradle-task-path-too-short",
    "gradle-tests-zzz",
    "ctest-no-tests-error",
    // `error: test failed` without `(signal: 9, SIGKILL: kill)`, `1 passed` without
    // `KeyboardInterrupt`: what cut the run short is on another line.
    "cargo-emulator-missing",
    "cargo-test-killed",
    "cargo-test-stopped-by-HUP",
    "cargo-test-stopped-by-INT",
    "cargo-test-stopped-by-TERM",
    "pytest-interrupted",
    "pytest-keyboard-interrupt",
    // `error: test failed` without what the test binary had to say of its arguments.
    "cargo-json-on-stable",
    "cargo-test-flag-twice",
    "cargo-test-ignored-twice-over",
    "cargo-test-threads-no-number",
    "cargo-test-threads-no-value",
    "cargo-unknown-test-flag",
    "cargo-unknown-test-flag-no-fail-fast",
    // `ERROR: Totals (…_FailedTest…)` and `FAILED (errors=1)` without the line between them, which
    // says that there is no such name.
    "unittest-class-not-there",
    "unittest-class-not-there-guessed",
    "unittest-nosuch-module",
    "unittest-test-not-there",
];

/// Failures whose one line of bad news the filter leaves out.
const FILTER_HIDES: [(&str, &str); 2] = [
    // `# cancelled 1`, under `# fail 0`.
    (
        "node-one-cancelled-beside-passes",
        "grep -E '^# (pass|fail)'",
    ),
    // `Errors  1 error`, under `Test Files  1 passed (1)`.
    ("vitest-error-outside-a-test", "grep -E 'passed|failed'"),
];

/// A filter may hide the answer. Where one turns it round, it is named above.
#[test]
fn no_common_filter_turns_a_reading_round() {
    let mut wrong = Vec::new();
    for r in captured() {
        if MISREAD.contains(&r.name.as_str()) || r.cmd.contains('|') {
            continue;
        }
        let looks = LOOKS_LIKE_A_RUN.contains(&r.name.as_str());
        let mut fooled = false;
        for (filter, shows) in VIEWS {
            let left: Vec<&str> = r.out.lines().filter(|l| shows(l)).collect();
            let cmd = format!("{} 2>&1 | {filter}", r.cmd);
            let said = outcome(&cmd, &left.join("\n"));
            let turned = said != "unknown" && said != r.ended;
            fooled |= turned;
            if !looks && turned != FILTER_HIDES.contains(&(r.name.as_str(), filter)) {
                wrong.push(format!(
                    "{} ended {}, `{filter}` reads {said}: {left:?}",
                    r.name, r.ended
                ));
            }
        }
        if looks && !fooled {
            wrong.push(format!(
                "{} is read right now: take it off the list",
                r.name
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A view that shows a failure has to show a pass as well, or a log of such views would
/// count more failures than there were. Both halves of each pair went through a real pipe.
#[test]
fn a_short_view_shows_both_results_of_a_runner_or_neither() {
    for (pass, fail) in [
        ("cargo-pipe-tail-pass", "cargo-pipe-tail-fail"),
        ("dart-pipe-tail-pass", "dart-pipe-tail-fail"),
        ("gradle-pipe-tail-pass", "gradle-pipe-tail-fail"),
        ("go-pass-pipe-tail3", "go-fail-pipe-tail3"),
        ("make-pass-pipe-tail3", "make-fail-pipe-tail3"),
        ("ctest-pass-pipe-tail3", "ctest-fail-pipe-tail3"),
        ("node-pass-tail3", "node-fail-tail3"),
        ("vitest-pass-tail3", "vitest-fail-tail3"),
        ("jest-pass-tail3", "jest-fail-tail3"),
        ("pytest-pass-pipe-tail1", "pytest-fail-pipe-tail1"),
        ("pytest-pass-pipe-tail3", "pytest-fail-pipe-tail3"),
        // `grep -E "FAILED|ERROR"` shows a failing test's name, and nothing when all passed.
        ("pytest-pass-pipe-grep", "pytest-fail-pipe-grep"),
    ] {
        let said = |name: &str| run_named(name).seen.outcome;
        assert!(
            matches!(
                (said(pass), said(fail)),
                ("pass", "fail") | ("unknown", "unknown")
            ),
            "{pass} reads {}, {fail} reads {}",
            said(pass),
            said(fail)
        );
    }
}

/// vitest adds a line for an error outside any test, and none after a clean pass. Where the line
/// for the files is out of sight, that one alone is no answer.
#[test]
fn an_extra_line_that_only_a_failure_has_is_not_read_by_itself() {
    let below = |name: &str| {
        let r = run_named(name);
        let (_, rest) = r.out.split_once("      Tests  ").unwrap();
        outcome("npx vitest run | tail -5", &format!("      Tests  {rest}"))
    };
    assert_eq!(below("vitest-pass"), "unknown");
    assert_eq!(below("vitest-error-outside-a-test"), "unknown");
}

/// node's `tests 3`, `pass 2`, `fail 0` leave one test unspoken for. It was skipped, or it was
/// cancelled and the run failed, and only the lines below say which.
#[test]
fn node_totals_that_do_not_add_up_are_no_pass() {
    let partial = ("unknown", "partial");
    let pass = ("pass", "runner");
    for (left, want) in [
        ("# tests 3\n# pass 3\n# fail 0", pass),
        ("# tests 3\n# pass 2\n# fail 0", partial),
        ("# tests 3\n# pass 2\n# fail 0\n# skipped 1", pass),
        ("# tests 3\n# pass 2\n# fail 0\n# cancelled 0", pass),
        ("ℹ tests 3\nℹ pass 1\nℹ fail 0\nℹ todo 1", partial),
        // Without the first line there is nothing to add up.
        ("# pass 2\n# fail 0", pass),
        // The first of two runs is short of one, whatever the second says.
        (
            "# tests 3\n# pass 2\n# fail 0\n# tests 5\n# pass 5\n# fail 0",
            partial,
        ),
    ] {
        let said = read("for f in a b; do node --test $f | grep '^#'; done", left);
        assert_eq!((said.outcome, said.by), want, "{left}");
    }
}

/// Two runners that are not installed here, in the words of their own documentation: bun's page
/// (bun.com/docs/test) and Surefire's on running failed tests again, with `TestSetStats` in its
/// source for the line it prints after each class.
#[test]
fn bun_and_maven_are_read_from_their_documented_words() {
    let class = "[INFO] Running com.example.AppTest\n[INFO] Tests run: 3, Failures: 0, Errors: 0, \
                 Skipped: 0, Time elapsed: 0.05 s -- in com.example.AppTest\n[INFO] Results:\n";
    let maven = |last: &str| format!("{class}{last}");
    let bun = |totals: &str| format!("{totals}\nRan 10 tests across 2 files. [50.00ms]");
    for (cmd, out, want, by) in [
        ("bun test", bun(" 2 pass\n 8 fail"), "fail", "runner"),
        ("bun test", bun(" 10 pass\n 0 fail"), "pass", "runner"),
        (
            "bun test",
            bun(" 0 pass\n 10 skip\n 0 fail"),
            "unknown",
            "empty",
        ),
        // A file that throws while it loads is an error of its own.
        (
            "bun test",
            bun(" 9 pass\n 0 fail\n 1 error"),
            "fail",
            "runner",
        ),
        // One word of the three is not a total.
        ("tsc; bun test | head", "1 error".into(), "unknown", "none"),
        (
            "mvn test",
            maven("[INFO] Tests run: 3, Failures: 0, Errors: 0, Skipped: 0"),
            "pass",
            "runner",
        ),
        // The page's own line, and so without the level that Maven puts first.
        (
            "mvn test",
            maven("Tests run: 2, Failures: 0, Errors: 0, Skipped: 0, Flakes: 1"),
            "pass",
            "runner",
        ),
        (
            "mvn test",
            maven("[ERROR] Tests run: 3, Failures: 1, Errors: 0, Skipped: 0"),
            "fail",
            "runner",
        ),
        (
            "mvn test",
            maven("[ERROR] Tests run: 3, Failures: 0, Errors: 2, Skipped: 0"),
            "fail",
            "runner",
        ),
        (
            "mvn test",
            maven("[WARNING] Tests run: 3, Failures: 0, Errors: 0, Skipped: 3"),
            "unknown",
            "empty",
        ),
        // The line after a class is not the last one. The next class may fail.
        ("mvn test | head -3", class.into(), "unknown", "none"),
    ] {
        assert_eq!(
            read(cmd, &out),
            Seen { outcome: want, by },
            "`{cmd}` printed {out:?}"
        );
    }
}

/// cargo has last words for a failure even when its result line is out of sight.
#[test]
fn the_last_lines_of_a_failed_cargo_run_are_enough() {
    for (name, n) in [
        ("cargo-one-fail", 1),
        ("cargo-abort", 4),
        ("cargo-doctest-fail", 1),
        ("cargo-unit-fail-int-pass-no-fail-fast", 2),
    ] {
        let r = run_named(name);
        let lines: Vec<&str> = r.out.trim_end().lines().collect();
        let last = lines[lines.len() - n..].join("\n");
        let cmd = format!("{} 2>&1 | tail -{n}", r.cmd);
        assert_eq!(outcome(&cmd, &last), "fail", "`{cmd}` left {last:?}");
    }
}

#[test]
fn colours_carriage_returns_and_line_numbers_do_not_hide_the_closing_line() {
    for (cmd, out, want) in [
        (
            "pytest -q --color=yes",
            "\u{1b}[31m\u{1b}[1m1 failed\u{1b}[0m, \u{1b}[32m3 passed\u{1b}[0m\u{1b}[31m in 0.12s\u{1b}[0m",
            "fail",
        ),
        (
            "flutter test",
            "00:01 +0: loading a_test.dart\r00:03 +12: All tests passed!",
            "pass",
        ),
        (
            "cargo test 2>&1 | grep -n 'test result'",
            "14:test result: ok. 9 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s",
            "pass",
        ),
        (
            "cargo test 2>&1 | grep 'test result' | cut -d';' -f1,2 | sort | uniq -c",
            "      3 test result: ok. 9 passed; 0 failed",
            "pass",
        ),
    ] {
        assert_eq!(outcome(cmd, out), want, "{cmd}");
    }
}

#[test]
fn text_that_only_resembles_a_closing_line_is_not_read() {
    for (cmd, out) in [
        // A failing test's name. Had it passed, the same view would have shown nothing.
        (
            "pytest -q | grep FAILED",
            "FAILED test_x.py::test_a - assert 1 == 2",
        ),
        ("cargo test | grep FAILED", "test tests::a ... FAILED"),
        ("go test ./... | grep FAIL", "--- FAIL: TestA (0.00s)"),
        // The source of a test about test output, and prose about it.
        (
            "cargo test --no-run; grep -rn result src",
            "src/a.rs:3:    \"test result: FAILED. 1 passed\"",
        ),
        (
            "pytest --co -q; cat notes",
            "Yesterday 1 failed and 3 passed in the morning",
        ),
        (
            "pytest --co -q; git diff --stat",
            " 3 files changed, 2 insertions(+) in 2 files",
        ),
        // A project's own script. Its format belongs to nobody.
        ("npm test", "8 passed, 0 failed"),
        ("make test", "OK\nFAILED (see above)"),
        ("./check.sh && npm test", "FAIL"),
        (
            "mvn test",
            "expected: Tests run: 3, Failures: 1, Errors: 0, Skipped: 0",
        ),
        // No number of seconds, and no number of tests.
        ("pytest", "=== 1 failed, 3 passed in minutes ==="),
        ("pytest", "=== x failed, 3 passed in 0.12s ==="),
    ] {
        assert_eq!(
            read(cmd, out),
            Seen {
                outcome: "unknown",
                by: "none"
            },
            "`{cmd}` printed {out:?}"
        );
    }
}

/// `cargo test; npm test` is two runs. Two different answers are no answer, and one answer
/// is not two.
#[test]
fn several_runs_in_one_command_need_one_answer_between_them() {
    const PASS: &str = "=== 3 passed in 0.10s ===";
    const FAIL: &str = "=== 1 failed, 2 passed in 0.10s ===";
    let both = |a: &str, b: &str| format!("{a}\n{b}");
    for (cmd, out, want, by) in [
        ("pytest a; pytest b", both(PASS, PASS), "pass", "runner"),
        ("pytest a; pytest b", both(FAIL, FAIL), "fail", "runner"),
        ("pytest a; pytest b", both(PASS, FAIL), "unknown", "mixed"),
        // The code was broken on purpose to see the test fail, then restored.
        (
            "pytest a && sed -i s/1/2/ x.py; pytest a; git checkout x.py",
            both(PASS, FAIL),
            "unknown",
            "mixed",
        ),
        // The second run's end was cut off. It may have failed.
        (
            "pytest a; pytest b | head -2",
            PASS.to_string(),
            "unknown",
            "partial",
        ),
        // Or it may have passed, so one failure is no answer for both either.
        (
            "pytest a; pytest b | head -2",
            FAIL.to_string(),
            "unknown",
            "partial",
        ),
        // Unless the second waits for the first to pass: it never ran.
        ("pytest a && pytest b", FAIL.to_string(), "fail", "runner"),
        (
            "pytest a && pytest b | head -2",
            PASS.to_string(),
            "unknown",
            "partial",
        ),
        // A loop runs as often as it likes.
        (
            "for f in a b; do pytest $f; done",
            both(PASS, FAIL),
            "unknown",
            "mixed",
        ),
        (
            "bash -c 'pytest a; pytest b'",
            both(PASS, FAIL),
            "unknown",
            "mixed",
        ),
        // One run of several files, packages or binaries is one run: any failure is its answer.
        (
            "cargo test --no-fail-fast",
            both(
                "test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s",
                "test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s",
            ),
            "fail",
            "runner",
        ),
    ] {
        assert_eq!(
            read(cmd, &out),
            Seen { outcome: want, by },
            "`{cmd}` printed {out:?}"
        );
    }
}

/// `ana run` says a grade in two lines, and in three where it names what failed. That is one answer
/// however many of them are left.
#[test]
fn what_ana_run_says_of_one_run_is_one_answer() {
    let said = [
        "[ab12cd] resolved FALSE.  you said 80%  →  Brier 0.640 on this one",
        "  failed: test_a.py::test_x, test_a.py::test_y and 3 more",
        "  graded from `pytest a` exiting 1, the command you pinned before the outcome. Grading is not up to you; choosing that command was.",
    ];
    let one = "ana run ab12cd -- pytest a 2>&1 | tail -3";
    let two = format!("{one}; ana run ef34ab -- pytest b > b.log");
    for lines in [&said[..], &said[1..], &said[2..], &said[..1], &said[..2]] {
        let out = lines.join("\n");
        let seen = |outcome, by| Seen { outcome, by };
        assert_eq!(read(one, &out), seen("fail", "ana"), "{out}");
        // Of the second run nothing was seen.
        assert_eq!(read(&two, &out), seen("unknown", "partial"), "{out}");
    }

    // Of a claim that the run fails it is how the run went that counts, and not whether the claim
    // came true.
    let graded = "  graded from `pytest a` exiting";
    for (said, code, outcome) in [
        ("TRUE: it was to fail, and it did.", 1, "fail"),
        ("FALSE: it was to fail, and it passed.", 0, "pass"),
    ] {
        let first = format!("[ab12cd] resolved {said}  you said 95%  →  Brier 0.003 on this one");
        let last = format!("{graded} {code}, the command you pinned before the outcome.");
        for out in [first.clone() + "\n" + &last, first, last] {
            assert_eq!(read(one, &out), Seen { outcome, by: "ana" }, "{out}");
        }
    }
}

/// `grep -E 'test result|FAILED' | head -4` over six test binaries, the fifth of which failed.
#[test]
fn a_failed_test_named_beside_a_pass_withholds_the_pass() {
    const OK: &str = "test result: ok. 86 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.14s";
    for (cmd, pass, name) in [
        ("cargo test", OK, "test the_badge_is_plain ... FAILED"),
        ("cargo test", OK, "14:test the_badge_is_plain ... FAILED"),
        (
            "go test ./...",
            "ok  \tpkg/a\t0.003s",
            "--- FAIL: TestDir (0.00s)",
        ),
        (
            "python3 -m unittest",
            "Ran 9 tests in 0.7s\n\nOK",
            "FAIL: test_limits (tests.test_a.Limits.test_limits)",
        ),
        (
            "pytest",
            "9 passed in 0.72s",
            "FAILED test_a.py::test_b - assert 1",
        ),
        // `grep -E '^# (pass|fail)|^not ok'` leaves out `# cancelled 1`.
        ("npm test", "# pass 9\n# fail 0", "not ok 4 - slow.test.js"),
    ] {
        assert_eq!(outcome(cmd, pass), "pass", "`{cmd}` printed {pass:?}");
        // What `ana run` says rests on the exit status, which a printed name does not change.
        let told =
            format!("{name}\n[ab12cd] resolved TRUE.  you said 90%  →  Brier 0.010 on this one");
        assert_eq!(
            read(&format!("ana run ab12cd -- {cmd}"), &told),
            Seen {
                outcome: "pass",
                by: "ana"
            },
            "`{cmd}` printed {told:?}"
        );
        let cut = format!("{pass}\n{name}");
        assert_eq!(
            read(cmd, &cut),
            Seen {
                outcome: "unknown",
                by: "partial"
            },
            "`{cmd}` printed {cut:?}"
        );
    }
}

/// What `ana run` makes of a command: `pass`, `fail`, or `none` when it is not graded.
fn grade(argv: &[String], code: i64, facts: &RunFacts) -> &'static str {
    match judge_run(argv, code, facts) {
        RunJudgement::Passed => "pass",
        RunJudgement::Failed => "fail",
        RunJudgement::NotGraded(_) => "none",
    }
}

/// The words of a captured command as `ana run` would be given them.
fn argv(r: &Run) -> Vec<String> {
    let shells_work = r.typed.contains(['|', ';', '&', '$', '=', '*']);
    if shells_work && !r.typed.starts_with("bash ") {
        ["bash", "-c", &r.typed].map(String::from).to_vec()
    } else {
        split_command(&r.typed).unwrap()
    }
}

fn graded(r: &Run) -> &'static str {
    grade(&argv(r), r.code, &r.facts)
}

/// Where the grade is not what the run deserves. As with the reader, a new one has to be named here,
/// and one that comes right has to go.
const GRADED_WRONG: [&str; 6] = [
    // go says `ok`, as above.
    "go-all-tests-skipped",
    "go-bench-no-benchmarks",
    // The runner counts a killed test as one that failed, as above.
    "ctest-test-killed",
    "go-test-killed",
    "jest-worker-killed",
    "node-file-killed",
];

#[test]
fn every_captured_run_is_graded_as_it_ended() {
    let mut wrong = Vec::new();
    for r in captured() {
        let known = GRADED_WRONG.contains(&r.name.as_str());
        match graded(&r) == r.graded {
            true if known => wrong.push(format!("{} is right now: take it off the list", r.name)),
            false if !known => wrong.push(format!("{}: {}, not {}", r.name, graded(&r), r.graded)),
            _ => {}
        }
    }
    assert!(
        wrong.is_empty(),
        "{} runs:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// Runs that failed without a failed test, each read by hand. "Without the fix the new test fails"
/// is not borne out by them.
const FAILED_WITHOUT_A_TEST: [&str; 38] = [
    // The code does not build.
    "cargo-lib-compile-error",
    "cargo-test-compile-error",
    "dart-compile-error",
    "flutter-compile-error",
    "go-import-missing-package",
    "go-package-does-not-compile",
    "go-test-file-does-not-compile",
    "go-vet-refuses-printf",
    "gradle-compile-error",
    // A file does not load, or a program was never built, by itself or beside tests that pass.
    "ctest-one-program-missing",
    "jest-one-file-does-not-load",
    "jest-syntax-error",
    "node-one-file-does-not-load",
    "node-syntax-error",
    "node-throw-outside-test",
    "pytest-import-missing-name",
    "pytest-one-unimportable-continue",
    "pytest-syntax-error",
    "unittest-one-module-does-not-load",
    "unittest-syntax-error",
    "vitest-one-file-does-not-load",
    "vitest-syntax-error",
    // The same behind a runner that names no such file, behind make and npm, and in a script.
    "unittest-named-module-does-not-parse",
    "make-c-does-not-compile",
    "make-java-does-not-compile",
    "npm-own-check-does-not-parse",
    "node-script-does-not-parse",
    "node-script-imports-what-is-not-there",
    "python-script-does-not-parse",
    "python-script-bad-indent",
    "python-script-imports-what-is-not-there",
    // An error that belongs to no test, a file that ran out of time, a process that died.
    "cargo-abort",
    "jest-worker-killed",
    "node-file-killed",
    "node-one-cancelled-beside-passes",
    "node-one-cancelled-beside-passes-spec",
    "node-test-timeout-100",
    "vitest-error-outside-a-test",
];

/// A test did fail here, and is not read: a claim that it would is left open.
const FAILED_TEST_NOT_READ: [&str; 2] = ["dart-reporter-json-fail", "go-json-with-failure"];

#[test]
fn a_claim_that_a_run_fails_needs_a_test_that_failed() {
    let mut wrong = Vec::new();
    for r in captured() {
        let name = r.name.as_str();
        let unread = FAILED_WITHOUT_A_TEST.contains(&name) || FAILED_TEST_NOT_READ.contains(&name);
        let want = match graded(&r) {
            "pass" => Some(false),
            "fail" if !unread => Some(true),
            _ => None,
        };
        let got = answer(true, &argv(&r), r.code, &r.facts).ok();
        if got != want {
            wrong.push(format!("{name}: {got:?}, not {want:?}"));
        }
        // A claim that it passes is answered as it is graded, whatever failed.
        let passes = answer(false, &argv(&r), r.code, &r.facts).ok();
        let grade = passes.map_or("none", |came_true| if came_true { "pass" } else { "fail" });
        assert_eq!(grade, graded(&r), "{name}");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));

    // What runs no tests fails by its own exit status, also where code does not build. What may run
    // anything does so unless a runner that is known says that it was no test.
    let of = |cmd: &str, code, out: &str| {
        answer(true, &split_command(cmd).unwrap(), code, &RunFacts::of(out)).ok()
    };
    let unbuilt = "error: could not compile `toy` (lib) due to 1 previous error";
    // As `formatDiagnostic` in TypeScript's src/compiler/program.ts writes it, and with colours on.
    let tsc = "src/cart.ts(3,5): error TS2304: Cannot find name 'total'.";
    let tsc_pretty = "src/cart.ts:3:5 - error TS2304: Cannot find name 'total'.";
    let cc = "sums.c:3:37: error: expected ';' before '}' token";
    let thrown = "SyntaxError: Invalid regular expression: /(/: Unterminated group\n    at new RegExp (<anonymous>)";
    let old_node = "SyntaxError: Unexpected token '{'\n    at wrapSafe (internal/modules/cjs/loader.js:1053:16)";
    let dart = "00:00 +1 -1: loading test/broken_test.dart [E]\n00:00 +1 -1: Some tests failed.";
    for (cmd, code, out, want) in [
        ("cargo build", 101, unbuilt, Some(true)),
        ("cargo test", 101, unbuilt, None),
        ("make test", 2, unbuilt, None),
        ("make test", 2, "3 is not 4", Some(true)),
        ("sh -c 'make lint && cargo test'", 101, unbuilt, None),
        ("npm test", 2, tsc, None),
        ("npm test", 1, tsc_pretty, None),
        (
            "make test",
            2,
            "main.cpp:1:10: fatal error: 'sums.h' file not found",
            None,
        ),
        // Of a program that builds or reads code, that is the failure.
        ("tsc --noEmit", 2, tsc, Some(true)),
        ("cc -o sums sums.c", 1, cc, Some(true)),
        // A place in the middle of a line is a check's own report, and so is a number that is none.
        (
            "make test",
            2,
            "FAILED at sums.c:12: error: 3 is not 4",
            Some(true),
        ),
        (
            "make test",
            2,
            "wrong at sums.c:12: error: 3 is not 4",
            Some(true),
        ),
        ("make test", 2, "note: error: 3 is not 4", Some(true)),
        ("make test", 2, "sum 3: error: 3 is not 4", Some(true)),
        ("make test", 2, "sum3: error: 3 is not 4", Some(true)),
        // Python ends with the words, and all of it may come over one pipe.
        ("python3 check.py", 1, "SyntaxError: invalid syntax", None),
        // What a program throws while it runs is a failure of the program.
        ("node check.js", 1, thrown, Some(true)),
        ("node check.js", 1, old_node, None),
        ("npm test", 1, thrown, Some(true)),
        ("node check.js", 1, "3 is not 4", Some(true)),
        ("node check.js", 0, "", Some(false)),
        ("node check.js", 127, "", None),
        (
            "pytest -qq",
            1,
            "FAILED test_a.py::test_x - assert 3 == 4",
            Some(true),
        ),
        ("pytest -qq", 1, "ERROR test_a.py - NameError", None),
        // As the file that does not load was captured, here beside a test that passes.
        ("dart test", 1, dart, None),
    ] {
        assert_eq!(of(cmd, code, out), want, "`{cmd}` printed {out:?}");
    }
}

/// `nice cargo test nosuch` was graded TRUE where `cargo test nosuch` was left open: the rules of
/// a runner looked at the first word alone, and agents wrap most of the runs they pin.
#[test]
fn a_wrapped_run_is_graded_like_the_run_itself() {
    let words = |s: &str| split_command(s).unwrap();
    let mut wrong = Vec::new();
    for r in captured() {
        if r.typed.contains(['|', ';', '&', '$', '=', '*']) {
            continue; // a shell's work, not a program and its arguments
        }
        let mut wrapped: Vec<Vec<String>> = [
            "nice",
            "nice -n 19",
            "nice --adjustment 5",
            "timeout 10m",
            "timeout -k 5 -s KILL 600",
            "timeout --kill-after 5 --signal KILL 600",
            "env -u CI",
            "env -C sub",
            "time -f %e -o times.txt",
            "env CI=1 PYTHONPATH=. nice -n 19",
            "uv run",
        ]
        .iter()
        .map(|w| [words(w), words(&r.typed)].concat())
        .collect();
        for shell in [
            "sh -c",
            "dash -c",
            "zsh -ic",
            "nice bash -lc",
            "bash --norc --noprofile -c",
            "env CI=1 bash -euo pipefail -c",
        ] {
            wrapped.push([words(shell), vec![r.typed.clone()]].concat());
        }
        if let Some(args) = r.typed.strip_prefix("python3 ") {
            wrapped.push(words(&format!("/opt/venv/bin/python3.12 -B {args}")));
        }
        for argv in wrapped {
            let got = grade(&argv, r.code, &r.facts);
            if got != graded(&r) {
                wrong.push(format!("{got}, not {}: {}", graded(&r), argv.join(" ")));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} runs:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// The words of a runner that tested nothing hold whatever ran it. `make test` over an empty suite
/// ends with make's own status, 0 or 2, and was graded TRUE or FALSE by that alone.
#[test]
fn a_run_that_tested_nothing_is_left_open_behind_make_too() {
    // Said in a sentence, where the others have a closing line for it.
    const SENTENCES: [&str; 8] = [
        "ctest-never-configured-empty-folder",
        "dart-no-test-dir",
        "flutter-no-test-files",
        "mocha-no-test-files",
        "npm-test-init-default-script",
        "npm-test-no-test-script",
        "unittest-discover-nothere",
        "vitest-passWithNoTests",
    ];
    let make = |words: &str| split_command(&format!("make {words}")).unwrap();
    let mut seen = 0;
    for r in captured() {
        if r.seen.by == "empty" || SENTENCES.contains(&r.name.as_str()) {
            assert_eq!(r.graded, "none", "{}", r.name);
            let mut facts = r.facts.clone();
            let mut code = 0;
            if r.code != 0 {
                code = 2;
                facts.observe_line(&format!("make: *** [Makefile:2: test] Error {}", r.code));
            }
            for words in ["test", "-s test", "-C unit -j 4 CI=1 test", "lint test"] {
                let got = grade(&make(words), code, &facts);
                assert_eq!(got, "none", "{}, make {words}", r.name);
            }
            seen += 1;
        }
    }
    assert!(seen >= 45, "only {seen} runs");
    let of = |cmd: &str, out: &str| grade(&split_command(cmd).unwrap(), 0, &RunFacts::of(out));
    for cmd in ["mvn test", "./mvnw test", "nice ./mvnw test"] {
        let none = "Tests run: 0, Failures: 0, Errors: 0, Skipped: 0";
        assert_eq!(of(cmd, none), "none", "{cmd}");
    }
    // A script not known here may be pinned to just that: without the data, both are skipped.
    let skipped = "Ran 2 tests in 0.001s\n\nOK (skipped=2)";
    assert_eq!(of("./without-data.sh", skipped), "pass");
    assert_eq!(of("python -m unittest", skipped), "none");
    assert_eq!(of("mocha --grep zzz", "0 passing (2ms)"), "none");
    // Nor does one word of nothing outweigh a test that passed.
    for passed in ["3 passing (4ms)", "ok 1 - adds"] {
        let out = format!("Error: No test files found: \"lib\"\n{passed}");
        assert_eq!(of("make test", &out), "pass", "{passed}");
    }
    // In a script it is known by the run in it.
    let cd = ["bash", "-c", "cd sub && pytest -q"].map(String::from);
    assert_eq!(grade(&cd, 0, &RunFacts::of("2 skipped in 0.01s")), "none");
    let own = ["bash", "-c", "./with.sh && ./without.sh"].map(String::from);
    assert_eq!(grade(&own, 0, &RunFacts::of(skipped)), "pass");
    // `!` turns a failed run into what was asked for.
    for script in ["! pytest -q", "cd sub && ! pytest -q"] {
        let not = ["bash", "-c", script].map(String::from);
        let failed = RunFacts::of("1 failed in 0.01s");
        assert_eq!(grade(&not, 0, &failed), "pass", "{script}");
    }
    // npm says nothing at all where a script is not there, and is told not to mind.
    let quiet = RunFacts::of("");
    assert_eq!(of("npm test --silent", ""), "pass");
    let run = split_command("npm test --if-present").unwrap();
    assert_eq!(grade(&run, 0, &quiet), "none");
    for (out, err) in [("built", ""), ("", "built")] {
        let mut facts = RunFacts::of(out);
        facts.merge(&RunFacts::of(err));
        assert_eq!(grade(&run, 0, &facts), "pass", "{out}|{err}");
    }
}

/// `pytest a; pytest b` in a package's script, or a `-` before a makefile's first recipe, ends well
/// whatever the first run did. A program that runs what the project tells it to can let a failed
/// test off that way. A runner of tests cannot: its own 0 is its word on every test it ran.
#[test]
fn a_failed_test_that_was_let_off_is_no_pass() {
    let counted = run_named("npm-test-two-runs-fail").facts;
    let unloaded = {
        let mut facts = run_named("pytest-syntax-error").facts;
        facts.merge(&run_named("pytest-3pass").facts);
        facts
    };
    let of = |cmd: &str, facts: &RunFacts| grade(&split_command(cmd).unwrap(), 0, facts);
    for (cmd, graded) in [
        ("npm test", "none"),
        ("npm run test:unit", "none"),
        ("pnpm test", "none"),
        ("yarn test", "none"),
        ("bun run test", "none"),
        ("make test", "none"),
        ("nice make check", "none"),
        ("just test", "none"),
        ("tox", "none"),
        ("nox -s unit", "none"),
        ("rake test", "none"),
        ("bundle exec rake", "none"),
        ("mvn test", "none"),
        ("./mvnw test", "none"),
        ("./gradlew test", "none"),
        ("./gradlew check", "none"),
        ("bash -c 'for t in a b; do pytest $t; done'", "none"),
        ("bash -c 't() { pytest $1; }; t a; t b'", "none"),
        // What one of their tests printed is not theirs.
        ("cargo test", "pass"),
        ("pytest -s", "pass"),
        ("npx jest", "pass"),
        ("go test -v ./...", "pass"),
        ("python3 -m unittest", "pass"),
        // These asked for it, or may have.
        ("bash -c '! pytest a && pytest b'", "pass"),
        ("./scripts/fails-without-the-fix.sh", "pass"),
        (
            "bash -c 'for t in a b; do ./fails-without $t; done'",
            "pass",
        ),
    ] {
        for (how, facts) in [("counted", &counted), ("not loaded", &unloaded)] {
            let mut facts = facts.clone();
            facts.observe_line("test result: ok. 1 passed; 0 failed; 0 ignored");
            assert_eq!(of(cmd, &facts), graded, "{cmd}, {how}");
        }
    }
    // Where nothing passed there is nothing to weigh, whoever says 0.
    let failed = run_named("pytest-1fail-3pass").facts;
    for cmd in ["pytest -q", "npm test"] {
        assert_eq!(of(cmd, &failed), "none", "{cmd}");
    }
}

/// A name typed wrong is no failed test. Beside one that did fail, or code that does not load, it
/// is no excuse either.
#[test]
fn a_name_that_is_not_there_excuses_nothing_else() {
    let error = |what: &str, says: &str| format!("ERROR: {what}\n{}\n{says}\n\n", "-".repeat(70));
    let unittest = |errors: &[&String], ran: u64, verdict: &str| {
        let errors: String = errors.iter().map(|e| e.as_str()).collect();
        format!("{errors}Ran {ran} tests in 0.002s\n\nFAILED ({verdict})")
    };
    let asked = error(
        "total (unittest.loader._FailedTest.total)",
        "AttributeError: type object 'Sums' has no attribute 'total'",
    );
    // As Python 3.10 and older have it.
    let module = error(
        "test_total (unittest.loader._FailedTest)",
        "ImportError: Failed to import test module: test_total\nTraceback (most recent call last):\n\
         ModuleNotFoundError: No module named 'sums.tests.test_total'",
    );
    // The same words for what a test did, and a module that is there and wants another one.
    let failed = error(
        "test_adds (test_sums.Sums.test_adds)",
        "Traceback (most recent call last):\n\
         AttributeError: 'Sums' object has no attribute 'total'",
    );
    let unloaded = error(
        "test_report (unittest.loader._FailedTest.test_report)",
        "ImportError: Failed to import test module: test_report\nTraceback (most recent call last):\n\
         ModuleNotFoundError: No module named 'report'",
    );
    let run = split_command("python3 -m unittest test_sums.Sums.total test_sums").unwrap();
    for (out, graded, outcome) in [
        (unittest(&[&asked], 1, "errors=1"), "none", "unknown"),
        (unittest(&[&module], 1, "errors=1"), "none", "unknown"),
        (unittest(&[&asked], 2, "errors=1"), "none", "unknown"),
        (
            unittest(&[&asked, &module], 3, "errors=2, skipped=1"),
            "none",
            "unknown",
        ),
        (unittest(&[&failed], 2, "errors=1"), "fail", "fail"),
        (unittest(&[&asked, &failed], 3, "errors=2"), "fail", "fail"),
        (
            unittest(&[&asked, &unloaded], 3, "errors=2"),
            "fail",
            "fail",
        ),
        (
            unittest(&[&asked], 3, "failures=1, errors=1"),
            "fail",
            "fail",
        ),
        (
            unittest(&[&asked], 2, "errors=1") + "\n1 error in 0.10s",
            "fail",
            "fail",
        ),
    ] {
        assert_eq!(grade(&run, 1, &RunFacts::of(&out)), graded, "{out}");
        assert_eq!(read("python3 -m unittest", &out).outcome, outcome, "{out}");
    }
    // The same for a file of node's: its words are the whole of what it says.
    let run = split_command("npm test").unwrap();
    for (says, graded) in [
        ("Could not find 'handles'", "none"),
        ("Could not find 'handles' in the report", "fail"),
        ("# pass 3\n# fail 1\nCould not find 'handles'", "fail"),
    ] {
        assert_eq!(grade(&run, 1, &RunFacts::of(says)), graded, "{says}");
    }
    // And for a task of gradle's. A compiler fails the build too, with words of its own.
    let run = split_command("./gradlew :app:test").unwrap();
    for (says, graded) in [
        ("Task 'tset' not found in root project 'toy'.", "none"),
        ("Task 'lint' was left out", "fail"),
        ("error: 'Sum' not found in 'Toy'", "fail"),
    ] {
        let out = format!("{says}\n\nBUILD FAILED in 4s");
        assert_eq!(grade(&run, 1, &RunFacts::of(&out)), graded, "{says}");
    }
    // `cargo test | tail` over a pass can end with the doc tests, of which there are none. A test
    // binary that knew no such argument leaves nothing of the kind.
    let refused = run_named("cargo-unknown-test-flag");
    let seen = read(&format!("{} 2>&1 | tail -3", refused.cmd), &refused.out);
    assert_eq!((seen.outcome, seen.by), ("unknown", "empty"));
    // Nor does it speak for another run beside it.
    for (other, outcome) in [("cargo-one-fail", "fail"), ("cargo-pass", "pass")] {
        let both = format!("{}{}", refused.out, run_named(other).out);
        assert_eq!(read("make test", &both).outcome, outcome, "{other}");
    }
}

/// make names the target it left alone, and only one that is named for tests means that none ran.
/// A make inside another speaks for one folder of many.
#[test]
fn make_says_which_target_it_left_alone() {
    for (says, graded) in [
        ("make: 'test' is up to date.", "none"),
        ("make: `test' is up to date.", "none"), // version 3.81
        ("make: Nothing to be done for 'check'.", "none"),
        ("make: Nothing to be done for `check'.", "none"),
        ("make: 'build' is up to date.", "pass"),
        ("make: Nothing to be done for 'all'.", "pass"),
        ("make[1]: Nothing to be done for 'test'.", "pass"),
    ] {
        let run = split_command("make all check test").unwrap();
        assert_eq!(grade(&run, 0, &RunFacts::of(says)), graded, "{says}");
    }
}

/// Flags that keep a runner from running a test, from each runner's own `--help` (Maven's from
/// Surefire's page on skipping tests). Beside each, the same runner with nothing in its way.
#[test]
fn a_command_that_only_lists_or_builds_tests_is_left_open() {
    let exits_well = |cmd: &str| grade(&split_command(cmd).unwrap(), 0, &RunFacts::of(""));
    for (runs, only) in [
        (
            "go test ./... -args -n 4 -c",
            ["go test -c ./...", "go test -n ./..."].as_slice(),
        ),
        (
            "make -j 4 test",
            &[
                "make -n test",
                "make --just-print test",
                "make --recon test",
                "make --dry-run test",
                "make -q test",
                "make --question test",
                "make -t test",
                "make --touch test",
                "make -sn test",
                "make -kqj4 test",
                "make -v test",
            ],
        ),
        // What follows a letter that takes a value is that value.
        (
            "make --quiet -Otarget -Cunit -fnotes.mk -Iinclude -onotes.o -Wnotes.c -Ex=n test",
            &[],
        ),
        ("just test", &["just -n test", "just -V"]),
        (
            "ctest -V -R sums",
            &[
                "ctest -N",
                "ctest --show-only",
                "ctest --show-only=json-v1",
                "ctest --print-labels",
            ],
        ),
        ("npx jest", &["npx jest --listTests", "jest --showConfig"]),
        ("npx mocha", &["npx mocha -V", "mocha -V"]),
        (
            "npx vitest run",
            &[
                "npx vitest list",
                "vitest list",
                "pnpm exec vitest list",
                "npx vitest -v",
                "vitest -v",
            ],
        ),
        (
            "pytest --setup-show",
            &[
                "pytest --collectonly",
                "pytest --co",
                "pytest --setup-only",
                "pytest --setup-plan",
                "pytest --cache-show",
                "pytest -V",
                "python3 -m pytest -V",
            ],
        ),
        (
            "mvn -V test -DskipTests=false",
            &[
                "mvn -v test",
                "mvn test -DskipTests",
                "mvn test -DskipTests=true",
                "./mvnw -Dmaven.test.skip=true test",
            ],
        ),
        (
            "gradle -V test -x lint",
            &[
                "gradle -m test",
                "./gradlew -v test",
                "gradle test -x test",
                "./gradlew test -xtest",
                "gradle test --exclude-task test",
                "gradle test --exclude-task=test",
            ],
        ),
        // A build that leaves the tests out is no test run, and says as much as any build.
        ("gradle build -x test", &[]),
        ("gradle check -x test", &[]),
        ("mvn package -DskipTests", &[]),
    ] {
        assert_eq!(exits_well(runs), "pass", "{runs}");
        for cmd in only {
            assert_eq!(exits_well(cmd), "none", "{cmd}");
        }
    }
}

/// 128 and a signal's number say that something ended the command, and nothing of the claim.
/// `timeout` has a status of its own, 124, which any script may use for something else.
#[test]
fn a_command_stopped_from_outside_is_left_open() {
    let ends = |cmd: &str, code| grade(&split_command(cmd).unwrap(), code, &RunFacts::of(""));
    for code in [129, 130, 137, 143] {
        for cmd in [
            "npm test",
            "make test",
            "./scripts/e2e.sh",
            "sh -c './a && ./b'",
        ] {
            assert_eq!(ends(cmd, code), "none", "{cmd} exited {code}");
        }
    }
    for cmd in ["timeout 600 npm test", "timeout 9 make test", "npm test"] {
        assert_eq!(ends(cmd, 124), "none", "{cmd}");
    }
    // Here the limit is part of what was claimed.
    assert_eq!(ends("timeout 60 ./scripts/e2e.sh", 124), "fail");
    // A crash is the program's own: 128 and SIGABRT, SIGSEGV.
    for code in [134, 139] {
        assert_eq!(ends("./scripts/e2e.sh", code), "fail", "{code}");
    }
    // make has one status for whatever ended a recipe, and says which it was.
    let cmd = ["make", "test"].map(String::from);
    for (how, graded) in [
        ("Hangup", "none"),
        ("Interrupt", "none"),
        ("Killed", "none"),
        ("Terminated", "none"),
        ("Error 124", "none"),
        ("Error 129", "none"),
        ("Error 130", "none"),
        ("Error 137", "none"),
        ("Error 143", "none"),
        ("Error 1", "fail"),
        ("Error 134", "fail"),
    ] {
        for make in ["make", "make[1]"] {
            let says = format!("{make}: *** [Makefile:2: test] {how}");
            assert_eq!(grade(&cmd, 2, &RunFacts::of(&says)), graded, "{says}");
        }
    }
    let other = RunFacts::of("make-docs: *** [Makefile:2: test] Killed");
    assert_eq!(grade(&cmd, 2, &other), "fail");
    // A test that failed before the end still did, and the log says so too.
    let failed = "1 failed, 3 passed in 1.20s\nmake: *** [Makefile:2: test] Killed";
    assert_eq!(grade(&cmd, 137, &RunFacts::of(failed)), "fail");
    let seen = read("make test", failed);
    assert_eq!((seen.outcome, seen.by), ("fail", "runner"));
}

/// A pinned claim is settled by its command and nothing else, so a check whose status says
/// nothing of the tests in it would leave the claim open for good. It is refused while it can
/// still be written another way.
#[test]
fn a_check_that_hides_how_its_test_run_ended_is_refused() {
    let mut scripts = 0;
    for r in captured() {
        if !r.name.starts_with("script-") {
            continue;
        }
        scripts += 1;
        let refused = pin(&r.typed).err();
        assert_eq!(
            refused.is_some(),
            r.graded == "none",
            "{}: {refused:?}",
            r.typed
        );
        if let Some(why) = refused {
            assert!(why.contains("hides"), "{why}");
            assert!(why.contains("let the script join two runs"), "{why}");
        }
    }
    assert_eq!(scripts, 36);
    for (check, last) in [
        ("sh -c 'cargo test | tail -3'", Some("tail")),
        (
            "nice bash -lc 'cd sub && npm test 2>&1 | grep -E \"pass|fail\" | head'",
            Some("head"),
        ),
        ("sh -c 'cargo test |& cat'", Some("cat")),
        ("bash -o pipefail -c 'cargo test |& cat'", None),
        ("sh -c 'cargo test | /usr/bin/tail -3'", Some("tail")),
        ("bash --noprofile -c 'cargo test; ls'", Some("ls")), // no `-e`
        ("sh -c 'pytest -q; git diff --quiet'", None),
        ("sh -c 'pytest -q > f; grep --quiet FAILED f'", None),
        ("sh -c 'make test; cd ..'", Some("cd")),
        ("sh -c 'pytest -q & wait'", Some("wait")),
        ("sh -c 'pytest -q & wait $!'", None),
        ("sh -c 'pytest -q; git status'", Some("git")),
        ("sh -c 'pytest -q; git diff --exit-code'", None),
        ("sh -c 'go test ./... | awk \"{print}\"'", Some("awk")),
        ("sh -c 'go test ./... | awk \"/FAIL/{exit 1}\"'", None),
        ("sh -c 'pytest -q || exit 0'", Some("exit")),
        // What the loop or the `if` around it makes of a run is not known here,
        (
            "sh -c 'for t in a b; do pytest $t; done | tail -1'",
            Some("tail"),
        ),
        ("sh -c 'if pytest -q; then exit 1; fi'", None),
        // `set -e` does not reach into a pipe, nor pipefail past a `;`,
        ("bash -ec 'pytest -q | tail -1'", Some("tail")),
        (
            "bash -o pipefail -c 'pytest -q | tail -1; echo done'",
            Some("echo"),
        ),
        (
            "bash -euo pipefail -c 'pytest -q | tail -1; echo done'",
            None,
        ),
        ("bash -c 'set -o errexit; pytest -q; echo done'", None),
        // and either is lost behind `||`.
        ("bash -euo pipefail -c 'pytest -q || true'", Some("true")),
        // A second run says nothing of how the first one went, unless it waits for it to pass,
        ("sh -c 'cargo test; npm test'", Some("npm")),
        ("sh -c 'cargo test || npm test'", Some("npm")),
        ("sh -c 'cargo test & npm test'", Some("npm")),
        ("sh -c 'cargo test; sh -c \"npm test\"'", Some("sh")),
        ("sh -c 'cd a && cargo test; cd b && npm test'", Some("cd")),
        ("bash -ec 'cargo test; npm test'", None),
        ("sh -c 'cargo test && npm test'", None),
        ("sh -c 'cargo test && npm test | tail -3'", Some("tail")),
        // and before the first there is nothing to hide.
        ("sh -c 'cargo build; npm test'", None),
        ("sh -c 'echo start; npm test && echo done'", None),
        // The last command is all that ran after `&&`, and what came before it was heard.
        ("sh -c 'pytest -q | tail -1 && echo done'", Some("tail")),
        ("sh -c 'cargo build && cargo test && echo done'", None),
        // Nothing here is known to be a test run, so the script is its author's business.
        ("sh -c './check | tail -1'", None),
    ] {
        match (pin(check), last) {
            (Ok(_), None) => {}
            (Err(why), Some(last)) => assert!(why.contains(&format!("`{last}`")), "{why}"),
            (got, _) => panic!("{check}: {got:?}"),
        }
    }
}

/// Below mocha's `2 failing` stand its titles, and what another program prints after them is its own.
/// Everything after such a line was taken for more of them, and the names were lost.
#[test]
fn the_names_after_a_list_are_read_as_they_are_elsewhere() {
    let names = |out: &str| RunFacts::of(out).failed_tests().map(|f| f.to_string());
    let mocha = run_named("mocha-two-fail");
    let both = format!("{}\n{}", mocha.out, run_named("pytest-1fail-3pass").out);
    let told = names(&both).unwrap();
    for name in mocha
        .failed
        .iter()
        .chain(["test_mixed.py::test_bad".to_string()].iter())
    {
        assert!(told.contains(name.as_str()), "{name}: {told}");
    }
    let summary = "2 failing\nFAILED test_a.py::test_x - assert 3 == 4";
    assert_eq!(names(summary).as_deref(), Some("test_a.py::test_x"));
    // A title without an end is none, however long it goes on and whatever ends in a colon after it.
    for between in ["\n".to_string(), "ab cd\n".repeat(300)] {
        let late = format!("1 failing\n  1) Array\n{between}  as follows:\n");
        assert_eq!(names(&late), None, "{} bytes", between.len());
    }
    let endless = format!("1 failing\n  1) Array\n{}", "ab cd\n".repeat(200_000));
    let t = std::time::Instant::now();
    assert_eq!(names(&endless), None);
    assert!(t.elapsed().as_secs() < 20, "{:?}", t.elapsed());

    // How many failed is no name for what did.
    for count in [
        "FAILED: 2 of 5 tests",
        "FAILED 3 tests",
        "FAIL 1/4 checks",
        "✗ 12 failures",
    ] {
        assert_eq!(
            names(&format!("{count}\n1 failed in 0.01s")),
            None,
            "{count}"
        );
    }
    for named in ["FAIL 2 apples cost 1 euro", "✗ 3 of a kind beats two pairs"] {
        let name = named.split_once(' ').unwrap().1;
        assert_eq!(names(named).as_deref(), Some(name));
    }
}

/// A script that does more than run one command exits as its author arranged, so a runner named in
/// it lends it no rules. pytest's own 1 is a failed suite only where its words say so.
#[test]
fn a_compound_script_is_graded_by_its_own_status() {
    let grade = |shell: &str, script: &str| {
        let argv = [shell, "-c", script].map(String::from);
        judge_run(&argv, 1, &RunFacts::of(""))
    };
    for shell in ["sh", "bash", "dash", "zsh"] {
        let one = grade(shell, "nice -n 19 pytest -q");
        assert!(
            matches!(one, RunJudgement::NotGraded(_)),
            "{shell}: {one:?}"
        );
        for script in [
            "pytest -q; ./check",
            "pytest -q && ./check",
            "pytest -q | ./check",
            "pytest -q $WHICH",
            "pytest -q `cat which`",
            "pytest -q < answers",
            "pytest -q > log",
        ] {
            assert_eq!(
                grade(shell, script),
                RunJudgement::Failed,
                "{shell}: {script}"
            );
        }
    }
}

/// bun and Maven again, now with an exit status beside their words.
#[test]
fn bun_and_maven_are_graded_by_their_documented_words() {
    let bun = |totals: &str| format!("{totals}\nRan 10 tests across 2 files. [50.00ms]");
    const WANTS: &str = "ENOENT: no such file or directory, open 'out/report.csv'\n";
    const CLASS: &str = "Tests run: 3, Failures: 0, Errors: 0, Skipped: 0, Time elapsed: 0.05 s";
    let class = |numbers: &str, mark: &str| {
        format!("[ERROR] Tests run: 3, {numbers}, Skipped: 0, Time elapsed: 0.05 s <<< {mark}!")
    };
    for (cmd, code, out, want) in [
        ("bun test", 0, bun(" 10 pass\n 0 fail"), "pass"),
        ("bun test", 1, bun(" 2 pass\n 8 fail"), "fail"),
        // A failed test may say that a file is missing. A file that did not load may not count.
        (
            "bun test",
            1,
            bun(&format!("{WANTS} 0 pass\n 1 fail")),
            "fail",
        ),
        (
            "bun test",
            1,
            bun(&format!("{WANTS} 0 pass\n 1 fail\n 1 error")),
            "none",
        ),
        (
            "bun test",
            1,
            bun(&format!("{WANTS} 9 pass\n 1 fail\n 1 error")),
            "fail",
        ),
        (
            "mvn test",
            0,
            format!("[INFO] {CLASS}\n[INFO] BUILD SUCCESS"),
            "pass",
        ),
        // The tests passed and a later step of the build did not. `3, Failures: 0` is no failure.
        (
            "mvn test",
            1,
            format!("[INFO] {CLASS}\n[INFO] BUILD FAILURE"),
            "none",
        ),
        // The totals are out of sight, and the line of a class says enough.
        (
            "mvn test",
            1,
            class("Failures: 1, Errors: 0", "FAILURE"),
            "fail",
        ),
        (
            "mvn test",
            1,
            class("Failures: 0, Errors: 1", "ERROR"),
            "fail",
        ),
    ] {
        let argv = split_command(cmd).unwrap();
        assert_eq!(
            grade(&argv, code, &RunFacts::of(&out)),
            want,
            "`{cmd}`: {out}"
        );
    }
}

/// The record keeps what failed by the names the runner gave it: one for a test and none for the
/// suites around it. Where the output names nothing, neither does the record.
#[test]
fn what_failed_is_named_as_the_captured_output_names_it() {
    let mut named = 0;
    for r in captured() {
        let kept = r.facts.failed_tests().unwrap_or_default();
        if r.ended == "fail" {
            let first: Vec<_> = r.failed.iter().take(3).cloned().collect();
            assert_eq!(kept.names, first, "{}: `{}`", r.name, r.cmd);
            assert_eq!(kept.more, r.failed.len() - first.len(), "{}", r.name);
            named += usize::from(!kept.names.is_empty());
        } else if r.ended == "pass" {
            assert_eq!(kept.names, [""; 0], "{} passed: `{}`", r.name, r.cmd);
        }
    }
    assert!(named >= 128, "only {named} failed runs were named");
}
