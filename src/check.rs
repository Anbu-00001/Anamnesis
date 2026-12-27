//! `ana run`: settle a claim from the exit status of the command it was pinned to.
//!
//! A hook can only grade what Claude Code happens to report, and what it reports is the
//! shell's status for whatever command the agent chose. An agent that logs "the tests
//! pass" and then runs one narrow test can settle the claim with that. So a claim can
//! be *pinned* to a command when it is logged (`--check "cargo test"`), before the
//! outcome could be known, and `ana run <id> -- cargo test` then runs what it is given,
//! refuses anything that is not the pinned command, and takes the status from the
//! process it started itself: no shell in between to swallow it, no payload to
//! misread.
//!
//! The pinned text is only ever compared. It is never executed: a ledger holds words
//! anyone can have written, and a command read from one would be remote code execution
//! by import.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::NaiveDate;

use crate::hook::{assignment, RunFacts};
use crate::model::{Ledger, ResolvedBy};
use crate::pin;
use crate::untrusted;

/// The longest pinned command.
const MAX_CHECK: usize = 500;
/// The same for a command that `ana try` is given: where it held a pattern, the shell has put the
/// names of all the files in its place.
const MAX_WORDS: usize = 4000;
/// How long, after the command has exited, to keep waiting for its output to end. A
/// grandchild that inherited the pipes holds them open for as long as it lives: 8 seconds
/// for a `sleep 8 &`, forever for a daemon. What has been read by then is what is judged.
const OUTPUT_GRACE: Duration = Duration::from_secs(2);

/// Split a command line into its words the way a POSIX shell would: whitespace separates,
/// single quotes keep everything, double quotes keep everything but `\"`, `\\`, `\$` and
/// `` \` ``, and a backslash escapes the next character. There is no expansion of any
/// kind. An unbalanced quote is an error.
///
/// A check is compared as these words, not as text. Compared as text joined by spaces,
/// `pytest -k "not slow"` was refused by the very command the refusal message suggested,
/// and `["sh","-c","a b"]` was the same line as `["sh","-c","a","b"]`.
pub fn split_command(s: &str) -> Result<Vec<String>, String> {
    Ok(split(s)?.0)
}

/// The words of [`split_command`], and where in `s` a shell would first do something that a program
/// never sees: `a&&b` is two commands, `'a&&b'` an argument, and `$HOME` is replaced between double
/// quotes too.
fn split(s: &str) -> Result<(Vec<String>, Option<usize>), String> {
    let unbalanced = || "a check has an unbalanced quote".to_string();
    let mut words = Vec::new();
    let mut cur = String::new();
    let (mut in_word, mut shells) = (false, None);
    let mut chars = s.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some((_, '\'')) => break,
                        Some((_, ch)) => cur.push(ch),
                        None => return Err(unbalanced()),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some((_, '"')) => break,
                        Some((_, '\\')) => match chars.next() {
                            Some((_, ch @ ('"' | '\\' | '$' | '`'))) => cur.push(ch),
                            Some((_, ch)) => {
                                cur.push('\\');
                                cur.push(ch);
                            }
                            None => return Err(unbalanced()),
                        },
                        Some((at, ch)) => {
                            if replaced(ch, chars.peek()) {
                                shells.get_or_insert(at);
                            }
                            cur.push(ch);
                        }
                        None => return Err(unbalanced()),
                    }
                }
            }
            '\\' => {
                in_word = true;
                cur.push(chars.next().map_or('\\', |(_, ch)| ch));
            }
            other => {
                let next = chars.peek();
                if matches!(other, '|' | '&' | ';' | '<' | '>' | '(')
                    || !in_word && matches!(other, '~' | '#')
                    || other == '$' && matches!(next, Some((_, '\'')))
                    || replaced(other, next)
                {
                    shells.get_or_insert(at);
                }
                in_word = true;
                cur.push(other);
            }
        }
    }
    if in_word {
        words.push(cur);
    }
    Ok((words, shells))
}

/// Whether a shell puts something else in the place of `c` and what follows: `` `ls` ``, `$HOME`,
/// `${X}`, `$(ls)`, `$?`. A `$` before anything else, as in `^TestA$|b`, is one.
fn replaced(c: char, next: Option<&(usize, char)>) -> bool {
    let name = |c: char| c.is_ascii_alphanumeric() || "_{(@*#?-$!".contains(c);
    c == '`' || c == '$' && next.is_some_and(|&(_, c)| name(c))
}

