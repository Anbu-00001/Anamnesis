//! What a test run's printed output says happened: one field of the outcome log, never a grade.
//!
//! A grade needs an exit status that nothing could have swallowed, so the grader refuses a run
//! that is piped or chained, and a run through `ana run` settles its own claim. Agents write
//! nearly every run one of those ways: replayed over months of real calls, the log's `graded`
//! field said pass or fail for none of 4,366 runs. The weekly trial (MEASUREMENT.md, addendum
//! 4) needs to know how a run ended, whichever way it was typed.
//!
//! So this reads the line a runner prints when it is done (`test result: ok. 12 passed`,
//! `1 failed, 3 passed in 0.12s`), and reads it the same way for a bare run, a piped one and
//! one through `ana run`. Two rules keep it from inventing an answer:
//!
//! - Only the line that ends a run counts, the one place where a pass and a failure are
//!   equally easy to see. `FAILED test_x.py::test_a` does not count: had that test passed, the
//!   same command would have shown nothing, and a log that sees failures more easily than
//!   passes is biased, not merely incomplete.
//! - What cannot be read is `unknown`, with the reason beside it.
//!
//! It is weaker evidence than an exit status, since a program can print any line it likes, so
//! nothing that settles a claim may use it. The formats are the runners' own, each captured
//! from a toy project (`tests/fixtures/runner_output.json`).

use crate::pin;

/// How the run went as far as its output shows, and what that rests on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    /// `pass`, `fail` or `unknown`.
    pub outcome: &'static str,
    /// For a pass or a fail: `runner`, its own closing line, or `ana`, when only what `ana run`
    /// prints about the grade was visible. For an unknown: `none`, no closing line; `empty`,
    /// the runner says it tested nothing; `mixed`, several runs that ended differently; or
    /// `partial`, an answer beside something that may contradict it: another run whose end is
    /// not shown, or under a pass a failed test, or tests that no total accounts for.
    pub by: &'static str,
}

/// What one closing line says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    Pass,
    Fail,
    /// The runner finished without testing anything.
    Empty,
}

/// Read what `out`, the output of `cmd`, says about the test run or runs it made.
pub fn read(cmd: &str, out: &str) -> Seen {
    let mut r = Reader {
        unittest: cmd.contains("unittest") || cmd.contains("manage.py test"),
        go: cmd.contains("go test"),
        ..Reader::default()
    };
    for line in out.split(['\n', '\r']) {
        r.line(&plain(line));
    }
    r.add_up();
    let seen = |outcome, by| Seen { outcome, by };
    let runs = pin::runs_in(cmd);
    let several = runs.all > 1 || runs.more;
    // `cargo test | tail -3` over a passing suite leaves only the doc tests' `0 passed`, and
    // over a failing one its failure. Cargo gets to the doc tests only if all else passed.
    if r.cargo_empty && cmd.contains("tail") && r.runner.iter().all(|m| *m == Mark::Empty) {
        r.runner.push(Mark::Pass);
    }
    // This says the run failed, unless what failed was only a runner that found no tests.
    if r.stopped && (r.runner.is_empty() || r.runner.iter().any(|m| *m != Mark::Empty)) {
        r.runner.push(Mark::Fail);
    }
    // One run's own lines come first. `ana run` reports the same run again from its exit
    // status, and that report stands in where the runner's lines were cut off.
    let (marks, by) = if r.runner.is_empty() {
        (r.ana.clone(), "ana")
    } else if several {
        ([r.runner.as_slice(), r.ana.as_slice()].concat(), "runner")
    } else {
        (r.runner.clone(), "runner")
    };
    match (marks.contains(&Mark::Fail), marks.contains(&Mark::Pass)) {
        (true, true) if several => seen("unknown", "mixed"),
        // Behind `&&` the next run never starts, so its missing end says nothing.
        (true, false) if marks.len() < runs.sure => seen("unknown", "partial"),
        (true, _) => seen("fail", by),
        (false, true) if marks.len() < runs.all => seen("unknown", "partial"),
        (false, true) if by == "runner" && (r.named || r.missing) => seen("unknown", "partial"),
        (false, true) => seen("pass", by),
        // Cargo prints this in place of a result line when the tests do not build.
        (false, false) if r.unbuilt => seen("fail", "runner"),
        (false, false) if marks.is_empty() => seen("unknown", "none"),
        (false, false) => seen("unknown", "empty"),
    }
}

