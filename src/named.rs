//! What failed in a run, by name.
//!
//! A FALSE grade says that something failed. What it was went by with the output, so the record
//! could not tell one forgotten chore, failing for the twelfth time, from twelve mistakes. Each
//! runner names what failed in a place of its own, read here from output that the runners printed
//! over toy projects (`tests/fixtures/runner_output.json`).
//!
//! The names are for whoever reads the record. How a run ended is read elsewhere ([`crate::seen`]),
//! and no grade rests on these. They are text from outside, so each is made safe for one line as
//! soon as it is read ([`untrusted::line`]).

use crate::model::FailedTests;
use crate::{seen::counted, untrusted};

/// How many names are kept beside a grade. A run with more has one cause more often than many.
const KEPT: usize = 3;
/// How many are told apart, to count the rest.
const COUNTED: usize = 1000;
/// The most bytes that mocha's titles for one test are read to, if none of them ends in a colon.
const TITLE_MAX: usize = 1000;

/// A list of failures that a line above has opened.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum List {
    #[default]
    None,
    /// cargo's, a name on each indented line below `failures:`.
    Cargo,
    /// ctest's `2 - sums (Failed)` below `The following tests FAILED:`.
    Ctest,
    /// mocha's below `2 failing`: a number, then a title a line, from the outermost suite to the
    /// test, whose line ends in a colon.
    Mocha,
}

/// The names read so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Named {
    tests: Vec<String>,
    /// What else says that it failed, for a run in which no runner names a test: code that does not
    /// build, and the lines of a check that a project wrote for itself, `FAIL the login page`.
    others: Vec<String>,
    list: List,
    /// mocha's titles so far.
    title: String,
    /// The file in jest's last `FAIL ` line, which is all it says of one that does not load.
    file: String,
    /// How far in node's last failure stood. A suite fails with a test in it, and says so below it
    /// and further out.
    depth: usize,
}

impl Named {
    /// Read one line, without its colour codes but with the spaces it starts with.
    pub(crate) fn line(&mut self, raw: &str) {
        let l = raw.trim();
        match l {
            "failures:" => self.list = List::Cargo,
            "The following tests FAILED:" => self.list = List::Ctest,
            _ if counted(l).is_some_and(|(_, word)| word == "failing") => self.list = List::Mocha,
            _ if self.listed(raw, l) => return,
            _ => {}
        }
        if let Some(name) = self.test(raw, l) {
            add(&mut self.tests, &name);
        } else if let Some(what) = other(l) {
            add(&mut self.others, what);
        }
    }

    /// Whether `l` belongs to the open list, which ends with the first line that does not.
    fn listed(&mut self, raw: &str, l: &str) -> bool {
        match self.list {
            List::Cargo if raw.starts_with("    ") && !l.is_empty() => add(&mut self.tests, l),
            List::Ctest if l.starts_with(|c: char| c.is_ascii_digit()) => {
                let name = l.split_once(" - ").and_then(|(_, r)| r.rsplit_once(" ("));
                add(&mut self.tests, name.map_or(l, |(name, _)| name));
            }
            List::Mocha => {
                let first = l.split_once(") ").filter(|(n, _)| n.parse::<u32>().is_ok());
                match first {
                    Some((_, title)) => self.title = title.to_string(),
                    // Between two titles stands what the test said, and after the last whatever else
                    // was run.
                    None if self.title.is_empty() => return false,
                    None if l.is_empty() || self.title.len() > TITLE_MAX => self.title.clear(),
                    None => self.title.extend([" ", l]),
                }
                if let Some(name) = self.title.strip_suffix(':') {
                    add(&mut self.tests, name);
                    self.title.clear();
                }
            }
            _ => {
                self.list = List::None;
                return false;
            }
        }
        true
    }

