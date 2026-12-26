//! What a test run's printed output says happened, read from the line its runner ends with.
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
//! it settles no claim by itself. The grader holds the same lines against the exit status it
//! has ([`Reader::ended`]): they say whether a runner that stopped with 1 had a test fail, and
//! whether one that ended with 0 tested anything. The formats are the runners' own, each
//! captured from a toy project (`tests/fixtures/runner_output.json`).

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
    /// A test ran and failed.
    Fail,
    /// Tests ran and something failed that need not be one of them: a file that does not load
    /// beside others that pass.
    Short,
    /// It ended badly before any test passed or was counted as failed: a file that does not
    /// load, code that does not build. The cause may be the code, or the machine.
    Broken,
    /// A build around the tests failed, for whatever reason.
    Stopped,
    /// The runner finished without testing anything.
    Empty,
}

impl Mark {
    fn bad(self) -> bool {
        self.ran_badly() || matches!(self, Mark::Broken | Mark::Stopped)
    }

    /// Tests ran, and that did not end well.
    fn ran_badly(self) -> bool {
        matches!(self, Mark::Fail | Mark::Short)
    }
}

/// What a run's closing lines say, for the grader.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ended {
    /// Tests passed.
    pub passed: bool,
    /// Tests ran, and that did not end well.
    pub failed: bool,
    /// One that ran failed, and not only a file that does not load or a package that does not build.
    pub test_failed: bool,
    /// A runner ended badly before any test passed or was counted as failed.
    pub broke: bool,
    /// There are closing lines, and each says that nothing was tested.
    pub empty: bool,
    /// Something from outside stopped it, or a part of it ([`cut_short`]).
    pub cut: bool,
    /// All that went wrong is that it was asked for a test that is not there.
    pub astray: bool,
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
        r.runner.push(Mark::Stopped);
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
    let pass = marks.contains(&Mark::Pass);
    // What was cut short has no end. A test that had failed by then still did.
    if r.cut && !marks.iter().any(|m| m.ran_badly()) {
        return seen("unknown", if pass { "partial" } else { "none" });
    }
    match (marks.iter().any(|m| m.bad()), pass) {
        (true, true) if several => seen("unknown", "mixed"),
        // Behind `&&` the next run never starts, so its missing end says nothing.
        (true, false) if marks.len() < runs.sure => seen("unknown", "partial"),
        (true, _) => seen("fail", by),
        (false, true) if marks.len() < runs.all => seen("unknown", "partial"),
        (false, true) if by == "runner" && (r.named || r.missing || r.astray) => {
            seen("unknown", "partial")
        }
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
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reader {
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
    /// The tests node or bun counted as passed. With none, `fail 1` may be a file that did not
    /// load.
    passes: u64,
    /// The totals are bun's, which say `error` for something else than other programs do.
    bun: bool,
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
    /// A line above the closing one counted or named a test that failed, which tells a runner's
    /// `1 failed` file from one that did not load.
    counted: bool,
    /// A test that failed was listed by its own name where no closing line may count it: pytest's
    /// `-qq` has none, and `1 error` may be a test's broken fixture as well as a file.
    listed: bool,
    /// The code under a build tool's tests did not compile.
    uncompiled: bool,
    /// Something from outside stopped the run, so what it had not finished is unknown
    /// ([`cut_short`]).
    cut: bool,
    /// How much of what failed is no test: unittest puts one of its own in the place of a module it
    /// cannot import, and ctest counts a test whose program was never built.
    unloaded: u64,
    /// The name such a test of unittest's stands for, how many of them stand for a name that is
    /// not there ([`not_there`]), and whether nothing else went wrong.
    stands_for: String,
    absent: u64,
    astray: bool,
    /// A test binary did not know an argument it was given, and tested nothing ([`refuses`]).
    refused: bool,
}

impl Reader {
    /// Read one line, without its colour codes ([`plain`]) but with the spaces it starts with.
    pub(crate) fn line(&mut self, raw: &str) {
        let l = raw.trim();
        let good = l.starts_with("ok ") || l.starts_with("✔ ");
        let bad = (l.starts_with("not ok ") && !l.contains(" # TODO"))
            || (l.starts_with("✖ ") && l != "✖ failing tests:");
        if good || bad {
            let file = names_a_file(l);
            if raw.starts_with(' ') {
                self.nested = true;
            } else if !std::mem::take(&mut self.nested) && good && file {
                self.files += 1;
            }
            self.counted |= bad && !file;
        }
        self.note(l);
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

    /// What a line above the closing one says about a failure that the closing one leaves open.
    fn note(&mut self, l: &str) {
        // dart marks a test that failed, and in the same way a file that did not load.
        self.counted |= l
            .split_once(": ")
            .is_some_and(|(_, what)| what.ends_with(" [E]") && !what.starts_with("loading "));
        self.counted |= l.starts_with("> There were failing tests."); // gradle
        self.listed |= (l.starts_with("FAILED ") || l.starts_with("ERROR ")) && l.contains("::");
        self.uncompiled |= l.starts_with("> Compilation failed; see the compiler ");
        self.unloaded += u64::from(
            l.starts_with("ERROR: ") && l.contains("(unittest.loader._FailedTest")
                || l.contains("***Not Run"),
        );
        if let Some((name, _)) = l
            .strip_prefix("ERROR: ")
            .and_then(|r| r.split_once(" (unittest.loader._FailedTest"))
        {
            self.stands_for = name.to_string();
        } else if not_there(l, &self.stands_for) {
            self.stands_for.clear();
            self.absent += 1;
        }
        self.cut |= cut_short(l);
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
        if refuses(l) {
            self.refused = true;
            return true;
        }
        if let Some(m) = cargo(l) {
            self.cargo_empty |= m == Mark::Empty;
            // Every test binary gets the same arguments, and cargo's last words say only that one
            // ended badly.
            let refused = m == Mark::Broken && self.refused;
            self.runner.push(if refused { Mark::Empty } else { m });
            return true;
        }
        // node's words when a file it is given is not there, and the only ones.
        if l.starts_with("Could not find '") && l.ends_with('\'') {
            self.runner.push(Mark::Empty);
            return true;
        }
        if let Some(m) = go(l) {
            self.go = true;
            self.runner.push(m);
            return true;
        }
        if l == "FAIL" && self.go {
            self.runner.push(Mark::Short);
            return true;
        }
        if let Some(m) = surefire(l) {
            self.runner.push(m);
            return true;
        }
        // The tests that jest and vitest count, under the files, which they count first.
        if let Some(rest) = l.strip_prefix("Tests:").or(l.strip_prefix("Tests ")) {
            let mut parts = rest.split([',', '|']).filter_map(counted);
            self.counted |= parts.any(|(_, word)| word.starts_with("failed"));
            return true;
        }
        // vitest's line for an error thrown outside any test, which fails a run whose files all
        // passed. After a pass there is no such line, so without the files' own it is not read.
        if l.strip_prefix("Errors ").and_then(counted).is_some() && !self.runner.is_empty() {
            self.runner.push(Mark::Short);
            return true;
        }
        if let Some((failed, total)) = ctest(l) {
            self.runner.push(match failed {
                0 if total == 0 => Mark::Empty,
                0 => Mark::Pass,
                // The program of a test was never built.
                n if n > self.unloaded => Mark::Fail,
                n if n == total => Mark::Broken,
                _ => Mark::Short,
            });
            return true;
        }
        let one_line = [pytest, jest, vitest, dart];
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
        } else if let Some(how) = l.strip_prefix("FAILED (errors=") {
            let errors = how.split([',', ')']).next().and_then(|n| n.parse().ok());
            let errors: u64 = errors.unwrap_or(u64::MAX);
            self.astray = errors <= self.absent;
            match (self.astray, errors >= ran) {
                (true, true) => Mark::Empty,
                (true, false) => Mark::Pass,
                _ if errors > self.unloaded => Mark::Fail,
                (false, true) => Mark::Broken,
                (false, false) => Mark::Short,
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
            "pass" => {
                self.passes = n;
                self.none_passed = n <= std::mem::take(&mut self.files);
            }
            "fail" => self.runner.push(match n {
                0 if self.none_passed => Mark::Empty,
                0 => Mark::Pass,
                _ => self.short_of_a_pass(),
            }),
            "cancelled" => {
                self.left = None; // what is left now was skipped or is a todo
                if n > 0 {
                    self.runner.pop();
                    self.runner.push(self.short_of_a_pass());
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

    /// node and bun count a file that does not load as one failed test.
    fn short_of_a_pass(&self) -> Mark {
        if self.passes > 0 {
            Mark::Short
        } else {
            Mark::Broken
        }
    }

    /// The end of one run's totals, where nothing may be left over.
    fn add_up(&mut self) {
        self.missing |= self.left.take().is_some_and(|left| left > 0);
    }

    /// mocha's `3 passing (5ms)`, then `1 failing` on a line of its own only if one did. bun's
    /// words are ` 2 pass` and ` 8 fail`, and then ` 1 error` if a file threw while it loaded.
    fn mocha(&mut self, l: &str) -> bool {
        match counted(l) {
            Some((n, w)) if w == "pass" || w == "passing" || w.starts_with("passing (") => {
                self.bun = w == "pass";
                self.passes = n;
                self.runner
                    .push(if n > 0 { Mark::Pass } else { Mark::Empty });
            }
            Some((n, "failing")) if n > 0 => {
                self.runner.pop();
                self.runner.push(Mark::Fail);
            }
            Some((n, w @ ("fail" | "error" | "errors"))) if n > 0 && self.bun => {
                self.runner.pop();
                self.runner.push(match w {
                    "fail" => Mark::Fail,
                    _ => self.short_of_a_pass(),
                });
            }
            _ => return false,
        }
        true
    }

    /// `BUILD SUCCESSFUL in 3s` or `BUILD FAILED in 1m 2s`, after a line for each task. A test
    /// task without tests is `NO-SOURCE`, a filter that matches none fails the build, and so does
    /// the name of a task or a project that is not there, before any task runs. A dry run lists
    /// every task as `:test SKIPPED` and succeeds.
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
        let no_such_task = l.starts_with("Cannot locate tasks that match '")
            || l.starts_with("Task '")
                && (l.contains("' not found in ") || l.contains("' is ambiguous in "));
        if l.starts_with("> No tests found for given includes") || no_such_task && !self.task_ran {
            (self.task_ran, self.task_empty) = (false, true);
            return true;
        }
        let empty = self.task_empty && !self.task_ran && !self.counted;
        let m = if empty && l.starts_with("BUILD ") {
            Mark::Empty
        } else if l.starts_with("BUILD SUCCESSFUL in ") {
            Mark::Pass
        } else if l.starts_with("BUILD FAILED in ") {
            Mark::Stopped
        } else {
            return false;
        };
        (self.task_ran, self.task_empty) = (false, false);
        self.runner.push(m);
        true
    }

    /// What `ana run` says of a grade: `[ab12cd] resolved TRUE.  you said 90%  →  …`, then ``
    /// graded from `cargo test` exiting 0, …``, which is all that `| tail -1` leaves of it. Where the
    /// claim was that the run fails, TRUE says that it did.
    fn ana_run(&mut self, l: &str) -> bool {
        let mark = |pass| if pass { Mark::Pass } else { Mark::Fail };
        if let Some((_, rest)) = l
            .strip_prefix('[')
            .and_then(|r| r.split_once("] resolved "))
            .filter(|(id, _)| !id.contains(' '))
        {
            let said = rest.split("  you said ").next().unwrap_or_default();
            let pass = match said {
                "TRUE." | "FALSE: it was to fail, and it passed." => true,
                "FALSE." | "TRUE: it was to fail, and it did." => false,
                _ => return false,
            };
            self.ana.push(mark(pass));
            self.told = true;
            return true;
        }
        // What failed stands between the two lines.
        if self.told && l.starts_with("failed: ") {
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

    /// Add what the other stream of the same run said, once both were read to their end.
    pub(crate) fn merge(&mut self, other: &Reader) {
        let mut other = other.clone();
        self.add_up();
        other.add_up();
        self.runner.append(&mut other.runner);
        self.ana.append(&mut other.ana);
        self.missing |= other.missing;
        self.unbuilt |= other.unbuilt;
        self.cargo_empty |= other.cargo_empty;
        self.stopped |= other.stopped;
        self.named |= other.named;
        self.counted |= other.counted;
        self.listed |= other.listed;
        self.uncompiled |= other.uncompiled;
        self.cut |= other.cut;
        self.astray |= other.astray;
    }

    /// What the lines say together.
    pub(crate) fn ended(&self) -> Ended {
        let has = |m| self.runner.contains(&m);
        let failed = self.runner.iter().any(|m| m.ran_badly())
            || self.counted && self.runner.iter().any(|m| m.bad());
        Ended {
            passed: has(Mark::Pass),
            failed,
            test_failed: has(Mark::Fail) || self.counted || self.listed,
            broke: !failed && (has(Mark::Broken) || has(Mark::Stopped) && self.uncompiled),
            empty: !self.runner.is_empty() && self.runner.iter().all(|m| *m == Mark::Empty),
            cut: self.cut,
            astray: self.astray && !self.runner.iter().any(|m| m.bad()),
        }
    }
}

/// `3 passed` as its number and what follows it.
pub(crate) fn counted(part: &str) -> Option<(u64, &str)> {
    let (n, word) = part.trim().split_once(' ')?;
    Some((n.parse().ok()?, word.trim_start()))
}

/// The mark for a list of `N word` parts, or `None` if a part is not one or no word is known.
/// What `failed` counts there is `files` or tests, and a file fails also when it does not load.
fn tally<'a>(parts: impl Iterator<Item = &'a str>, files: bool) -> Option<Mark> {
    let (mut known, mut passed, mut failed, mut errors) = (false, false, false, false);
    for part in parts {
        let (n, word) = counted(part)?;
        match word {
            "failed" if !files => failed |= n > 0,
            "failed" | "error" | "errors" => errors |= n > 0,
            "passed" | "xfailed" | "xpassed" | "subtests passed" => passed |= n > 0,
            "skipped" | "deselected" | "todo" | "test collected" | "tests collected" => {}
            _ => continue,
        }
        known = true;
    }
    known.then_some(match (failed, errors, passed) {
        (true, ..) => Mark::Fail,
        (_, true, true) => Mark::Short,
        (_, true, false) => Mark::Broken,
        (_, _, true) => Mark::Pass,
        _ => Mark::Empty,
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
    .then_some(Mark::Broken)
}

/// Whether `l` is a test binary's word for an argument it does not take, as in `cargo test --
/// --nocaptrue`: getopts' own, and those of Rust's library/test/src/cli.rs.
fn refuses(l: &str) -> bool {
    l.strip_prefix("error: ").is_some_and(|why| {
        [
            "Unrecognized option",
            "Argument to option '",
            "Option '",
            "argument for --",
            "the options --include-ignored and --ignored ",
        ]
        .iter()
        .any(|p| why.starts_with(p))
            || why.contains(" is only accepted on the nightly compiler")
    })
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
    tally(left.split(", "), false)
}

/// `ok  \tpkg\t0.003s`, `FAIL\tpkg\t0.003s`, `FAIL\tpkg [build failed]`, `?   \tpkg\t[no test
/// files]`: tabs, one line a package. After the last package comes a bare `FAIL` if any failed.
fn go(l: &str) -> Option<Mark> {
    let mut cols = l.split('\t');
    let word = cols.next()?.trim_end();
    let pkg = cols.next()?;
    let rest = cols.next().unwrap_or("");
    match word {
        // With a time, the tests ran. Without, they did not: `[build failed]`, `[setup failed]`.
        "FAIL" if !rest.is_empty() => Some(Mark::Fail),
        "FAIL" if !pkg.is_empty() => Some(Mark::Broken),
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
        Some((parts, _)) => tally(parts.split(", "), true),
        None => Some(Mark::Empty),
    }
}

/// `Test Files  1 failed | 1 passed (2)`. As with jest, `Tests  2 passed (2)` below it is silent
/// on a file that did not load.
fn vitest(l: &str) -> Option<Mark> {
    let rest = l.strip_prefix("Test Files ")?.trim();
    let (parts, total) = rest.strip_suffix(')')?.rsplit_once(" (")?;
    total.parse::<u64>().ok()?;
    tally(parts.split(" | "), true)
}

/// `00:03 +12: All tests passed!`, `00:03 +12 -1: Some tests failed.`; dart and flutter. Dart
/// prints its advice about stack traces below a failure and nothing below a pass, so in
/// `| tail -3` that advice is where the pass would have been.
fn dart(l: &str) -> Option<Mark> {
    if l.starts_with("Consider enabling the flag chain-stack-traces ") {
        return Some(Mark::Broken);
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
        // A file that does not load is one failure, as a test is.
        "Some tests failed." if counts.starts_with("+0") => Some(Mark::Broken),
        "Some tests failed." => Some(Mark::Short),
        "All tests skipped." | "No tests ran." => Some(Mark::Empty),
        _ => None,
    }
}

/// Maven's `[ERROR] Tests run: 3, Failures: 1, Errors: 0, Skipped: 0`. The line after each class
/// adds how long that took, and is not the last one.
fn surefire(l: &str) -> Option<Mark> {
    let (level, counts) = l.split_once("Tests run: ")?;
    if !matches!(level, "" | "[INFO] " | "[WARNING] " | "[ERROR] ") {
        return None;
    }
    let mut n = counts
        .split(", ")
        .map(|p| p.rsplit(' ').next()?.parse().ok());
    let mut next = || -> Option<u64> { n.next()? };
    let (run, failures, errors, skipped) = (next()?, next()?, next()?, next()?);
    if counts.contains("Time elapsed: ") {
        return None;
    }
    Some(match failures + errors {
        0 if run <= skipped => Mark::Empty,
        0 => Mark::Pass,
        _ => Mark::Fail,
    })
}

/// Whether unittest says that there is no such test, class or module as `name`. A module that is
/// there and cannot be imported names another one.
fn not_there(l: &str, name: &str) -> bool {
    let module = l
        .strip_prefix("ModuleNotFoundError: No module named '")
        .and_then(|r| r.split('\'').next());
    module.is_some_and(|m| m == name || m.ends_with(&format!(".{name}")))
        || l.contains(&format!(" has no attribute '{name}'"))
}

/// How many of how many tests failed: `50% tests passed, 1 tests failed out of 2`.
fn ctest(l: &str) -> Option<(u64, u64)> {
    if l == "No tests were found!!!" {
        return Some((0, 0));
    }
    let (_, rest) = l.split_once("% tests passed, ")?;
    let (failed, rest) = counted(rest)?;
    let (_, total) = rest.split_once("failed out of ")?;
    Some((failed, total.trim().parse().ok()?))
}

/// `make: *** [Makefile:2: test] Error 1` and `Errors while running CTest`. Neither program adds
/// a line below a pass, so in `| tail -3` these stand where the passing summary would have.
fn stopped(l: &str) -> bool {
    l == "Errors while running CTest"
        || recipe_ended(l)
            .and_then(|how| how.strip_prefix("Error "))
            .is_some_and(|code| code.trim().parse::<u64>().is_ok())
}

/// What make itself says, behind its name and how deep it is nested: `make[1]: Nothing to be done
/// for 'test'.`
fn make_says(l: &str) -> Option<&str> {
    let (who, says) = l.split_once(": ")?;
    let nested = who.strip_prefix("make")?;
    (nested.is_empty() || nested.starts_with('[') && nested.ends_with(']')).then_some(says)
}

/// How a recipe of make's ended that did not end well: `Error 1`, or a signal by its name, as in
/// `make: *** [Makefile:2: test] Killed`.
fn recipe_ended(l: &str) -> Option<&str> {
    let (_, how) = make_says(l)?.strip_prefix("*** [")?.rsplit_once("] ")?;
    Some(how)
}

/// Whether something outside the tests stopped the run or a part of it: Ctrl-C, a time limit, a
/// kill for want of memory. As cargo says it of a test binary, or of the compiler; make, of a
/// recipe; and pytest, of itself. A crash is the program's own doing and does not count.
fn cut_short(l: &str) -> bool {
    let by = |signals: [&str; 4]| signals.iter().any(|s| l.ends_with(s));
    l.starts_with("process didn't exit successfully: `")
        && by([
            ", SIGHUP: hangup)",
            ", SIGINT: terminal interrupt signal)",
            ", SIGKILL: kill)",
            ", SIGTERM: termination signal)",
        ])
        // The test binary was built and could not be started, for want of an emulator, say.
        || l.starts_with("could not execute process `") && l.ends_with(" (never executed)")
        || recipe_ended(l).is_some_and(|how| {
            matches!(how, "Hangup" | "Interrupt" | "Killed" | "Terminated")
                || matches!(how, "Error 124" | "Error 129" | "Error 130" | "Error 137" | "Error 143")
        })
        || l.starts_with("!!") && l.trim_matches(['!', ' ']) == "KeyboardInterrupt"
}

/// Whether `l` says that a test passed, or a package of go's: `ok 1 - adds` in TAP, `ok  \tpkg
/// \t0.003s`. One that was skipped, and a file or package in which nothing ran, say `ok` as well.
pub(crate) fn names_a_pass(l: &str) -> bool {
    (l.starts_with("ok ") || l.starts_with("ok\t"))
        && ![" # SKIP", " # TODO", "[no tests to run]"]
            .iter()
            .any(|w| l.contains(w))
        && !names_a_file(l)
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

/// Whether a result of node's is a whole file's, `ok 1 - a.test.js` in TAP and `✔ a.test.js
/// (53.1ms)` in the spec reporter. It names one that passed when no test in it ran, and one
/// that failed when the file did not load.
fn names_a_file(l: &str) -> bool {
    let name = if let Some(r) = l.strip_prefix("✔ ").or(l.strip_prefix("✖ ")) {
        r.split(" (").next()
    } else {
        l.trim_start_matches("not ")
            .strip_prefix("ok ")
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