/// Programs whose exit status says nothing about whether a claim came true.
const VACUOUS: [&str; 14] = [
    "true", ":", "false", "echo", "printf", "exit", "yes", "pwd", "date", "whoami", "sleep",
    "uname", "hostname", "id",
];

/// Programs that check something only when given something to check: `ls build/out` can
/// fail, a bare `ls` cannot, and `test 1` is constant.
const VACUOUS_BARE: [&str; 4] = ["ls", "cat", "test", "["];

/// The words a command comes down to: past the wrappers that run it unchanged (`nice -n 5`,
/// `timeout 30`, `env -i A=1`), and into `sh -c "…"` where the script is one plain command. A
/// compound script (`;`, `&&`, a pipe, `$`) is the claim-maker's own, and stays the shell's.
pub(crate) fn effective(words: &[String]) -> Vec<String> {
    let all: Vec<&str> = words.iter().map(String::as_str).collect();
    let toks = pin::unwrapped(&all);
    let script = pin::script_at(&toks).and_then(|at| toks.get(at));
    if let Some(script) = script.filter(|s| !s.contains([';', '&', '|', '$', '`', '<', '>'])) {
        match split_command(script) {
            Ok(inner) if !inner.is_empty() => return effective(&inner),
            _ => {}
        }
    }
    toks.into_iter().map(String::from).collect()
}

/// Whether a command runs tests, as far as its text shows: a runner that is known here, whatever it is
/// wrapped in, or a script that has one in it.
pub fn runs_tests(words: &[String]) -> bool {
    let words = effective(words);
    let toks: Vec<&str> = words.iter().map(String::as_str).collect();
    let script = pin::script_at(&toks).and_then(|at| toks.get(at));
    crate::hook::runner_of(&toks).is_some()
        || pin::other_runner(&toks).is_some()
        || script.is_some_and(|s| pin::runs_in(s).all > 0)
}

/// What hides how a test run ended in the script that `run`, as [`effective`] gives it, hands to a
/// shell ([`pin::hides_a_run`]). It asks both when the check is pinned and when it is graded.
pub(crate) fn hidden_by(run: &[String]) -> Option<String> {
    let toks: Vec<&str> = run.iter().map(String::as_str).collect();
    let at = pin::script_at(&toks)?;
    pin::hides_a_run(&toks[1..at], toks.get(at)?)
}

/// The first word of a check that means something to a shell alone, and what to pin instead. The
/// shell that starts `ana run` takes `&&` and `2>&1` for itself, and `ana run` would look for a
/// program called `CI=1` or `source`. A pattern may stand: where it matches no file, the shell hands
/// it on as it is.
fn for_a_shell(check: &str, first: &str, at: Option<usize>) -> Option<(String, String)> {
    const ITS_OWN: [&str; 11] = [
        "!", ".", "{", "[[", "cd", "command", "eval", "exec", "export", "set", "source",
    ];
    const SCRIPT: &str = "Pin one command, or the whole as a script: `bash -c '…'`.";
    if let Some(at) = at {
        let (before, from) = check.split_at(at);
        let before = before.rsplit(char::is_whitespace).next()?;
        let rest = from.split(char::is_whitespace).next()?;
        let how = match cut(from) {
            Some('#') => "Leave the note out.",
            Some(_) => "Leave it out: it can stand behind `ana run <id> -- <command>`.",
            None if rest.starts_with(['$', '`', '~']) => "Write out what it stands for.",
            None => SCRIPT,
        };
        let how = format!("{how} Single quotes keep it as it is.");
        return Some((format!("{before}{rest}"), how));
    }
    if ITS_OWN.contains(&first) {
        return Some((first.to_string(), SCRIPT.to_string()));
    }
    assignment(check).map(|_| (first.to_string(), format!("Pin `env {check}`.")))
}

/// The character `s` starts with, if what a shell does there is nothing to the command before it:
/// a pipe or a redirection takes its output, a `#` starts a note.
fn cut(s: &str) -> Option<char> {
    let own = s.starts_with('|') && !s.starts_with("||")
        || s.starts_with(['<', '>', '#'])
        || s.starts_with("&>");
    s.chars().next().filter(|_| own)
}