    /// The test that `l` says failed, as pytest, unittest, go, node, vitest, jest, dart and gradle
    /// say it.
    fn test(&mut self, raw: &str, l: &str) -> Option<String> {
        let after = |words: &[&str]| words.iter().find_map(|w| l.strip_prefix(w));
        // `FAILED test_sums.py::test_adds - assert 3 == 4`, `ERROR test_that_does_not_load.py`
        if let Some(rest) = after(&["FAILED ", "ERROR "]) {
            let id = rest.split(" - ").next()?;
            if id.contains("::") || id.ends_with(".py") {
                return Some(id.to_string());
            }
        }
        // `FAIL: test_adds (test_sums.Sums.test_adds)`, before Python 3.11 `(test_sums.Sums)`. A
        // module that does not load fails as a test of unittest's own.
        if let Some(rest) = after(&["FAIL: ", "ERROR: ", "UNEXPECTED SUCCESS: "]) {
            let (name, path) = rest.split_once(" (")?;
            let (path, _) = path.split_once(')')?;
            return if name.contains(' ') || path.contains(' ') {
                None
            } else if path.starts_with("unittest.loader._FailedTest") {
                Some(name.to_string())
            } else if path.ends_with(&format!(".{name}")) {
                Some(path.to_string())
            } else {
                Some(format!("{path}.{name}"))
            };
        }
        if let Some(rest) = l.strip_prefix("--- FAIL: ") {
            let name = rest.split(" (").next()?;
            // go names a test above the subtest that failed in it.
            if let Some((test, _)) = name.rsplit_once('/') {
                self.tests.retain(|t| t != test);
            }
            return Some(name.to_string());
        }
        // node: `not ok 3 - adds`, or `✖ adds (1.6ms)`.
        let tap = after(&["not ok "]).and_then(|r| r.split_once(' '));
        let tap = tap.filter(|(_, r)| !r.contains(" # TODO") && !r.contains(" # SKIP"));
        let spec = after(&["✖ "]).and_then(|r| r.rsplit_once(" ("));
        let spec = spec.filter(|(_, time)| time.ends_with("ms)"));
        if let Some(name) = tap.map(|(_, name)| name).or(spec.map(|(name, _)| name)) {
            let depth = raw.len() - raw.trim_start().len();
            let around = std::mem::replace(&mut self.depth, depth) > depth;
            return (!around).then(|| name.trim_start_matches("- ").to_string());
        }
        // `FAIL  sums.test.js > adds` is vitest's, `FAIL ./sums.test.js` jest's above `● adds`.
        if let Some(rest) = after(&["FAIL "]).map(str::trim_start) {
            if rest.contains(" > ") {
                return Some(rest.to_string());
            }
            if let Some((file, _)) = rest.split_once(" [ ") {
                return Some(file.to_string());
            }
            self.file = rest.to_string();
        }
        if let Some(name) = raw.strip_prefix("  ● ").filter(|_| !self.file.is_empty()) {
            return match name.trim() {
                "Console" => None,
                "Test suite failed to run" => Some(self.file.clone()),
                name => Some(name.to_string()),
            };
        }
        // `00:00 +1 -1: test/sums_test.dart: adds [E]`
        if let Some(rest) = l.strip_suffix(" [E]") {
            return rest.split_once(": ").map(|(_, name)| name.to_string());
        }
        // `SumsTest > adds FAILED`, and not `> Task :test FAILED`.
        l.strip_suffix(" FAILED")
            .filter(|name| name.contains(" > "))
            .map(str::to_string)
    }

    /// Add what the other stream of the same run said.
    pub(crate) fn merge(&mut self, other: &Named) {
        for name in &other.tests {
            add(&mut self.tests, name);
        }
        for what in &other.others {
            add(&mut self.others, what);
        }
    }

    /// What there is to keep.
    pub(crate) fn kept(&self) -> Option<FailedTests> {
        let all = if self.tests.is_empty() {
            &self.others
        } else {
            &self.tests
        };
        (!all.is_empty()).then(|| FailedTests {
            names: all.iter().take(KEPT).cloned().collect(),
            more: all.len().saturating_sub(KEPT),
        })
    }
}

/// Code that cargo could not build, or what a home-made check says of itself: `FAIL the login
/// page`, `✗ rounding`. A count, as in `FAILED (failures=1)` or `FAILED: 2 of 5 tests`, is no name.
fn other(l: &str) -> Option<&str> {
    if l.starts_with("error: could not compile `") {
        return l.strip_prefix("error: ")?.split(" due to ").next();
    }
    let (word, rest) = l.split_once(char::is_whitespace)?;
    let word = word.trim_end_matches(':');
    // go puts a time behind a tab: `FAIL\texample.com/toy\t1.011s`.
    let rest = rest.trim_start().split('\t').next()?;
    (matches!(
        word,
        "FAIL" | "FAILED" | "[FAIL]" | "✗" | "✘" | "✕" | "✖" | "×" | "❌"
    ) && rest.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '"' | '\'' | '`'))
        && !is_count(rest))
    .then_some(rest)
}

/// `2 of 5 tests`, `3 tests`, `1/4 checks`: a number, or two, and the word for what is counted.
fn is_count(s: &str) -> bool {
    let number = |w: &str| w.chars().all(|c| c.is_ascii_digit() || c == '/');
    let mut words = s.split_whitespace().skip_while(|w| number(w) || *w == "of");
    let counted = words.next().unwrap_or_default().trim_end_matches("(s)");
    let what = ["test", "check", "case", "failure", "error", "assertion"];
    s.starts_with(|c: char| c.is_ascii_digit()) && what.contains(&counted.trim_end_matches('s'))
}

fn add(names: &mut Vec<String>, name: &str) {
    let name = untrusted::line(name, untrusted::MAX_LINE);
    if !name.is_empty() && names.len() < COUNTED && !names.contains(&name) {
        names.push(name);
    }
}
