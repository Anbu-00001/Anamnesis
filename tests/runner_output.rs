//! What the outcome log reads from a test run's output (`src/seen.rs`), against output that
//! real runners printed over toy projects.
//!
//! `fixtures/runner_output.json` holds the runs. Each says how the run really ended (`ended`,
//! judged by hand from the project and the exit status) and what should be read from the
//! output alone (`seen`). The reading may miss an answer. It may not invent one, and it may
//! not find failures more easily than passes, because a trial counts them.

use anamnesis::seen::{read, Seen};
use std::path::Path;

struct Run {
    name: String,
    cmd: String,
    ended: String,
    out: String,
    seen: Seen,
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
            ended: text(&r["ended"]),
            out: format!("{}\n{}", text(&r["stdout"]), text(&r["stderr"])),
            seen: Seen {
                outcome: word(&r["seen"][0]),
                by: word(&r["seen"][1]),
            },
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
    assert!(runs.len() >= 222, "only {} runs were read", runs.len());
    for r in &runs {
        assert_eq!(read(&r.cmd, &r.out), r.seen, "{}: `{}`", r.name, r.cmd);
    }
}

/// Where the output says something other than what happened, the reader is wrong with it.
/// These are the ones known; a new one has to be named here.
const MISREAD: [&str; 5] = [
    // The test itself printed `test result: FAILED. 0 passed; 3 failed;` under --nocapture.
    "cargo-fake-summary-nocapture",
    // go prints `ok` for a package whose every test was skipped, only listed or filtered out
    // beside `-bench`, exactly as it does for one that passed.
    "go-all-tests-skipped",
    "go-list-dot",
    "go-bench-no-benchmarks",
    // Interrupted after two tests, and pytest's last line says `2 passed`.
    "pytest-keyboard-interrupt",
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
                (format!("{} 2>&1 | tail -{n}", r.cmd), last, false),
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
        ("pytest a; pytest b | head -2", FAIL.to_string(), "fail", "runner"),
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
    ] {
        assert_eq!(outcome(cmd, pass), "pass", "`{cmd}` printed {pass:?}");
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