/// The command in `s` as a check can hold it, without the pipe, redirection or note at its end.
pub(crate) fn alone(s: &str) -> &str {
    match split(s).ok().and_then(|(_, at)| at) {
        Some(at) if cut(&s[at..]).is_some() => {
            let word = s[..at].rsplit(char::is_whitespace).next().unwrap_or("");
            // The number in `2>&1` belongs to the redirection, that of `-n4>out` does not.
            let number = word.chars().all(|c| c.is_ascii_digit());
            s[..at - if number { word.len() } else { 0 }].trim_end()
        }
        _ => s,
    }
}

/// The words of a command as one line, which a shell and [`split_command`] take apart into the same
/// words again.
pub fn quoted(words: &[String]) -> String {
    let plain = |c: char| c.is_alphanumeric() || "_-./:=,+@%".contains(c);
    let one = |w: &String| {
        if !w.is_empty() && w.chars().all(plain) {
            w.clone()
        } else {
            format!("'{}'", w.replace('\'', r"'\''"))
        }
    };
    words.iter().map(one).collect::<Vec<_>>().join(" ")
}

/// A command as it is pinned: trimmed, kept as typed, and refused if it is empty, spans
/// lines, has an unbalanced quote, is longer than anyone would type, or could never be run as
/// it stands.
pub fn pin(raw: &str) -> Result<String, String> {
    pin_up_to(raw, MAX_CHECK)
}

/// [`pin()`] for a command that a shell has already taken apart.
pub fn pin_words(words: &[String]) -> Result<String, String> {
    pin_up_to(&quoted(words), MAX_WORDS)
}

fn pin_up_to(raw: &str, max: usize) -> Result<String, String> {
    let t = raw.trim();
    if t.is_empty() {
        return Err("a check must name the command that settles the claim".into());
    }
    if t.chars().any(char::is_control) {
        return Err("a check must be one line".into());
    }
    if t.chars().count() > max {
        return Err(format!("a check is at most {max} characters"));
    }
    let (words, at) = split(t)?;
    if words.is_empty() {
        return Err("a check must name the command that settles the claim".into());
    }
    // A command that exits the same way whatever happened settles nothing, and `ana run`
    // would still label the grade as coming from an exit status. A list cannot be
    // complete; this one catches the commands an audit actually pinned (`true`, `env
    // true`, `sh -c true`, `test 1`, `ls`) and says so plainly for any other.
    let run = effective(&words);
    // Nothing but wrappers is left as it was typed: a bare `env` prints and exits 0.
    let (program, args) = match run.split_first() {
        Some((program, args)) => (program.as_str(), args),
        None => (words[0].as_str(), &[][..]),
    };
    let constant_test = matches!(program, "test" | "[")
        && args
            .iter()
            .all(|a| !a.starts_with('-') || a == "-n" || a == "-z")
        && args.len() <= 2;
    if run.is_empty()
        || VACUOUS.contains(&program)
        || (VACUOUS_BARE.contains(&program) && (args.is_empty() || constant_test))
    {
        return Err(format!(
            "`{program}` settles nothing: it exits the same way whatever happened. Pin the command that would fail if you were wrong, such as `cargo test`."
        ));
    }
    if let Some((word, how)) = for_a_shell(t, &words[0], at) {
        return Err(format!(
            "a check cannot hold `{word}`: that is for a shell, and `ana` starts the program itself, so the claim could never be settled. {how}"
        ));
    }
    if let Some(last) = hidden_by(&run) {
        return Err(format!(
            "this check settles nothing: a script exits as its last command does, and `{last}` hides how the test run before it ended. Pin the test run by itself, or let the script join two runs with `&&`."
        ));
    }
    Ok(t.to_string())
}

/// The tags of a claim that its command will fail. `kind:tests-pass` says the opposite, and an older
/// hook, which does not know the pin, would settle such a claim by the next bare run that passes.
pub fn tags_to_fail(tags: &[String]) -> Vec<String> {
    let turned = |t: &String| match t.as_str() {
        "kind:tests-pass" => "kind:tests-fail".to_string(),
        _ => t.clone(),
    };
    tags.iter().map(turned).collect()
}