/// `line` without terminal colour codes, which sit inside the very words read here
/// (`\x1b[31m1 failed\x1b[0m`).
pub(crate) fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
        } else if chars.next() == Some('[') {
            // A control sequence ends at its first byte in this range (ECMA-48, 5.4).
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        }
    }
    out
}

/// The closing lines seen so far, with the little that a closing block of several lines needs.
#[derive(Default)]
struct Reader {
    runner: Vec<Mark>,
    ana: Vec<Mark>,
    /// The command names unittest, so an `OK` on a line of its own is its verdict.
    unittest: bool,
    /// The run is go's, so a `FAIL` on a line of its own is its last word on all packages.
    go: bool,
    /// unittest's `Ran N tests in`, waiting for the `OK` or `FAILED` two lines below it.
    ran: Option<u64>,
    /// Files that node counts as one passing test each, because no test in them ran. One with
    /// results indented under it (`nested`) did run some.
    files: u64,
    nested: bool,
    /// node's `pass N` came to nothing but such files, so its `fail 0` is no pass.
    none_passed: bool,
    /// How many of node's `tests N` its other totals have not accounted for yet, and whether a
    /// run ended with some left ([`Reader::add_up`]).
    left: Option<u64>,
    missing: bool,
    /// Gradle's test tasks: whether one ran, and whether one had nothing to run.
    task_ran: bool,
    task_empty: bool,
    /// The line before was `ana run`'s verdict, and its next line repeats it.
    told: bool,
    /// Cargo's `could not compile`, and its `ok. 0 passed`.
    unbuilt: bool,
    cargo_empty: bool,
    /// The last words of make or ctest after a failure ([`stopped`]).
    stopped: bool,
    /// A test that failed was named ([`names_a_failure`]).
    named: bool,
}

impl Reader {
    fn line(&mut self, raw: &str) {
        let l = raw.trim();
        if ["ok ", "not ok ", "✔ "].iter().any(|p| l.starts_with(p)) {
            if raw.starts_with(' ') {
                self.nested = true;
            } else if !std::mem::take(&mut self.nested) && is_file_pass(l) {
                self.files += 1;
            }
        }
        if l.is_empty() || self.closes(l) {
            return;
        }
        // `grep -n` and `uniq -c` put a number before the line.
        let rest = l.trim_start_matches(|c: char| c.is_ascii_digit());
        if rest.len() < l.len() {
            if let Some(rest) = rest.strip_prefix([':', ' ']) {
                self.closes(rest.trim_start());
            }
        }
    }

    /// Whether `l` is a closing line, or a part of one. It is noted if so.
    fn closes(&mut self, l: &str) -> bool {
        if l.starts_with("error: could not compile `") {
            self.unbuilt = true;
            return true;
        }
        if stopped(l) {
            self.stopped = true;
            return true;
        }
        if names_a_failure(l) {
            self.named = true;
            return true;
        }
        if let Some(m) = cargo(l) {
            self.cargo_empty |= m == Mark::Empty;
            self.runner.push(m);
            return true;
        }
        if let Some(m) = go(l) {
            self.go = true;
            self.runner.push(m);
            return true;
        }
        if l == "FAIL" && self.go {
            self.runner.push(Mark::Fail);
            return true;
        }
        // vitest's line for an error thrown outside any test, which fails a run whose files all
        // passed. After a pass there is no such line, so without the files' own it is not read.
        if l.strip_prefix("Errors ").and_then(counted).is_some() && !self.runner.is_empty() {
            self.runner.push(Mark::Fail);
            return true;
        }
        let one_line = [pytest, jest, vitest, dart, ctest];
        if let Some(m) = one_line.iter().find_map(|read| read(l)) {
            self.runner.push(m);
            return true;
        }
        self.unittest(l) || self.node(l) || self.mocha(l) || self.gradle(l) || self.ana_run(l)
    }

    /// `Ran 3 tests in 0.001s`, a blank line, then `OK`, `OK (skipped=1)`, `FAILED (failures=1)`
    /// or `NO TESTS RAN`.
    fn unittest(&mut self, l: &str) -> bool {
        if let Some(n) = l
            .strip_prefix("Ran ")
            .and_then(counted)
            .filter(|(_, r)| r.starts_with("test in ") || r.starts_with("tests in "))
        {
            self.ran = Some(n.0);
            return true;
        }
        // Django prints more below the verdict, so `| tail -5` can show the verdict alone.
        let Some(ran) = self.ran.or(self.unittest.then_some(u64::MAX)) else {
            return false;
        };
        let m = if l == "OK" || l.starts_with("OK (") {
            let skipped = l.split_once("skipped=").map_or("0", |(_, r)| r);
            let skipped = skipped.split([',', ')']).next().unwrap_or("0");
            match skipped.parse::<u64>() {
                Ok(n) if n >= ran => Mark::Empty,
                _ if ran == 0 => Mark::Empty,
                _ => Mark::Pass,
            }
        } else if l.starts_with("FAILED (") {
            Mark::Fail
        } else if l == "NO TESTS RAN" {
            Mark::Empty
        } else {
            return false;
        };
        self.ran = None;
        self.runner.push(m);
        true
    }