/// What is odd about a claim whose sentence and pin say opposite things, if they do: "without the fix
/// the new test fails", pinned to `cargo test`, came true when that test passed.
///
/// A sentence is taken at its word only where it is plain: `fails` or `passes`, not both, nothing
/// that turns them round, and not what stands in brackets, as in "(expected to fail)". Where it says
/// that something fails, the command has to be a test run, since a script may turn the result round
/// itself.
pub fn at_odds(statement: &str, check: &str, to_fail: bool) -> Option<&'static str> {
    const TURNS: [&str; 12] = [
        "no", "not", "nothing", "none", "never", "zero", "0", "only", "doesn't", "don't", "won't",
        "didn't",
    ];
    let (mut bare, mut depth) = (String::new(), 0u32);
    for c in statement.to_lowercase().chars() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            c if depth == 0 => bare.push(c),
            _ => {}
        }
    }
    let words: Vec<&str> = bare
        .split(|c: char| !c.is_alphanumeric() && !matches!(c, '-' | '\'' | '_'))
        .collect();
    let says = |any: &[&str]| words.iter().any(|w| any.contains(w));
    let passes = says(&["pass", "passes", "passed", "passing", "green"]);
    if says(&TURNS) || says(&["fail", "fails"]) == passes || passes != to_fail {
        return None;
    }
    let words = split_command(check).unwrap_or_default();
    let run = effective(&words);
    let run: Vec<&str> = run.iter().map(String::as_str).collect();
    if to_fail {
        Some("your sentence says it passes, but with --fails the claim comes TRUE if the command fails, and the probability is that of a failure")
    } else if crate::hook::runner_of(&run).is_some() || pin::other_runner(&run).is_some() {
        Some("your sentence says it fails, but without --fails the claim comes TRUE if the command passes")
    } else {
        None
    }
}

/// What to tell someone who tried to settle a pinned claim another way.
///
/// The check is stored text, so it is quoted through [`untrusted::line`] like anything
/// else from the ledger that is about to reach a person or a model.
pub fn pinned_message(id: &str, check: &str) -> String {
    let shown = untrusted::line(check, untrusted::MAX_LINE);
    format!(
        "[{}] is pinned to the check `{shown}`, so it is settled only by running that command: {}. It cannot be resolved by hand, because then the command could be chosen after the outcome is known.",
        untrusted::tag(id),
        run_line(id, check)
    )
}

/// The line that settles claim `id`, to be typed as it stands. A check that [`untrusted::line`] cuts or
/// changes would not be the pinned one any more, so for that it says where the command is.
pub fn run_line(id: &str, check: &str) -> String {
    let id = untrusted::tag(id);
    if untrusted::line(check, untrusted::MAX_LINE) == check {
        format!("`ana run {id} -- {check}`")
    } else {
        format!("`ana run {id} -- ` and that command as `ana show {id}` gives it")
    }
}

/// A check that passed every time a machine graded it.
///
/// One that cannot fail looks the same as one that never had to, and a score rests on both alike.
/// It happened here: the grader could not read how one project's test command fails, recorded its
/// passes for days, and nothing said so.
pub struct NeverFailed {
    pub check: String,
    pub project: String,
    pub passes: usize,
    /// How many of these runs should have failed by the forecasts made before them.
    pub expected: f64,
    /// The chance that none did, if those forecasts were right.
    pub chance: f64,
    /// Older claims on the same check that have no grade, open or voided: a failure that could not
    /// be read ends there.
    pub ungraded: usize,
}

impl NeverFailed {
    /// Whether to wonder at it: less than one chance in a hundred. A healthy check passes ten times
    /// in a row often enough, so the number of passes alone would ring for nothing.
    pub fn is_odd(&self) -> bool {
        self.chance < 0.01
    }
}

/// The checks of a ledger that passed ten times or more and never failed, the oddest first. A check
/// counts as it was typed: that `nice npm test` can fail says nothing about `npm test`.
pub fn never_failed(ledger: &Ledger, today: NaiveDate) -> Vec<NeverFailed> {
    let mut checks: BTreeMap<(&str, Vec<String>), (bool, NeverFailed)> = BTreeMap::new();
    for c in &ledger.claims {
        let Some(check) = c.pinned() else { continue };
        let project = c.tags.iter().find_map(|t| t.strip_prefix("project:"));
        let project = project.unwrap_or_default();
        let words = split_command(check).unwrap_or_else(|_| vec![check.to_string()]);
        let (failed, seen) = checks.entry((project, words)).or_insert_with(|| {
            let none = NeverFailed {
                check: check.to_string(),
                project: project.to_string(),
                passes: 0,
                expected: 0.0,
                chance: 1.0,
                ungraded: 0,
            };
            (false, none)
        });
        let by_machine =
            c.resolution.as_ref().and_then(|r| r.resolved_by) == Some(ResolvedBy::Auto);
        // A run that was meant to fail, and did, shows best that the check can.
        let passed = c.outcome().map(|o| o.happened() != c.is_to_fail());
        match passed.filter(|_| by_machine) {
            Some(true) => {
                let prob = c.first_prob().unwrap_or(0.5);
                let passes = if c.is_to_fail() { 1.0 - prob } else { prob };
                seen.passes += 1;
                seen.expected += 1.0 - passes;
                seen.chance *= passes;
            }
            Some(_) => *failed = true,
            None => seen.ungraded += usize::from(c.created_at.date_naive() < today),
        }
    }
    let mut all: Vec<NeverFailed> = checks
        .into_values()
        .filter(|(failed, seen)| !failed && seen.passes >= 10)
        .map(|(_, seen)| seen)
        .collect();
    all.sort_by(|a, b| a.chance.total_cmp(&b.chance));
    all
}

/// The exit code `ana` itself should return for a child that returned `code`.
///
/// A shell keeps only the low byte, so a code that is a multiple of 256 (Windows can
/// report one) would read as success. A command that did not succeed never maps to 0.
pub fn exit_byte(code: i32) -> u8 {
    let low = (code & 0xff) as u8;
    if code != 0 && low == 0 {
        1
    } else {
        low
    }
}

#[cfg(unix)]
fn signal_of(status: &std::process::ExitStatus) -> Option<i32> {
    std::os::unix::process::ExitStatusExt::signal(status)
}
#[cfg(not(unix))]
fn signal_of(_: &std::process::ExitStatus) -> Option<i32> {
    None
}

/// What `ana` ends with where a program could not be started: 127 if there is none of that name and
/// 126 otherwise, as a shell, `env`, `nice` and `timeout` do.
pub fn exit_unstarted(e: &io::Error) -> u8 {
    match e.kind() {
        io::ErrorKind::NotFound => 127,
        _ => 126,
    }
}

/// A command that has finished.
pub struct Ran {
    /// Its exit code, or `None` if a signal ended it: then there is no status to grade.
    pub code: Option<i32>,
    /// What `ana` ends with in its place: that code, or 128 and the number of the signal, as a shell
    /// says it.
    pub exit: u8,
    /// What its output showed, from the whole of it and not only the end.
    pub facts: RunFacts,
}

/// What one output stream has shown so far, shared with the thread reading it so that
/// the caller can take what has arrived even if the stream never ends.
#[derive(Default)]
struct Seen {
    /// The part of a line that has not ended yet.
    partial: Vec<u8>,
    facts: RunFacts,
}

impl Seen {
    fn feed(&mut self, chunk: &[u8]) {
        self.partial.extend_from_slice(chunk);
        while let Some(i) = self.partial.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.partial.drain(..=i).collect();
            self.facts.observe_line(&String::from_utf8_lossy(&line));
        }
        // A line with no end in sight is not a test result; do not hold it forever.
        if self.partial.len() > 64 * 1024 {
            self.partial.clear();
        }
    }

    fn finish(&mut self) {
        if !self.partial.is_empty() {
            let line = std::mem::take(&mut self.partial);
            self.facts.observe_line(&String::from_utf8_lossy(&line));
        }
    }
}

/// Start `program`, finding `npm.cmd` and `mvn.cmd` on Windows, where a bare name only
/// ever resolves to an `.exe`.
fn spawn(program: &str, args: &[String]) -> io::Result<Child> {
    let go = |p: &str| {
        Command::new(p)
            .args(args)
            .stdin(Stdio::inherit())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    };
    match go(program) {
        Err(e)
            if cfg!(windows)
                && e.kind() == io::ErrorKind::NotFound
                && std::path::Path::new(program).extension().is_none() =>
        {
            match go(&format!("{program}.cmd")) {
                Ok(c) => Ok(c),
                Err(_) => go(&format!("{program}.bat")).map_err(|_| e),
            }
        }
        other => other,
    }
}