    /// `node --test`'s totals, `# pass 3` in TAP and `ℹ pass 3` in the spec reporter, one word
    /// a line: tests, suites, pass, fail, cancelled, skipped, todo. A test that timed out is
    /// counted as cancelled and not as failed, and the process still exits 1, so `tests 3`,
    /// `pass 2`, `fail 0` without a word on the third is not yet a pass. A file in which no test
    /// ran, for want of one or because none matched a filter, is itself a passing test.
    fn node(&mut self, l: &str) -> bool {
        let Some((word, n)) = l
            .strip_prefix("# ")
            .or_else(|| l.strip_prefix("ℹ "))
            .and_then(|r| r.split_once(' '))
            .and_then(|(w, n)| Some((w, n.parse::<u64>().ok()?)))
        else {
            return false;
        };
        match word {
            "tests" => {
                self.add_up();
                self.left = Some(n);
                self.none_passed = n == 0;
            }
            "pass" => self.none_passed = n <= std::mem::take(&mut self.files),
            "fail" => self.runner.push(match n {
                0 if self.none_passed => Mark::Empty,
                0 => Mark::Pass,
                _ => Mark::Fail,
            }),
            "cancelled" => {
                self.left = None; // what is left now was skipped or is a todo
                if n > 0 {
                    self.runner.pop();
                    self.runner.push(Mark::Fail);
                }
            }
            "suites" | "skipped" | "todo" => {}
            _ => return false,
        }
        if matches!(word, "pass" | "fail" | "skipped" | "todo") {
            self.left = self.left.map(|left| left.saturating_sub(n));
        }
        true
    }

    /// The end of one run's totals, where nothing may be left over.
    fn add_up(&mut self) {
        self.missing |= self.left.take().is_some_and(|left| left > 0);
    }

    /// `3 passing (5ms)`, then `1 failing` on a line of its own only if one did.
    fn mocha(&mut self, l: &str) -> bool {
        match counted(l) {
            Some((n, w)) if w == "passing" || w.starts_with("passing (") => {
                self.runner
                    .push(if n > 0 { Mark::Pass } else { Mark::Empty });
            }
            Some((n, "failing")) if n > 0 => {
                self.runner.pop();
                self.runner.push(Mark::Fail);
            }
            _ => return false,
        }
        true
    }

    /// `BUILD SUCCESSFUL in 3s` or `BUILD FAILED in 1m 2s`, after a line for each task. A test
    /// task without tests is `NO-SOURCE`, a filter that matches none fails the build, and a dry
    /// run lists every task as `:test SKIPPED` and succeeds.
    fn gradle(&mut self, l: &str) -> bool {
        if let Some((task, how)) = l
            .strip_prefix("> Task :")
            .or_else(|| l.strip_prefix(':').filter(|r| r.ends_with(" SKIPPED")))
            .map(|r| r.split_once(' ').unwrap_or((r, "")))
        {
            let name = task.rsplit(':').next().unwrap_or(task);
            if name.starts_with("test") && name != "testClasses" {
                let empty = matches!(how, "NO-SOURCE" | "SKIPPED");
                self.task_empty |= empty;
                self.task_ran |= !empty;
            }
            return true;
        }
        if l.starts_with("> No tests found for given includes") {
            (self.task_ran, self.task_empty) = (false, true);
            return true;
        }
        let m = if self.task_empty && !self.task_ran && l.starts_with("BUILD ") {
            Mark::Empty
        } else if l.starts_with("BUILD SUCCESSFUL in ") {
            Mark::Pass
        } else if l.starts_with("BUILD FAILED in ") {
            Mark::Fail
        } else {
            return false;
        };
        (self.task_ran, self.task_empty) = (false, false);
        self.runner.push(m);
        true
    }