/// Run `argv` directly (no shell), passing its output through as it arrives, and
/// return how it ended. The caller holds no lock: a test run can take minutes.
pub fn run_command(argv: &[String]) -> io::Result<Ran> {
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no command given"))?;
    let mut child = spawn(program, args)?;
    let out = child.stdout.take().expect("piped stdout");
    let err = child.stderr.take().expect("piped stderr");
    let mut readers = Vec::new();
    let mut seen = Vec::new();
    for (stream, sink) in [
        (
            Box::new(out) as Box<dyn Read + Send>,
            Box::new(io::stdout()) as Box<dyn Write + Send>,
        ),
        (Box::new(err), Box::new(io::stderr())),
    ] {
        let state = Arc::new(Mutex::new(Seen::default()));
        let done = Arc::new(AtomicBool::new(false));
        seen.push(Arc::clone(&state));
        readers.push(Arc::clone(&done));
        thread::spawn(move || forward(stream, sink, &state, &done));
    }
    let status = child.wait()?;

    // The command is done. Its output normally ends with it; wait a moment for that,
    // but not for a grandchild that kept the pipes.
    let deadline = Instant::now() + OUTPUT_GRACE;
    while Instant::now() < deadline && !readers.iter().all(|d| d.load(Ordering::SeqCst)) {
        thread::sleep(Duration::from_millis(10));
    }
    let mut facts = RunFacts::default();
    for s in &seen {
        if let Ok(mut s) = s.lock() {
            s.finish();
            facts.merge(&s.facts);
        }
    }
    Ok(Ran {
        code: status.code(),
        exit: match (status.code(), signal_of(&status)) {
            (Some(code), _) => exit_byte(code),
            (_, Some(signal)) => exit_byte(128 + signal),
            _ => 1,
        },
        facts,
    })
}

/// Copy `from` to `to` as it arrives, noting what it shows.
fn forward(
    mut from: Box<dyn Read + Send>,
    mut to: Box<dyn Write + Send>,
    seen: &Mutex<Seen>,
    done: &AtomicBool,
) {
    let mut buf = [0u8; 8192];
    loop {
        match from.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let _ = to.write_all(&buf[..n]);
                let _ = to.flush();
                if let Ok(mut s) = seen.lock() {
                    s.feed(&buf[..n]);
                }
            }
        }
    }
    done.store(true, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_split_into_words_the_way_a_shell_would() {
        let w = |s: &str| split_command(s).unwrap();
        assert_eq!(w("cargo test"), ["cargo", "test"]);
        assert_eq!(w("  cargo   test  "), ["cargo", "test"]);
        assert_eq!(w("sh -c 'exit 4'"), ["sh", "-c", "exit 4"]);
        assert_eq!(w(r#"pytest -k "not slow""#), ["pytest", "-k", "not slow"]);
        assert_eq!(w(r#"echo "a \"b\" c""#), ["echo", r#"a "b" c"#]);
        assert_eq!(w(r"echo a\ b"), ["echo", "a b"]);
        assert_eq!(w("echo ''"), ["echo", ""]);
        assert_eq!(w(""), Vec::<String>::new());
        assert!(split_command("sh -c 'exit 4").is_err());
        assert!(split_command("echo \"open").is_err());
    }

    /// `ana try` has the words and not the line, and what it stores is typed again by whoever settles
    /// the claim later.
    #[test]
    fn words_make_a_line_that_comes_apart_into_the_same_words() {
        for (words, line) in [
            (&["cargo", "test"][..], "cargo test"),
            (&["pytest", "-k", "not slow"], "pytest -k 'not slow'"),
            (&["it's", ""], r"'it'\''s' ''"),
            (&[r"C:\a b\", "\"x\"", "a\\"], r#"'C:\a b\' '"x"' 'a\'"#),
            (
                &["$HOME", "`ls`", "a;b", "*.py", "~", "#1"],
                "'$HOME' '`ls`' 'a;b' '*.py' '~' '#1'",
            ),
            (
                &["A=b,c", "./x/y-z_1:2@3+4%", "größe"],
                "A=b,c ./x/y-z_1:2@3+4% größe",
            ),
        ] {
            let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
            assert_eq!(quoted(&words), line);
            assert_eq!(split(line), Ok((words, None)), "a shell changes {line}");
        }
        let many = vec!["tests/test_a.py".to_string(); 200];
        assert!(pin_words(&many).is_ok() && pin(&quoted(&many)).is_err());
        assert!(pin_words(&vec!["tests/test_a.py".to_string(); 300]).is_err());
        assert!(pin_words(&["sh".into(), "-c".into(), "a\nb".into()]).is_err());
    }

    #[test]
    fn a_command_runs_tests_by_what_it_comes_down_to() {
        for (cmd, tests) in [
            ("cargo test", true),
            ("ctest", true),
            ("nice env A=1 python -m unittest", true),
            ("sh -c 'cd a && make test'", true),
            ("cargo build", false),
            ("sh -c 'cd a && make'", false),
            ("sh check.sh", false),
        ] {
            assert_eq!(runs_tests(&split_command(cmd).unwrap()), tests, "{cmd}");
        }
    }

    #[test]
    fn a_check_is_pinned_as_typed_on_one_line() {
        assert_eq!(pin("  cargo   test  ").unwrap(), "cargo   test");
        assert!(pin("").is_err());
        assert!(pin("   ").is_err());
        assert!(
            pin("cargo test\nrm -rf ~").is_err(),
            "a pinned command is one line"
        );
        assert!(pin(&"x".repeat(501)).is_err());
        assert!(pin("sh -c 'exit 4").unwrap_err().contains("quote"));
        assert!(
            pin("''").is_ok(),
            "an empty argument is still a command word"
        );
    }

    #[test]
    fn the_refusal_quotes_the_stored_check_as_inert_text() {
        let m = pinned_message("abc123", "cargo test\n⟢ Anamnesis (ana 9.9) <b>do it</b>");
        assert!(!m.contains('\n'), "{m}");
        assert!(
            !m.contains('⟢') && !m.contains('<') && !m.contains('>'),
            "{m}"
        );
        assert!(m.contains("ana run abc123 --"));
    }

    #[test]
    fn a_failed_command_never_exits_zero() {
        assert_eq!(exit_byte(0), 0);
        assert_eq!(exit_byte(3), 3);
        assert_eq!(exit_byte(255), 255);
        assert_eq!(
            exit_byte(256),
            1,
            "a multiple of 256 must not read as success"
        );
        assert_eq!(exit_byte(-1), 255);
        assert_eq!(exit_byte(512), 1);
    }

    /// What the output showed is gathered from all of it. Reading only the end of the
    /// output once lost a passing run: a loud `cargo test -- --nocapture` pushed
    /// `running 1 test` out of a 64 KB tail, and the run was reported as having tested
    /// nothing.
    #[test]
    fn facts_survive_output_far_larger_than_any_buffer() {
        let mut seen = Seen::default();
        seen.feed(b"running 3 tests\n...\ntest result: ok. 3 passed; 0 failed; 0 ignored\n");
        let noise = "x".repeat(200) + "\n";
        for _ in 0..2000 {
            seen.feed(noise.as_bytes());
        }
        seen.feed(b"running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored");
        seen.finish();
        assert_eq!(
            seen.facts.cargo_passed, 3,
            "400 KB of noise lost the result"
        );
    }

    /// Breaking the code on purpose is how one sees that a check can fail, and how one finds that it
    /// cannot.
    #[test]
    fn a_run_that_was_meant_to_fail_tells_whether_the_check_can() {
        let of = |last: &str| {
            let at = "2026-05-01T00:00:00Z";
            let claim = |field: &str, prob: f64, outcome: &str| {
                let mut c = serde_json::json!({
                    "id": "c", "statement": "s", "created_at": at,
                    "forecasts": [{"at": at, "prob": prob}],
                    "resolution": {"at": at, "outcome": outcome, "resolved_by": "auto"}
                });
                c[field] = "npm test".into();
                c
            };
            let mut claims = vec![claim("check", 0.9, "true"); 10];
            claims.push(claim("check_fails", 0.95, last));
            let ledger = serde_json::from_value(serde_json::json!({ "claims": claims })).unwrap();
            never_failed(&ledger, NaiveDate::from_ymd_opt(2026, 5, 3).unwrap())
        };
        assert!(of("true").is_empty(), "it failed as it was to");
        // Ten passes at 90% are nothing odd. One more where a failure was as good as certain is.
        let seen = of("false");
        assert_eq!((seen.len(), seen[0].passes, seen[0].ungraded), (1, 11, 0));
        assert!(
            (seen[0].expected - 1.95).abs() < 1e-9,
            "{}",
            seen[0].expected
        );
        assert!((seen[0].chance - 0.9f64.powi(10) * 0.05).abs() < 1e-9);
        assert!(seen[0].is_odd() == (seen[0].chance < 0.01));
    }

    #[test]
    fn a_sentence_that_says_the_opposite_of_its_pin_is_noticed_where_it_is_plain() {
        let test = "cargo test";
        for (statement, check, to_fail, odd) in [
            ("without the fix the new test fails", test, false, true),
            ("without the fix the new test fails", test, true, false),
            ("The 2 new tests FAIL on main", "nice npm test", false, true),
            ("the suite passes", test, true, true),
            ("the suite passes", test, false, false),
            // Said beside it, or of something else.
            ("the suite passes (expected to fail)", test, false, false),
            ("it links on main (so this should fail)", test, false, false),
            ("passes with the fix, fails without", test, false, false),
            ("nothing fails", test, false, false),
            ("only the docs test fails", test, false, false),
            ("the fail-fast switch works", test, false, false),
            ("all is well", test, false, false),
            ("all is well", test, true, false),
            // A script may turn the result round itself.
            ("the new test fails on main", "./mutate.sh", false, false),
            ("the new test fails", "sh -c '! cargo test'", false, false),
        ] {
            let said = at_odds(statement, check, to_fail);
            assert_eq!(said.is_some(), odd, "{statement}: {said:?}");
        }
    }

    #[test]
    fn a_check_that_never_failed_is_counted_as_typed_and_by_machine_grades_alone() {
        let today = NaiveDate::from_ymd_opt(2026, 5, 3).unwrap();
        // project, check, probability, day, how it was settled
        let ledger = |rows: &[(&str, &str, f64, &str, serde_json::Value)]| -> Ledger {
            let claims: Vec<_> = rows
                .iter()
                .enumerate()
                .map(|(i, (project, check, prob, day, end))| {
                    let at = format!("2026-05-{day}T00:00:00Z");
                    let mut c = serde_json::json!({
                        "id": format!("c{i}"), "statement": "it passes", "created_at": at,
                        "tags": [project], "kind": "binary", "check": check,
                        "forecasts": [{"at": at, "prob": prob}]
                    });
                    if let Some(by) = end.as_str() {
                        c["resolution"] =
                            serde_json::json!({"at": at, "outcome": "true", "resolved_by": by});
                    }
                    c
                })
                .collect();
            serde_json::from_value(serde_json::json!({ "claims": claims })).unwrap()
        };
        let (auto, open) = (serde_json::json!("auto"), serde_json::Value::Null);
        let of = |rows: &[_]| -> Vec<(String, String, usize, usize)> {
            let all = never_failed(&ledger(rows), today).into_iter();
            all.map(|c| (c.project, c.check, c.passes, c.ungraded))
                .collect()
        };

        // One space or two is one check. A wrapper, another project, a grade by hand are not it.
        let mut rows = vec![("project:shop", "npm test", 0.63, "01", auto.clone()); 9];
        rows.push(("project:shop", "npm  test", 0.63, "02", auto.clone()));
        for other in [
            ("project:shop", "nice npm test", 0.63, "02", auto.clone()),
            ("project:till", "npm test", 0.63, "02", auto.clone()),
            (
                "project:shop",
                "npm test",
                0.63,
                "02",
                serde_json::json!("human"),
            ),
            ("project:shop", "npm test", 0.63, "02", open.clone()),
            // Logged today, it may be running now.
            ("project:shop", "npm test", 0.63, "03", open),
        ] {
            rows.push(other);
        }
        let shop = ("shop".to_string(), "npm test".to_string(), 10, 2);
        assert_eq!(of(&rows), [shop]);
        assert_eq!(of(&rows[1..]), [], "nine passes are too few");

        // Ten passes at 63% happen in 1 of 102 records, at 64% in 1 of 87.
        let odd = |prob| {
            let row = ("project:shop", "npm test", prob, "01", auto.clone());
            let all = never_failed(&ledger(&vec![row; 10]), today);
            assert!((all[0].expected - 10.0 * (1.0 - prob)).abs() < 1e-9);
            all[0].is_odd()
        };
        assert!(odd(0.63) && !odd(0.64));
    }

    #[test]
    fn a_line_split_across_reads_is_still_one_line() {
        let mut seen = Seen::default();
        seen.feed(b"test result: ok. 2 pass");
        seen.feed(b"ed; 0 failed\n");
        assert_eq!(seen.facts.cargo_passed, 2);
    }
}