    /// `ana run`'s two lines: `[ab12cd] resolved TRUE.  you said 90%  →  …`, then ``  graded
    /// from `cargo test` exiting 0, …``, which is all that `| tail -1` leaves of them.
    fn ana_run(&mut self, l: &str) -> bool {
        let mark = |pass| if pass { Mark::Pass } else { Mark::Fail };
        if let Some((_, rest)) = l
            .strip_prefix('[')
            .and_then(|r| r.split_once("] resolved "))
            .filter(|(id, _)| !id.contains(' '))
        {
            let pass = rest.starts_with("TRUE.  you said ");
            if !pass && !rest.starts_with("FALSE.  you said ") {
                return false;
            }
            self.ana.push(mark(pass));
            self.told = true;
            return true;
        }
        let told = std::mem::take(&mut self.told);
        let Some(code) = l
            .strip_prefix("graded from `")
            .and_then(|r| r.rsplit_once("` exiting "))
            .and_then(|(_, r)| r.split(',').next()?.parse::<i64>().ok())
        else {
            return false;
        };
        if !told {
            self.ana.push(mark(code == 0));
        }
        true
    }
}

/// `3 passed` as its number and what follows it.
fn counted(part: &str) -> Option<(u64, &str)> {
    let (n, word) = part.trim().split_once(' ')?;
    Some((n.parse().ok()?, word.trim_start()))
}

/// The mark for a list of `N word` parts, or `None` if a part is not one or no word is known.
fn tally<'a>(parts: impl Iterator<Item = &'a str>) -> Option<Mark> {
    let (mut known, mut good, mut bad) = (false, false, false);
    for part in parts {
        let (n, word) = counted(part)?;
        match word {
            "failed" | "error" | "errors" => {
                known = true;
                bad |= n > 0;
            }
            "passed" | "xfailed" | "xpassed" | "subtests passed" => {
                known = true;
                good |= n > 0;
            }
            "skipped" | "deselected" | "todo" | "test collected" | "tests collected" => {
                known = true;
            }
            _ => {}
        }
    }
    known.then_some(match (bad, good) {
        (true, _) => Mark::Fail,
        (false, true) => Mark::Pass,
        (false, false) => Mark::Empty,
    })
}

/// `test result: ok. 3 passed; 0 failed; …`, one line a test binary, and cargo's own last words
/// when a binary failed or died without a result line.
fn cargo(l: &str) -> Option<Mark> {
    if let Some(rest) = l.strip_prefix("test result: ") {
        let (word, counts) = rest.split_once(". ")?;
        let (passed, _) = counted(counts.split(';').next()?)?;
        return match (word, passed) {
            ("FAILED", _) => Some(Mark::Fail),
            ("ok", 0) => Some(Mark::Empty),
            ("ok", _) => Some(Mark::Pass),
            _ => None,
        };
    }
    let rest = l.strip_prefix("error: ")?;
    (rest.starts_with("test failed, to rerun pass")
        || rest.starts_with("doctest failed, to rerun pass")
        || rest.ends_with(" target failed:")
        || rest.ends_with(" targets failed:"))
    .then_some(Mark::Fail)
}

/// `=== 1 failed, 3 passed in 0.12s ===`; `-q` prints it without the rule, and a run of a
/// minute or more adds `(0:01:15)`.
fn pytest(l: &str) -> Option<Mark> {
    let (left, right) = l.trim_matches(['=', ' ']).rsplit_once(" in ")?;
    let secs = right.split(' ').next()?.strip_suffix('s')?;
    secs.parse::<f64>().ok()?;
    if left == "no tests ran" || left.starts_with("no tests collected") {
        return Some(Mark::Empty);
    }
    tally(left.split(", "))
}

/// `ok  \tpkg\t0.003s`, `FAIL\tpkg\t0.003s`, `FAIL\tpkg [build failed]`, `?   \tpkg\t[no test
/// files]`: tabs, one line a package. After the last package comes a bare `FAIL` if any failed.
fn go(l: &str) -> Option<Mark> {
    let mut cols = l.split('\t');
    let word = cols.next()?.trim_end();
    let pkg = cols.next()?;
    let rest = cols.next().unwrap_or("");
    match word {
        "FAIL" if !pkg.is_empty() => Some(Mark::Fail),
        "?" if rest == "[no test files]" => Some(Mark::Empty),
        "ok" if rest.contains("[no tests to run]") => Some(Mark::Empty),
        "ok" => (rest.starts_with("(cached)") || rest.starts_with(|c: char| c.is_ascii_digit()))
            .then_some(Mark::Pass),
        _ => None,
    }
}

/// `Test Suites: 1 failed, 1 passed, 2 total`, one suite a file. The line below it, `Tests: 2
/// passed, 2 total`, says nothing about a file that did not load, so it is not read by itself.
fn jest(l: &str) -> Option<Mark> {
    let rest = l.strip_prefix("Test Suites:")?.trim();
    match rest.strip_suffix(" total")?.rsplit_once(", ") {
        Some((parts, _)) => tally(parts.split(", ")),
        None => Some(Mark::Empty),
    }
}

/// `Test Files  1 failed | 1 passed (2)`. As with jest, `Tests  2 passed (2)` below it is silent
/// on a file that did not load.
fn vitest(l: &str) -> Option<Mark> {
    let rest = l.strip_prefix("Test Files ")?.trim();
    let (parts, total) = rest.strip_suffix(')')?.rsplit_once(" (")?;
    total.parse::<u64>().ok()?;
    tally(parts.split(" | "))
}

/// `00:03 +12: All tests passed!`, `00:03 +12 -1: Some tests failed.`; dart and flutter. Dart
/// prints its advice about stack traces below a failure and nothing below a pass, so in
/// `| tail -3` that advice is where the pass would have been.
fn dart(l: &str) -> Option<Mark> {
    if l.starts_with("Consider enabling the flag chain-stack-traces ") {
        return Some(Mark::Fail);
    }
    let (clock, text) = l.split_once(": ")?;
    let (time, counts) = clock.split_once(' ')?;
    let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    let (min, sec) = time.split_once(':')?;
    let count = |c: &str| c.strip_prefix(['+', '-', '~']).is_some_and(digits);
    if !digits(min) || !digits(sec) || !counts.split(' ').all(count) {
        return None;
    }
    match text {
        "All tests passed!" | "All other tests passed!" => Some(Mark::Pass),
        "Some tests failed." => Some(Mark::Fail),
        "All tests skipped." | "No tests ran." => Some(Mark::Empty),
        _ => None,
    }
}

/// `50% tests passed, 1 tests failed out of 2`.
fn ctest(l: &str) -> Option<Mark> {
    if l == "No tests were found!!!" {
        return Some(Mark::Empty);
    }
    let (_, rest) = l.split_once("% tests passed, ")?;
    let (failed, rest) = counted(rest)?;
    let (_, total) = rest.split_once("failed out of ")?;
    total.trim().parse::<u64>().ok()?;
    Some(if failed > 0 { Mark::Fail } else { Mark::Pass })
}

/// `make: *** [Makefile:2: test] Error 1` and `Errors while running CTest`. Neither program adds
/// a line below a pass, so in `| tail -3` these stand where the passing summary would have.
fn stopped(l: &str) -> bool {
    if l == "Errors while running CTest" {
        return true;
    }
    let Some((who, rest)) = l.split_once(": *** [") else {
        return false;
    };
    (who == "make" || who.starts_with("make[") && who.ends_with(']'))
        && rest
            .rsplit_once("] Error ")
            .is_some_and(|(_, code)| code.trim().parse::<u64>().is_ok())
}

/// A failed test by name, as cargo, go, unittest, pytest and node print it. That is no answer by
/// itself. Beside a pass it says a closing line is missing: `cargo test | grep -E 'result|FAILED'
/// | head -5` can end after the test binaries that passed, and `grep -E '^# (pass|fail)|^not ok'`
/// leaves out node's `# cancelled 1`.
fn names_a_failure(l: &str) -> bool {
    l.starts_with("test ") && l.ends_with(" ... FAILED")
        || l.starts_with("FAILED ") && l.contains("::")
        || l.starts_with("not ok ") && !l.contains(" # TODO")
        || l == "✖ failing tests:"
        || [
            "--- FAIL: ",
            "FAIL: test",
            "ERROR: test",
            "failureType: 'testTimeoutFailure'",
        ]
        .iter()
        .any(|p| l.starts_with(p))
}

/// `ok 1 - a.test.js` in TAP, `✔ a.test.js (53.1ms)` in the spec reporter: node's name for a
/// file it ran in which no test did.
fn is_file_pass(l: &str) -> bool {
    let name = if let Some(r) = l.strip_prefix("✔ ") {
        r.split(" (").next()
    } else {
        l.strip_prefix("ok ")
            .and_then(|r| r.split_once(" - "))
            .filter(|(n, _)| n.parse::<u64>().is_ok())
            .map(|(_, name)| name)
    };
    name.is_some_and(|n| {
        !n.contains(' ')
            && [".js", ".mjs", ".cjs", ".ts", ".mts", ".cts"]
                .iter()
                .any(|e| n.ends_with(e))
    })
}
