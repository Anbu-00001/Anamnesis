//! The opt-in "pin first" reminder, `ana hook pre-tool`.
//!
//! The grader only has something to grade if a pinned prediction was logged *before*
//! the tests ran. A standing instruction in a global file was followed by one model and
//! ignored by another in the same task, and a reminder that arrives after the run is too
//! late: a prediction written after the outcome is not a prediction. PreToolUse can deny
//! a call and tell Claude why, before anything runs, so the first bare test run of a
//! session is stopped once, with the exact commands to use. A model that follows is never
//! bothered again; one that ignores it is not nagged, and its run goes ahead.
//!
//! Off unless `ANAMNESIS_PIN_NUDGE` is set. It keeps a small local log beside the ledger
//! (`protocol.jsonl`: when, which session, which project and model, which runner, what
//! happened; never a command, a path or any output) so that a week of data can tell "the
//! agent ignored the instruction" from "nobody ran any tests".

use std::path::{Component, Path, PathBuf};

use chrono::{Duration, Utc};
use serde_json::{json, Value};

use crate::hook::{
    ana_call, assignment, dirs_counters, has_non_running_flag, project_slug, runner_of, sanitize,
    TEST_TARGETS,
};
use crate::model::{Claim, Ledger};
use crate::{store, untrusted};

/// A pin logged within this long is taken to be for the run about to happen.
const PIN_WINDOW_MINUTES: i64 = 30;

/// Whether the reminder is switched on.
pub fn enabled() -> bool {
    matches!(
        std::env::var("ANAMNESIS_PIN_NUDGE").as_deref(),
        Ok("1" | "on" | "true" | "yes")
    )
}

/// The audit share π (card A), from `ANAMNESIS_AUDIT_RATE`: off unless set to a number
/// in (0, 1]. It refuses the agent's after-edit test runs, so it is opt-in, and it is not
/// meant to run before addendum 3's confirmatory reading: it would change what the
/// checkpoint trial measures.
pub fn audit_rate() -> Option<f64> {
    std::env::var("ANAMNESIS_AUDIT_RATE")
        .ok()?
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|p| *p > 0.0 && *p <= 1.0)
}

/// Whether turn `prompt` of `session` is audited, with chance `p`: a hash of the two, so
/// rewording a command cannot redraw it, and a second run in the same turn gets the same
/// answer.
pub(crate) fn audit_drawn(session: &str, prompt: u64, p: f64) -> bool {
    let mut h: u64 = 0x6a09_e667_f3bc_c908; // FNV-1a with its own basis, apart from the checkpoint's
    for b in session.bytes().chain(prompt.to_le_bytes()).chain(*b"audit") {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    let mut z = h.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    ((z >> 11) as f64 / ((1u64 << 53) as f64)) < p
}

/// Split a shell line at `|`, `;`, `&` and newlines that are not inside quotes.
///
/// Cutting inside quotes would find a runner in `echo "a | cargo test"`, and a reminder
/// that fires on an `echo` or a `git commit -m "fix the jest config"` is worse than none.
fn segments(cmd: &str) -> Vec<String> {
    cut_up(cmd).into_iter().map(|(_, seg)| seg).collect()
}

/// The [`segments`] of a shell line, each with the character it was cut off at before it. `&&`
/// leaves an empty one between its two.
fn cut_up(cmd: &str) -> Vec<(char, String)> {
    let mut out = vec![('\n', String::new())];
    let (mut single, mut double, mut escaped) = (false, false, false);
    for c in cmd.chars() {
        let cur = &mut out.last_mut().expect("never empty").1;
        if escaped {
            cur.push(c);
            escaped = false;
            continue;
        }
        match c {
            '\\' if !single => {
                cur.push(c);
                escaped = true;
            }
            '\'' if !double => {
                single = !single;
                cur.push(c);
            }
            '"' if !single => {
                double = !double;
                cur.push(c);
            }
            // The end of a line after `;`, `&&` or nothing ends no segment of its own.
            '\n' if !single && !double && cur.trim().is_empty() => {}
            '|' | ';' | '&' | '\n' if !single && !double => out.push((c, String::new())),
            _ => cur.push(c),
        }
    }
    out
}

/// A short, stable name for the kind of runner, for the log. Never the command.
fn runner_label(toks: &[&str]) -> &'static str {
    match toks
        .first()
        .map_or("", |t| t.rsplit('/').next().unwrap_or(t))
    {
        "cargo" => "cargo",
        "pytest" | "py.test" | "python" | "python3" => "pytest",
        "go" => "go",
        "npm" | "pnpm" | "yarn" | "bun" | "npx" | "pnpx" | "bunx" | "jest" | "vitest" => "node",
        "flutter" | "dart" => "flutter",
        "gradle" | "gradlew" | "mvn" | "mvnw" => "jvm",
        _ => "other",
    }
}

/// Test commands the grader's own matcher does not parse but a reminder should still catch:
/// pinning works for any command, judged by its exit status. The person works across stacks,
/// and a runner the reminder does not know is a run it never sees.
pub(crate) fn other_runner(t: &[&str]) -> Option<&'static str> {
    match t {
        ["dotnet" | "deno", "test", ..] => Some("dotnet"),
        ["bundle", "exec", "rspec" | "rake", ..]
        | ["rspec", ..]
        | ["rake", "test" | "spec", ..] => Some("ruby"),
        ["phpunit" | "./vendor/bin/phpunit", ..] => Some("php"),
        ["tox" | "nox", ..]
        | ["python" | "python3", "-m", "unittest", ..]
        | ["python" | "python3", "manage.py", "test", ..] => Some("python"),
        [var, "-m", "pytest" | "unittest", ..] if var.trim_start_matches('"').starts_with('$') => {
            Some("python")
        }
        ["node", rest @ ..] if starts_node_tests(rest) => Some("node"),
        ["mocha", ..]
        | ["npx" | "pnpx" | "bunx", "mocha", ..]
        | ["pnpm" | "yarn" | "bun", "jest" | "vitest", ..]
        | ["pnpm" | "yarn" | "bun", "exec", "jest" | "vitest", ..] => Some("node"),
        ["npm" | "pnpm" | "yarn" | "bun", "run" | "run-script", script, ..]
            if script.starts_with("test") =>
        {
            Some("node")
        }
        ["ctest", ..] => Some("c"),
        ["make" | "just", ..] => {
            const TAKES: [&str; 8] = [
                "-C",
                "-f",
                "-I",
                "-o",
                "-W",
                "--directory",
                "--file",
                "--makefile",
            ];
            asks_for(t, &TAKES, |w| TEST_TARGETS.contains(&w)).then_some("make")
        }
        // A task by its path, or of one variant: `:app:testDebugUnitTest`. `check` is them all,
        // and with `-x test` everything but the tests.
        ["gradle" | "./gradlew" | "gradlew", rest @ ..] => {
            let left_out = crate::hook::gradle_tests(rest).1;
            asks_for(t, &["-x", "--exclude-task"], |w| {
                let task = w.rsplit(':').next().unwrap_or(w);
                task.starts_with("test") && task != "testClasses" || task == "check" && !left_out
            })
            .then_some("jvm")
        }
        _ => None,
    }
}

/// Whether a build tool is told to run a target that `tests`, leaving out the value of a switch
/// that `takes` one.
fn asks_for(t: &[&str], takes: &[&str], tests: impl Fn(&str) -> bool) -> bool {
    t.windows(2).any(|w| !takes.contains(&w[0]) && tests(w[1]))
}

/// Whether node is told to run tests: `--test` among the switches before the first file. Behind a
/// file's name it is that program's own.
fn starts_node_tests(args: &[&str]) -> bool {
    let mut args = args.iter();
    while let Some(w) = args.next() {
        match *w {
            "--test" => return true,
            "-r" | "--require" | "--import" | "--loader" | "--experimental-loader" => {
                args.next();
            }
            w if w.starts_with('-') => {}
            _ => break,
        }
    }
    false
}

/// `cmd` with redirections that contain `&` blanked, so `segments` does not cut at them, and
/// without the bodies of its here-documents: a `cargo test` line inside `cat <<EOF` is text.
fn flat(cmd: &str) -> String {
    let mut out = String::new();
    let mut until: Option<String> = None;
    for line in cmd.lines() {
        if let Some(end) = &until {
            if line.trim() == end {
                until = None;
            }
            continue;
        }
        until = heredoc_word(line);
        out.push_str(line);
        out.push('\n');
    }
    out.replace("2>&1", " ")
        .replace("1>&2", " ")
        .replace(">&2", " ")
        .replace("&>", " >")
}

/// The segments of `cmd` that run something, with the variables it sets itself filled in. In
/// `C="pytest -q"; ana add … --check "$C"; ana run $ID -- $C` the first segment runs nothing and
/// the last runs pytest: written this way, one `ana run` in fifteen was logged without its runner.
/// A blank segment is left where `&&` or `||` stood.
fn parts(cmd: &str) -> Vec<String> {
    let mut vars: Vec<(String, String)> = Vec::new();
    let mut out = Vec::new();
    for seg in segments(&flat(cmd)) {
        let seg = filled_in(&seg, &vars);
        let open = seg.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '(' | '{'));
        let mut rest = open.strip_prefix("export ").unwrap_or(open);
        let mut set = Vec::new();
        while let Some((name, value, after)) = set_first(rest) {
            set.push((name.to_string(), value));
            rest = after.trim_start();
        }
        if set.is_empty() {
            out.push(seg);
        } else if rest.is_empty() {
            vars.extend(set);
        } else {
            out.push(rest.to_string()); // `X="a b" cargo test`: for that command only
        }
    }
    out
}

/// The assignment `s` opens with: its name, its value without the quotes, and what follows.
/// `None` if there is none, or if its value is itself a command (`ID=$(ana add …)`).
fn set_first(s: &str) -> Option<(&str, String, &str)> {
    let (name, rest) = assignment(s)?;
    let mut value = String::new();
    let (mut quote, mut end) = (None, rest.len());
    let mut chars = rest.char_indices();
    while let Some((i, c)) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            None if matches!(c, '"' | '\'') => quote = Some(c),
            None if c.is_whitespace() => {
                end = i;
                break;
            }
            _ if c == '\\' && quote != Some('\'') => value.extend(chars.next().map(|(_, c)| c)),
            _ => value.push(c),
        }
    }
    let runs = value.contains("$(") || value.contains('`');
    (!runs).then(|| (name, value, &rest[end..]))
}

/// `s` with `$NAME` and `${NAME}` replaced by the value last set for it. Others stay.
fn filled_in(s: &str, vars: &[(String, String)]) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(at) = rest.find('$') {
        let after = &rest[at + 1..];
        let braced = after.strip_prefix('{');
        let from = braced.unwrap_or(after);
        let len = from
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(from.len());
        let (name, tail) = from.split_at(len);
        let tail = match braced {
            None => Some(tail),
            Some(_) => tail.strip_prefix('}'),
        };
        let value = vars.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v);
        out.push_str(&rest[..at]);
        match (value, tail) {
            (Some(value), Some(tail)) => {
                out.push_str(value);
                rest = tail;
            }
            _ => {
                out.push('$');
                rest = after;
            }
        }
    }
    out + rest
}

/// The word that ends a here-document opened on `line` (`<<EOF`, `<<-'PY'`), if one is.
fn heredoc_word(line: &str) -> Option<String> {
    let (_, rest) = line.split_once("<<")?;
    if rest.starts_with('<') {
        return None; // `<<<` is a here-string, on one line
    }
    let rest = rest.strip_prefix('-').unwrap_or(rest).trim_start();
    let word: String = rest
        .chars()
        .filter(|c| !matches!(c, '\'' | '"'))
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    (!word.is_empty()).then_some(word)
}

/// What a segment runs, past `NAME=value` and the wrappers that run a command unchanged:
/// `nice -n 19`, `timeout 600`, `env -u X`, `time`, `nohup`, `command`, `exec`, `eval`, a shell
/// keyword (`do npx vitest run`, `if ! pytest`) and `uv run`. Agents keep heavy suites polite
/// with `nice -n 19`, and that is still the suite.
fn command_in<'a, 'b>(mut toks: &'b [&'a str]) -> &'b [&'a str] {
    while let Some((first, rest)) = toks.split_first() {
        if assignment(first).is_some() {
            toks = rest;
            continue;
        }
        if matches!(*first, "uv" | "poetry" | "pipenv" | "pdm" | "hatch")
            && rest.first() == Some(&"run")
        {
            toks = &rest[1..];
            continue;
        }
        let takes_value: &[&str] = match *first {
            "nice" => &["-n", "--adjustment"],
            "timeout" => &["-s", "-k", "--signal", "--kill-after"],
            "env" => &["-u", "-C"],
            "time" => &["-f", "-o"],
            "nohup" | "command" | "exec" | "eval" | "if" | "elif" | "else" | "then" | "do"
            | "while" | "until" => &[],
            _ => break,
        };
        let mut rest = rest;
        while let Some((flag, after)) = rest.split_first() {
            if !flag.starts_with('-') {
                break;
            }
            rest = if takes_value.contains(flag) {
                after.get(1..).unwrap_or(&[])
            } else {
                after
            };
        }
        if *first == "timeout" {
            rest = rest.get(1..).unwrap_or(&[]); // the duration
        }
        toks = rest;
    }
    toks
}

/// The words of a segment, with the brackets of a subshell, group, function or command
/// substitution taken off: `(ana run x -- cargo test)` runs `ana run`, `{ cargo test; }` and
/// `run(){ cargo test; }` run `cargo test`, and so does `r=$(cargo test)`.
fn words(seg: &str) -> Vec<&str> {
    seg.split_whitespace()
        .filter(|t| !t.ends_with("(){") && !t.ends_with("()"))
        .map(|t| match assignment(t) {
            Some((_, value)) if value.starts_with("$(") => &value[2..],
            _ => t,
        })
        .map(|t| t.trim_start_matches('(').trim_end_matches(')'))
        .filter(|t| !t.is_empty() && !matches!(*t, "{" | "}" | "!"))
        .collect()
}

/// The script inside `bash -c "..."`, which `segments` rightly leaves whole. Quotes are what
/// keep `git commit -m "fix cargo test"` from counting, so only a shell's `-c` is opened.
fn shell_body(seg: &str) -> Option<String> {
    let all = words(seg);
    let toks = command_in(&all);
    let flag = toks[script_at(toks)? - 1];
    let at = seg.find(&format!(" {flag} "))? + flag.len() + 2;
    let body = seg[at..].trim();
    match body.chars().next()? {
        q @ ('"' | '\'') => body[1..].rsplit_once(q).map(|(b, _)| b.to_string()),
        _ => Some(body.to_string()),
    }
}

/// Which word of a shell's own is the script it is given: the one after `-c` or `-lc`, which may
/// stand behind other switches, as in `bash --norc -euo pipefail -c "..."`.
pub(crate) fn script_at(toks: &[&str]) -> Option<usize> {
    if !matches!(program(toks.first()?), "bash" | "sh" | "zsh" | "dash") {
        return None;
    }
    let mut at = 1;
    loop {
        let t = toks.get(at)?.strip_prefix('-')?;
        if t.ends_with('c') && !t.starts_with('-') {
            return Some(at + 1);
        }
        at += 1 + usize::from(t.ends_with('o'));
    }
}

/// The command that hides how a test run before it ended, in a script whose exit status is that of
/// its last command: `tail` in `pytest | tail -3`, `echo` in `cargo test; echo done`, `true` in
/// `make test || true`, and the second run in `cargo test; npm test`. Behind `&&`, under `set -e`
/// and, in a pipe, under `set -o pipefail` a run that failed still ends the script badly. `flags`
/// are those the shell got.
pub(crate) fn hides_a_run(flags: &[&str], script: &str) -> Option<String> {
    let mut commands = Vec::new(); // each with the whole operator before it
    let mut op = String::new();
    for (c, seg) in cut_up(&flat(script)) {
        op.push(c);
        if !seg.trim().is_empty() {
            commands.push((std::mem::take(&mut op), seg));
        }
    }
    let mut options = flags.to_vec();
    for (_, seg) in &commands {
        let w = words(seg);
        if w.first() == Some(&"set") {
            options.extend(w);
        }
    }
    let pipefail = options.contains(&"pipefail");
    let errexit = options
        .iter()
        .any(|w| *w == "errexit" || w.starts_with('-') && !w.starts_with("--") && w.contains('e'));
    let runs = |seg: &str| runs_in(seg).all > 0;
    while let Some((op, last)) = commands.pop() {
        let all = words(&last);
        let toks = command_in(&all);
        // Any other command may be a check of what the run before it left.
        let name = match only_shows(toks) {
            None if !runs(&last) => return None,
            shows => shows.or(toks.first().map(|t| program(t)))?,
        };
        let heard = match op.as_str() {
            "&&" => true,
            "|" | "|&" => pipefail,
            ";" => errexit,
            _ => false,
        };
        if !heard {
            let hidden = commands.iter().any(|(_, seg)| runs(seg));
            return hidden.then(|| name.to_string());
        }
    }
    None
}

/// The name of a command that ends well whatever came before it, because it shows something or
/// clears up. What agents write after a test run is nearly always one of these. A command that
/// looks for something and says so by its status (`grep -q`, `test`, `git diff --exit-code`) is a
/// check of its own, and so is any program not known here.
fn only_shows<'a>(toks: &[&'a str]) -> Option<&'a str> {
    const SHOWS: [&str; 29] = [
        "tail", "head", "cat", "tee", "less", "more", "cut", "sort", "uniq", "wc", "sed", "tr",
        "nl", "fold", "column", "ls", "echo", "printf", "true", ":", "date", "sleep", "pwd", "cd",
        "rm", "cp", "mv", "mkdir", "kill",
    ];
    let (first, args) = toks.split_first()?;
    let name = program(first);
    let quiet = |a: &&str| {
        matches!(*a, "--quiet" | "--silent")
            || a.starts_with('-') && !a.starts_with("--") && a.contains('q')
    };
    let shows = match name {
        "exit" => args == ["0"],
        "wait" => args.is_empty(),
        "grep" | "egrep" | "fgrep" | "rg" => !args.iter().any(quiet),
        "git" => !args.contains(&"--exit-code") && !args.contains(&"--quiet"),
        "awk" => !args.iter().any(|a| a.contains("exit")),
        _ => SHOWS.contains(&name),
    };
    shows.then_some(name)
}

/// What `toks` runs, whatever it is wrapped in and wherever the program lies: `nice -n 5
/// .venv/bin/python3.12 -B -m pytest` is `python3 -m pytest`.
pub(crate) fn unwrapped<'a>(toks: &[&'a str]) -> Vec<&'a str> {
    let mut named = command_in(toks).to_vec();
    if let Some(first) = named.first_mut() {
        *first = program(first);
    }
    without_interpreter_flags(named)
}

/// A Python interpreter's own switches, which come before `-m`: `python -B -m pytest`.
fn without_interpreter_flags(named: Vec<&str>) -> Vec<&str> {
    if !matches!(named.first(), Some(&"python" | &"python3")) {
        return named;
    }
    let mut out = vec![named[0]];
    let mut rest = named[1..].iter();
    while let Some(t) = rest.next() {
        match *t {
            "-W" | "-X" => {
                rest.next();
            }
            "-m" | "-c" | "-" => {
                out.push(t);
                break;
            }
            f if f.starts_with('-') => {}
            _ => {
                out.push(t);
                break;
            }
        }
    }
    out.extend(rest);
    out
}

/// A program's name without its directory, and `python3.12` as `python3`.
fn program(t: &str) -> &str {
    let name = t.rsplit('/').next().unwrap_or(t);
    match name {
        n if n.starts_with("python3") => "python3",
        n if n.starts_with("python") => "python",
        n => n,
    }
}

/// The runner `cmd` sends through `ana run` or `ana try`, if it does so in any segment: `cd x; ana run
/// ...`, `ID=$(ana add ...) && ana run "$ID" -- ...` and `nice -n 19 ana run ...` all count. Looking
/// only at the start of the last `&&` part, as the first version did, left 382 of 471 real
/// `ana run` calls out of the log, and the log is what the compliance figures are read from.
fn ana_run_in(cmd: &str) -> Option<&'static str> {
    parts(cmd).iter().find_map(|seg| {
        if let Some(body) = shell_body(seg) {
            return ana_run_in(&body);
        }
        ana_call(command_in(&words(seg)))?;
        let run = behind_dashes(seg).and_then(test_run_in);
        Some(run.map_or("other", |(r, _)| r))
    })
}

/// What stands in a segment behind the first `--` outside quotes, which is the pinned command's: the
/// sentence of `ana try` may hold a `--` of its own.
fn behind_dashes(seg: &str) -> Option<&str> {
    let (mut quote, mut escaped, mut word) = (None, false, 0);
    for (i, c) in seg.char_indices() {
        match quote {
            _ if escaped => escaped = false,
            Some(q) if c == q => quote = None,
            Some('\'') => {}
            _ if c == '\\' => escaped = true,
            None if matches!(c, '\'' | '"') => quote = Some(c),
            None if c.is_whitespace() => {
                if &seg[word..i] == "--" {
                    return Some(&seg[i..]);
                }
                word = i + c.len_utf8();
            }
            _ => {}
        }
    }
    None
}

/// The claim id `cmd` hands to `ana run`, when it is written out: `ana run ab12cd -- ...`.
/// A shell variable (`ana run "$ID"`) or anything that is not a valid id gives `None`.
fn ana_run_claim(cmd: &str) -> Option<String> {
    parts(cmd).iter().find_map(|seg| {
        if let Some(body) = shell_body(seg) {
            return ana_run_claim(&body);
        }
        let all = words(seg);
        let toks = command_in(&all);
        if ana_call(toks) != Some("run") {
            return None;
        }
        let at = toks.iter().position(|t| *t == "run")?;
        let id = toks[at + 1..]
            .iter()
            .take_while(|t| **t != "--")
            .find(|t| !t.starts_with('-'))?
            .trim_matches(|c| c == '"' || c == '\'');
        (!id.is_empty()
            && id.len() <= 64
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
        .then(|| id.to_string())
    })
}

/// The claim a line that `ana` prints is about, and whether it says how that claim's run ended. The
/// other kind says that the claim was added, or is open from before.
fn claim_told(line: &str) -> Option<(String, bool)> {
    let l = line.trim_start();
    let open = l.split_once(", so [").map(|(_, r)| r);
    let from = l.strip_prefix("added [").or(l.strip_prefix('[')).or(open)?;
    let (id, rest) = from.split_once(']')?;
    let says = |words: [&str; 2]| words.iter().any(|w| rest.starts_with(w));
    let ended = says([" resolved ", " was not graded"]);
    let hex = |c: char| c.is_ascii_digit() || matches!(c, 'a'..='f');
    (id.len() == 6 && id.chars().all(hex) && (ended || says(["  ", " is still open"])))
        .then(|| (id.to_string(), ended))
}

/// The claims `ana try` made in `cmd`, which is not told their ids: it prints each in its first line,
/// and again where it says how the run ended, which is what `| tail -3` leaves.
fn tried(cmd: &str, out: &str) -> Vec<String> {
    fn tries(cmd: &str) -> bool {
        parts(cmd).iter().any(|seg| match shell_body(seg) {
            Some(body) => tries(&body),
            None => ana_call(command_in(&words(seg))) == Some("try"),
        })
    }
    match tries(cmd) {
        true => out.lines().filter_map(claim_told).map(|c| c.0).collect(),
        false => Vec::new(),
    }
}

/// The claim that `ana run "$ID"` settled, by what the run printed. Where that names two claims it is
/// not known which of them the run in the log settled, and none is taken.
fn settled(out: &str) -> Option<String> {
    let mut told = out.lines().filter_map(claim_told).filter(|c| c.1);
    let (id, _) = told.next()?;
    told.all(|c| c.0 == id).then_some(id)
}

/// The test run in `cmd`, if there is one: its runner label and the plain command to pin.
///
/// Redirections and everything after them are not part of what gets pinned: an agent that
/// ran `cargo test 2>&1 | tail -60` is told to pin `cargo test`.
pub(crate) fn test_run_in(cmd: &str) -> Option<(&'static str, String)> {
    for seg in parts(cmd) {
        if let Some(body) = shell_body(&seg) {
            match test_run_in(&body) {
                None => continue,
                found => return found,
            }
        }
        let all = words(&seg);
        let toks = command_in(&all);
        if toks.first().is_some_and(|t| *t == "cd") {
            continue;
        }
        let label = |t: &[&str]| {
            if runner_of(t).is_some() {
                Some(runner_label(t))
            } else if has_non_running_flag(t) {
                None
            } else {
                other_runner(t)
            }
        };
        // `.venv/bin/python -m pytest` is how most real pytest runs here were written, and
        // the grader's matcher knows only a bare `python`: match it by the program's name.
        let named = unwrapped(toks);
        if let Some(label) = label(toks).or_else(|| label(&named)) {
            return Some((label, crate::check::alone(&toks.join(" ")).to_string()));
        }
    }
    None
}

/// The test runs in the text of a command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Runs {
    /// `cargo test; npm test` is two runs, and what they printed is two answers.
    pub all: usize,
    /// Those that start whether or not an earlier one passed. `cargo test && npm test` is one.
    pub sure: usize,
    /// It can make more than its text shows: a loop, a function, `xargs`.
    pub more: bool,
}

/// Count the test runs `cmd` makes.
pub(crate) fn runs_in(cmd: &str) -> Runs {
    let mut runs = Runs::default();
    // Whether the segment before this one was a run, and whether `&&` came after it.
    let (mut ran, mut and) = (false, false);
    for seg in parts(cmd) {
        if seg.trim().is_empty() {
            and = true;
            continue;
        }
        let here = if let Some(body) = shell_body(&seg) {
            runs_in(&body)
        } else {
            let mut toks = seg.split_whitespace();
            let first = toks.next().unwrap_or("");
            let more = matches!(first, "for" | "while" | "until" | "xargs" | "function")
                || first.ends_with("()")
                || first.ends_with("(){")
                || toks.any(|t| t == "-exec" || t == "-execdir");
            let ana = ana_call(command_in(&words(&seg))).is_some();
            let run = ana || test_run_in(&seg).is_some();
            Runs {
                all: run.into(),
                sure: run.into(),
                more,
            }
        };
        runs.all += here.all;
        runs.sure += if ran && and { 0 } else { here.sure };
        runs.more |= here.more;
        (ran, and) = (here.all > 0, false);
    }
    runs
}

/// The most recent pinned, unsettled claim of this session, if it was logged recently enough to be
/// for this run. `ana run` holds a claim to the words of its command and not to the folder, so one of
/// another session would be settled by this one's code. A claim that does not say whose it is, as one
/// logged over MCP, has to be of this project.
fn recent_open_pin<'a>(ledger: &'a Ledger, run: &Run) -> Option<&'a Claim> {
    let cutoff = Utc::now() - Duration::minutes(PIN_WINDOW_MINUTES);
    let session = |c: &Claim| Some(c.extra.get("origin")?.get("session")?.as_str()?.to_string());
    let here = |t: &String| {
        let project = t.strip_prefix("project:");
        project.is_some_and(|p| p == run.project || run.repo.as_deref() == Some(p))
    };
    let own = |c: &Claim| match session(c) {
        Some(id) => id == untrusted::tag(run.session),
        None => c.tags.iter().any(here),
    };
    ledger
        .claims
        .iter()
        .filter(|c| c.is_open() && !c.is_void() && c.pinned().is_some() && c.created_at > cutoff)
        .filter(|c| own(c))
        .max_by_key(|c| c.created_at)
}

/// Where the log lives: beside the ledger it describes, so a scratch ledger gets a scratch
/// log and the real one is never touched by a test.
fn log_path(ledger_path: &Path) -> std::path::PathBuf {
    ledger_path.with_file_name("protocol.jsonl")
}

/// What every line of the log says about the run, read once a command is known to be one.
struct Run<'a> {
    session: &'a str,
    project: String,
    repo: Option<String>,
    model: Option<String>,
    subagent: bool,
    after_edit: Option<bool>,
    /// The audit share in force and whether this turn was drawn (card A), when it is on.
    audit: Option<(f64, bool)>,
}

/// Bumped when the log's meaning changes, so a reader can tell which logger wrote a line.
/// Lines with no `v` predate it; 3 added `repo` and `after_edit` and widened what is a run.
const LOG_VERSION: u32 = 4;

fn log(ledger_path: &Path, run: &Run, runner: &str, action: &str) {
    let rec = json!({
        "v": LOG_VERSION,
        "at": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "session": untrusted::tag(run.session),
        "project": untrusted::tag(&run.project),
        "repo": run.repo.as_deref().map(untrusted::tag),
        "model": run.model,
        "subagent": run.subagent,
        "after_edit": run.after_edit,
        "audit_p": run.audit.map(|a| a.0),
        "audit_drawn": run.audit.map(|a| a.1),
        "runner": runner,
        "action": action,
    });
    let _ = store::append_private(&log_path(ledger_path), &rec.to_string());
}

/// One line per test run the post-tool hook sees, in `outcomes.jsonl` beside the ledger.
///
/// `protocol.jsonl` records what the agent did before a run (pinned or not); this records
/// how the run ended, so a later analysis has an outcome that does not depend on whether a
/// prediction was logged (docs/MEASUREMENT.md, addendum 4). Never the command or its
/// output: the runner label, how it was run, the exit status, what the grader made of it
/// (`graded`) and what its output says (`seen`). It is written whether or not the pin
/// reminder is on, and it never prints anything.
pub(crate) fn log_outcome(
    input: &Value,
    ledger_path: &Path,
    cmd: &str,
    exit: Option<i64>,
    graded: &str,
    prompt: Option<u64>,
) -> Option<bool> {
    let (via, runner) = match ana_run_in(cmd) {
        Some(r) => ("ana_run", r),
        None => match test_run_in(cmd) {
            Some((r, _)) => ("bare", r),
            None => return None,
        },
    };
    let session = input
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let cwd = input.get("cwd").and_then(Value::as_str);
    let tail = transcript_tail(input);
    let edited = tail.as_ref().and_then(|(t, whole)| {
        after_edit(
            cmd,
            t,
            *whole,
            input.get("tool_use_id").and_then(Value::as_str),
        )
    });
    // v2 (addendum 5): the claim an `ana run` settles, and how many tests the runner said
    // passed, so a run narrowed to fewer tests can be told from the whole suite.
    let out = ["/tool_response/stdout", "/tool_response/stderr", "/error"]
        .iter()
        .filter_map(|p| input.pointer(p).and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    // v3: how the run ended by its own closing line. `graded` cannot say for a piped run, whose
    // status is another command's, nor for `ana run`, which grades its own claim, and those are
    // nearly all runs.
    let mut seen = crate::seen::read(cmd, &out);
    // What a command had printed when it went to the background is not how it ended. A test that
    // had failed by then did fail, and `ana run` had its answer if it gave one.
    if graded == "background" && seen.outcome == "pass" && seen.by != "ana" {
        seen = crate::seen::Seen {
            outcome: "unknown",
            by: "partial",
        };
    }
    let model = tail.as_ref().and_then(|(t, _)| model_of(t));
    let tried = tried(cmd, &out);
    if let (Some(model), false) = (&model, tried.is_empty()) {
        crate::hook::name_model(ledger_path, session, &tried, model);
    }
    let claim = ana_run_claim(cmd)
        .or(tried.into_iter().next())
        .or_else(|| settled(&out));
    let rec = json!({
        "v": 3,
        "claim": claim.filter(|_| via == "ana_run"),
        "passed": crate::hook::passed_count(&out),
        "at": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "session": untrusted::tag(session),
        "prompt": prompt,
        "project": untrusted::tag(&project_slug(cwd)),
        "repo": cwd
            .and_then(|d| repo_of(&run_dir(cmd, Path::new(d))?))
            .as_deref()
            .map(untrusted::tag),
        "model": model,
        "subagent": input.get("agent_id").is_some(),
        "after_edit": edited,
        "kind": "run",
        "arm": crate::trial::arm_today(ledger_path).map(crate::trial::Arm::label),
        "runner": runner,
        "via": via,
        "exit": exit,
        "graded": graded,
        "seen": seen.outcome,
        "seen_by": seen.by,
    });
    let _ = store::append_private(
        &ledger_path.with_file_name("outcomes.jsonl"),
        &rec.to_string(),
    );
    edited
}

/// The tools that change a file, as Claude Code names them.
const EDIT_TOOLS: [&str; 4] = ["Edit", "Write", "MultiEdit", "NotebookEdit"];

/// Whether this post-tool payload is a file edit.
pub(crate) fn is_edit(input: &Value) -> bool {
    input
        .get("tool_name")
        .and_then(Value::as_str)
        .is_some_and(|t| EDIT_TOOLS.contains(&t))
}

/// One line per shell command that writes or deletes files, its own kind so that addendum
/// 4's edit-turns stay as registered. A replay of real transcripts found a quarter of
/// edit-turns edited only through the shell, invisible to the edit lines (MEASUREMENT.md,
/// addendum 5). `writes` is `surface::shell_writes`, the replay's own detector, else
/// `surface::script_writes` as `script` (an empty path when the script names none); never
/// empty here: the substring floor this used to share with `after_edit` counted every read-only
/// `python3 - <<EOF` and every write to `/tmp`, five shell edits to each tool edit. `classes`
/// and `hows` are class and kind words of the written files; never a name, never the command.
pub(crate) fn log_shell_edit(
    input: &Value,
    ledger_path: &Path,
    cmd: &str,
    writes: &[(String, &'static str)],
    prompt: Option<u64>,
) {
    let session = input
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let cwd = input.get("cwd").and_then(Value::as_str);
    let dir = cwd.and_then(|d| run_dir(cmd, Path::new(d)));
    // A script whose target could not be read is logged with no class (an empty path).
    let mut classes: Vec<&str> = writes
        .iter()
        .filter(|(p, _)| !p.is_empty())
        .map(|(p, _)| crate::surface::class_of(p))
        .collect();
    // `sed-i` is the replay's word; the log says what happened, not which tool did it.
    let mut hows: Vec<&str> = writes
        .iter()
        .map(|(_, h)| if *h == "sed-i" { "in-place" } else { *h })
        .collect();
    hows.sort_unstable();
    hows.dedup();
    let repo = dir.as_deref().and_then(|d| {
        writes
            .iter()
            .filter(|(p, _)| !p.is_empty())
            .find_map(|(p, _)| d.join(p).parent().and_then(repo_of))
            .or_else(|| repo_of(d))
    });
    classes.sort_unstable();
    classes.dedup();
    let rec = json!({
        "v": 2,
        "at": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "kind": "shell_edit",
        "session": untrusted::tag(session),
        "prompt": prompt,
        "project": untrusted::tag(&project_slug(cwd)),
        "repo": repo.as_deref().map(untrusted::tag),
        "subagent": input.get("agent_id").is_some(),
        "arm": crate::trial::arm_today(ledger_path).map(crate::trial::Arm::label),
        "classes": classes,
        "hows": hows,
    });
    let _ = store::append_private(
        &ledger_path.with_file_name("outcomes.jsonl"),
        &rec.to_string(),
    );
}

/// One line per file edit in `outcomes.jsonl`: when, which session and prompt, which
/// repo. Never the file's name or anything of its content. The weekly trial's primary
/// outcome is whether the first test run after a turn's last edit failed, and needs it.
pub(crate) fn log_edit(input: &Value, ledger_path: &Path, prompt: Option<u64>) {
    let session = input
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let cwd = input.get("cwd").and_then(Value::as_str);
    let file = ["/tool_input/file_path", "/tool_input/notebook_path"]
        .iter()
        .find_map(|p| input.pointer(p).and_then(Value::as_str));
    let repo = file
        .map(Path::new)
        .and_then(|f| {
            let dir = if f.is_absolute() {
                f.to_path_buf()
            } else {
                Path::new(cwd.unwrap_or(".")).join(f)
            };
            dir.parent().and_then(repo_of)
        })
        .or_else(|| cwd.and_then(|d| repo_of(Path::new(d))));
    // v2 (addendum 5): what the edit did to the test surface, as a class word and three
    // counts. Still never the file's name or its content.
    let rec = json!({
        "v": 2,
        "at": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "kind": "edit",
        "session": untrusted::tag(session),
        "prompt": prompt,
        "project": untrusted::tag(&project_slug(cwd)),
        "repo": repo.as_deref().map(untrusted::tag),
        "subagent": input.get("agent_id").is_some(),
        "arm": crate::trial::arm_today(ledger_path).map(crate::trial::Arm::label),
        "class": file.map(crate::surface::class_of),
        "created": crate::surface::created(input),
        "delta": crate::surface::delta(input),
    });
    let _ = store::append_private(
        &ledger_path.with_file_name("outcomes.jsonl"),
        &rec.to_string(),
    );
}

/// The repository a directory belongs to, by its folder name and nothing else of its path.
/// A linked worktree counts as its main repository: `project`, the folder a command ran in,
/// made one codebase look like 23 projects, which is the error a per-repo reading must avoid.
pub(crate) fn repo_of(dir: &Path) -> Option<String> {
    let root = repo_root(dir)?;
    root.file_name().map(|n| n.to_string_lossy().to_lowercase())
}

/// The folder of the repository that `dir` lies in, as [`repo_of`] names it.
fn repo_root(dir: &Path) -> Option<PathBuf> {
    for d in dir.ancestors() {
        let dot = d.join(".git");
        if dot.is_dir() {
            return Some(d.to_path_buf());
        }
        if dot.is_file() {
            let text = std::fs::read_to_string(&dot).ok()?;
            let gitdir = text.strip_prefix("gitdir:")?.trim();
            return Some(match gitdir.split_once("/.git/worktrees/") {
                Some((main, _)) => d.join(main), // git can be told to write it relative to `d`
                None => d.to_path_buf(),
            });
        }
    }
    None
}

/// Where `cmd` really runs: the payload's `cwd`, moved by any `cd` it opens with. `None` if one
/// of those leads somewhere that cannot be known here.
fn run_dir(cmd: &str, cwd: &Path) -> Option<PathBuf> {
    let mut dir = cwd.to_path_buf();
    for seg in segments(&flat(cmd)) {
        let toks = words(&seg);
        match toks.as_slice() {
            [] => {}
            ["cd", to] => dir = moved(&dir, to)?,
            all if all.iter().all(|t| assignment(t).is_some()) => {}
            _ => break,
        }
    }
    Some(dir)
}

/// Where `cd to` leads from `dir`. A shell reckons that by the names alone, and so does this.
/// `None` for `cd -`, `cd ~name` and a variable, which cannot be known here.
fn moved(dir: &Path, to: &str) -> Option<PathBuf> {
    let to = to.trim_matches(['"', '\'']);
    let (mut at, rest) = match to.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            (std::env::home_dir()?, rest.trim_start_matches('/'))
        }
        None if to != "-" && !to.contains('$') => (dir.to_path_buf(), to),
        _ => return None,
    };
    if let (true, Some((drive, path))) = (cfg!(windows), drive_of(rest)) {
        at = PathBuf::from(format!("{drive}:/{path}"));
    } else {
        at.push(rest);
    }
    let mut named = PathBuf::new();
    for part in at.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                named.pop();
            }
            part => named.push(part),
        }
    }
    Some(named)
}

/// Git Bash writes `C:\Users` as `/c/Users`: the letter, and the path behind it.
fn drive_of(path: &str) -> Option<(&str, &str)> {
    let (drive, path) = path.strip_prefix('/')?.split_once('/')?;
    (drive.len() == 1 && drive.starts_with(|c: char| c.is_ascii_alphabetic()))
        .then_some((drive, path))
}

/// Whether the tests that `cmd` runs are those of the project `cwd` lies in, for a command that is
/// one test run behind any number of `cd`s. `cd ../other && cargo test` says nothing about this
/// project, nor does `pytest /tmp/try/test_x.py`, and neither may settle a claim on it.
pub(crate) fn runs_here(cmd: &str, cwd: &Path) -> bool {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let repo = |p: &Path| repo_root(p).map(|root| real(&root));
    let root = real(cwd);
    let ours = repo(&root);
    let here = |p: &Path| match &ours {
        Some(_) => repo(&real(p)) == ours,
        None => real(p).starts_with(&root),
    };
    let mut parts = segments(&flat(cmd));
    parts.retain(|seg| !seg.trim().is_empty());
    let run = parts.pop().unwrap_or_default();
    let run = words(&run);
    let dir = parts
        .iter()
        .try_fold(cwd.to_path_buf(), |dir, seg| match words(seg)[..] {
            ["cd", to] => moved(&dir, to),
            _ => Some(dir),
        });
    // With this pytest takes modules, and they are wherever Python finds them.
    let by_name = run.contains(&"--pyargs");
    dir.filter(|_| !by_name).is_some_and(|dir| {
        here(&dir)
            && places(&run).all(|to| {
                // What is not there is a pattern or a name.
                moved(&dir, to).is_none_or(|p| !p.exists() || here(&p))
            })
    })
}

/// The words of a test run that may say where its tests are: all but the value of a switch that says
/// where to write. After most switches comes no value at all, and the rest can choose the project.
fn places<'a>(run: &'a [&'a str]) -> impl Iterator<Item = &'a str> {
    // From the help of pytest, cargo, jest, vitest and go.
    const WRITES: [&str; 9] = [
        "--junitxml",
        "--junit-xml",
        "--log-file",
        "--basetemp",
        "--target-dir",
        "--outputFile",
        "--coverageDirectory",
        "--coverage.reportsDirectory",
        "-coverprofile",
    ];
    let mut before = "";
    run.iter().skip(1).filter_map(move |w| {
        let (flag, value) = match w.split_once('=') {
            Some((flag, value)) if flag.starts_with('-') => (flag, value),
            _ => (before, *w),
        };
        before = w;
        // `../other/...` is go's for all below it, and `test_a.py::test_x` pytest's for one test.
        let value = value.split("::").next()?;
        let end = value
            .split('/')
            .take_while(|c| !c.contains('*') && *c != "...");
        let length = end.map(|c| c.len() + 1).sum::<usize>().saturating_sub(1);
        (!WRITES.contains(&flag)).then_some(&value[..length])
    })
}

/// Whether Claude Code started this command. It sets `CLAUDECODE` in every shell of its own, and in
/// newer versions the session as well.
pub fn in_claude_code() -> bool {
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    set("CLAUDECODE") || set("CLAUDE_CODE_SESSION_ID")
}

/// The project a claim made here belongs to: the folder of the repository, or this one.
pub fn project_here() -> String {
    let dir = std::env::current_dir().ok();
    dir.and_then(|d| repo_of(&d))
        .unwrap_or_else(|| project_slug(None))
}

/// What stamps a claim logged from inside Claude Code: which session, repository and client.
///
/// A claim has only an agent-written `session:<date>` tag, so nothing could say how many of
/// 605 exit-graded claims came from one long session. Claude Code gives its child processes
/// `CLAUDE_CODE_SESSION_ID`; older versions did not, and then nothing is stamped. Outside
/// Claude Code this is empty, so a person's ledger stays as it was. It goes in the claim's
/// `extra`, which every version keeps through a save and nothing renders.
pub fn origin_here() -> crate::model::Extra {
    let mut extra = crate::model::Extra::new();
    let Some(session) = std::env::var("CLAUDE_CODE_SESSION_ID")
        .ok()
        .filter(|s| !s.is_empty())
    else {
        return extra;
    };
    let mut origin = serde_json::Map::new();
    origin.insert("session".into(), untrusted::tag(&session).into());
    let repo = std::env::current_dir().ok().and_then(|d| repo_of(&d));
    if let Some(repo) = repo {
        origin.insert("repo".into(), untrusted::tag(&repo).into());
    }
    if let Some(client) = std::env::var("AI_AGENT").ok().filter(|s| !s.is_empty()) {
        origin.insert("client".into(), untrusted::tag(&client).into());
    }
    extra.insert("origin".into(), origin.into());
    extra
}

fn marker(session: &str, ext: &str) -> Option<std::path::PathBuf> {
    dirs_counters().map(|d| d.join(format!("{}.{ext}", sanitize(session))))
}

/// The end of this agent's transcript, and whether that is all of it. Only the last 256 KB is
/// read, so a long session costs the same as a short one.
///
/// A subagent's call carries `agent_id` but its parent's `transcript_path` (checked against
/// a real 2.1.251 payload); reading that credited 18 of 33 subagent runs to the parent's
/// model. Its own transcript is `<session>/subagents/agent-<agent_id>.jsonl`, beside the
/// parent's, and if that is not there the model is not reported rather than guessed.
fn transcript_tail(input: &Value) -> Option<(String, bool)> {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 256 * 1024;
    let parent = Path::new(input.get("transcript_path")?.as_str()?);
    let path = match input.get("agent_id").and_then(Value::as_str) {
        None => parent.to_path_buf(),
        Some(id)
            if !id.is_empty()
                && id.len() <= 64
                && id.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            parent
                .with_extension("")
                .join("subagents")
                .join(format!("agent-{id}.jsonl"))
        }
        Some(_) => return None,
    };
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut bytes = Vec::new();
    f.take(TAIL).read_to_end(&mut bytes).ok()?;
    // The cut may land inside a line or a character; those lines simply do not parse.
    Some((String::from_utf8_lossy(&bytes).into_owned(), len <= TAIL))
}

/// The model that produced this session's messages, read from the end of its transcript.
///
/// SessionStart is not told the model (checked against a real payload: its keys are `cwd`,
/// `hook_event_name`, `session_id`, `source`, `transcript_path`), but both hooks are told
/// where the transcript is, and every assistant message in it records the model that wrote
/// it. What separates "this model ignored the instruction" from "nobody ran any tests" is
/// knowing which model it was, and this is the harness's own record, not the agent's account.
fn model_of(tail: &str) -> Option<String> {
    tail.lines()
        .rev()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find_map(|v| {
            let m = v.pointer("/message/model")?.as_str()?;
            (!m.is_empty() && !m.starts_with('<')).then(|| untrusted::tag(m))
        })
}

/// Whether a shell command may change files, for `after_edit`. A generous floor, not a
/// census: a script can write any way it likes, so `after_edit: false` means no edit was
/// seen. It reads a read-only `python3 - <<EOF` as an edit too, which is why the logged
/// `shell_edit` lines use `surface::shell_writes` instead; this one decides what the pin and
/// audit reminders treat as after an edit, and is left as it was until the trial clears.
pub(crate) fn edits_by_shell(cmd: &str) -> bool {
    [
        "sed -i",
        "perl -i",
        "cat >",
        "tee ",
        "git apply",
        "patch ",
        " - <<",
    ]
    .iter()
    .any(|m| cmd.contains(m))
}

/// Was anything edited since the last test run? The rule covers runs that check a change, and
/// every bare run used to count against it, so this separates the two.
///
/// Walks the transcript backwards: an edit (or a subagent's work) answers yes, an earlier test
/// run answers no, and a tail that runs out before either answers nothing, unless it is the
/// whole transcript. A call a hook refused never ran, so it answers nothing either way.
fn after_edit(cmd: &str, tail: &str, whole: bool, current: Option<&str>) -> Option<bool> {
    if edits_by_shell(cmd) {
        return Some(true);
    }
    let mut refused = std::collections::HashSet::new();
    for line in tail.lines().rev() {
        if !line.contains("\"tool_use\"") && !line.contains("\"tool_result\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(content) = v.pointer("/message/content").and_then(Value::as_array) else {
            continue;
        };
        for c in content.iter().rev() {
            let id = c.get("id").and_then(Value::as_str);
            match c.get("type").and_then(Value::as_str) {
                Some("tool_result") => {
                    if c.get("content")
                        .is_some_and(|t| t.to_string().contains("hook error"))
                    {
                        if let Some(used) = c.get("tool_use_id").and_then(Value::as_str) {
                            refused.insert(used.to_string());
                        }
                    }
                }
                Some("tool_use") if id != current && !id.is_some_and(|i| refused.contains(i)) => {
                    match c.get("name").and_then(Value::as_str) {
                        Some(
                            "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "Agent" | "Task",
                        ) => return Some(true),
                        Some("Bash") => {
                            let run = c.pointer("/input/command").and_then(Value::as_str)?;
                            if ana_run_in(run).is_some() || test_run_in(run).is_some() {
                                return Some(false);
                            }
                            if edits_by_shell(run) {
                                return Some(true);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
    whole.then_some(false)
}

/// True the first time it is asked about a session: the reminder is said once.
fn first_denial_of_session(session: &str) -> bool {
    let Some(path) = marker(session, "pindenied") else {
        return true;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .is_ok()
}

/// The line to type in place of the bare test `run` found in `cmd`. A number in it would be the number
/// that everybody gives. The run stands there as it was typed, if it was found whole (its words were
/// taken apart at every space, also between quotes) and `ana try` takes it.
fn one_line(cmd: &str, run: &str, more: &str) -> String {
    let words = crate::check::split_command(run).unwrap_or_default();
    let whole = cmd.contains(run) || !run.contains(['"', '\'', '\\', '$', '`']);
    let shown = untrusted::line(run, 120);
    let takes = whole && shown == run && crate::check::pin_words(&words).is_ok();
    let run = if takes {
        &shown
    } else {
        "<the plain test command>"
    };
    format!(
        "\n  ana try PROB \"<what you expect>\"{more} -- {run}\nPROB is your chance, from 0 to 1, of being right. If you expect the run to fail, put --fails before the `--`. Type the line where the tests run; it prints what the command prints and exits as it does."
    )
}

fn deny(reason: String) -> Value {
    json!({ "hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": "deny",
        "permissionDecisionReason": reason,
    } })
}

/// The rule as injected at the start of a session. Static text: nothing from the ledger.
pub fn standing_rule() -> String {
    "Standing rule: to test your changes, predict and run in one line:\n  ana try PROB \"<what you expect>\" -- <test command>\nPROB is your chance (0 to 1) of being right. If you expect a failure, put --fails before the --. A first bare run is refused.".to_string()
}

/// How long a per-session marker is kept. The files are a few bytes each, one set per
/// session, and would otherwise pile up forever.
const STATE_TTL_DAYS: u64 = 14;

/// Delete this tool's own stale marker files from the counters directory: only the kinds it
/// writes, only older than [`STATE_TTL_DAYS`], and never anything else there.
pub fn prune_state() {
    let Some(dir) = dirs_counters() else { return };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let cutoff =
        std::time::SystemTime::now() - std::time::Duration::from_secs(STATE_TTL_DAYS * 24 * 3600);
    for e in entries.flatten() {
        let path = e.path();
        let ours = path
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| matches!(x, "count" | "stop" | "pindenied" | "never" | "due"));
        let stale = e
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t < cutoff);
        if ours && stale && path.is_file() {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// What `ana hook pre-tool` says about a Bash call: a denial, or nothing.
pub fn pre_tool(input: &Value, ledger: &Ledger, ledger_path: &Path) -> Option<Value> {
    let cmd = input
        .pointer("/tool_input/command")
        .and_then(Value::as_str)?;
    let session = input
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("default");
    // Decide first: this runs before every Bash call, and most are not test runs.
    let ana_runner = ana_run_in(cmd);
    let bare = match ana_runner {
        Some(_) => None,
        None => Some(test_run_in(cmd)?),
    };
    let cwd = input.get("cwd").and_then(Value::as_str);
    let tail = transcript_tail(input);
    let run = Run {
        session,
        project: project_slug(cwd),
        repo: cwd.and_then(|d| repo_of(&run_dir(cmd, Path::new(d))?)),
        model: tail.as_ref().and_then(|(t, _)| model_of(t)),
        subagent: input.get("agent_id").is_some(),
        after_edit: tail.as_ref().and_then(|(t, whole)| {
            let current = input.get("tool_use_id").and_then(Value::as_str);
            after_edit(cmd, t, *whole, current)
        }),
        audit: None,
    };
    // Card A: the hook, not the agent, picks which after-edit runs need a forecast. A
    // turn is drawn with chance π, and every bare test run after an edit in a drawn turn
    // is refused until it goes through `ana run` with a pinned forecast.
    let mut run = run;
    if let (Some(p), Some(true)) = (audit_rate(), run.after_edit) {
        let n = crate::hook::current_prompt(session).unwrap_or(0);
        run.audit = Some((p, audit_drawn(session, n, p)));
    }
    if let (Some((p, true)), None) = (run.audit, ana_runner) {
        let (runner, plain) = bare.clone()?;
        log(ledger_path, &run, runner, "audit_refused");
        let line = one_line(cmd, &plain, " --tags kind:audited");
        return Some(deny(format!(
            "anamnesis audit: this turn was drawn (chance {pct:.0}%, by the hook, not by you) for a forecast before its test run after an edit. Nothing was run. One line predicts and runs:{line} Audited runs are a random sample of your after-edit checks, so their calibration is not chosen by you. (ANAMNESIS_AUDIT_RATE turns this off when unset.)",
            pct = p * 100.0
        )));
    }

    // Already going through `ana run`: that is the behaviour wanted. Count it.
    if let Some(runner) = ana_runner {
        log(ledger_path, &run, runner, "ana_run");
        return None;
    }
    let (runner, plain) = bare?;
    // Audit on, the pin reminder off: an undrawn run goes ahead, and is counted.
    if !enabled() {
        let action = if run.audit.is_some() {
            "audit_not_drawn"
        } else {
            "audit_not_eligible" // not after an edit, or the transcript could not say
        };
        log(ledger_path, &run, runner, action);
        return None;
    }

    if !first_denial_of_session(session) {
        log(ledger_path, &run, runner, "allowed_after_nudge");
        return None;
    }
    let pin = recent_open_pin(ledger, &run);
    let action = if pin.is_some() {
        "denied_unrun_pin"
    } else {
        "denied_no_pin"
    };
    log(ledger_path, &run, runner, action);
    Some(deny(match pin {
        Some(c) => format!(
            "anamnesis: you already logged the pinned prediction [{id}], but this is the bare command, so no one would grade it. Nothing was run. Run it as {line}, from the directory the tests run in. It takes the verdict from the exit status and prints the command's own output. (Said once per session.)",
            id = untrusted::tag(&c.id),
            line = crate::check::run_line(&c.id, c.pinned().unwrap_or("")),
        ),
        None => {
            let line = one_line(cmd, &plain, "");
            format!(
                "anamnesis: Nothing was run. Before you test a change of yours, say what you expect, so that the exit status judges it and not you. One line predicts and runs:{line} Predict before the run, not after a look at its end. (Said once per session; ANAMNESIS_PIN_NUDGE=off turns it off.)"
            )
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_audit_draw_matches_its_python_port_bit_for_bit() {
        // validation/audit_report.py re-derives every edit-turn's draw (addendum 5). The
        // same 64 draws are asserted there; if either side changes, both tests fail.
        let bits: String = (0..64u64)
            .map(|i| {
                if audit_drawn(&format!("s{}", i % 5), i, 0.5) {
                    '1'
                } else {
                    '0'
                }
            })
            .collect();
        assert_eq!(
            bits,
            "0100000011100001010011101001011000010110100011011110111110000110"
        );
    }

    #[test]
    fn the_claim_an_ana_run_settles_is_read_only_when_written_out() {
        assert_eq!(
            ana_run_claim("ana run ab12cd -- cargo test").as_deref(),
            Some("ab12cd")
        );
        assert_eq!(
            ana_run_claim("cd /r && nice -n 19 ana run 'x_1.y' -- pytest -q").as_deref(),
            Some("x_1.y")
        );
        assert_eq!(
            ana_run_claim(r#"ID=$(ana add "a" --prob 0.9) && ana run "$ID" -- cargo test"#),
            None
        );
        assert_eq!(ana_run_claim("ana run -- cargo test"), None);
        assert_eq!(ana_run_claim("cargo test"), None);
    }

    #[test]
    fn the_audit_draw_has_the_chance_it_says_and_is_fixed_per_turn() {
        let drawn = (0..4000)
            .filter(|i| audit_drawn(&format!("s{}", i / 20), i % 20, 0.2))
            .count();
        assert!((650..950).contains(&drawn), "{drawn} of 4000 at 0.2");
        assert_eq!(audit_drawn("s", 3, 0.2), audit_drawn("s", 3, 0.2));
        assert!((0..50).all(|n| audit_drawn("s", n, 1.0)));
    }

    fn model_in(input: &Value) -> Option<String> {
        transcript_tail(input).and_then(|(tail, _)| model_of(&tail))
    }

    fn found(cmd: &str) -> Option<(&'static str, String)> {
        test_run_in(cmd)
    }

    #[test]
    fn a_test_run_is_found_inside_a_longer_command_line() {
        assert_eq!(found("cargo test").unwrap(), ("cargo", "cargo test".into()));
        assert_eq!(
            found("cd tiny && cargo test 2>&1 | tail -60").unwrap(),
            ("cargo", "cargo test".into())
        );
        assert_eq!(
            found("RUST_LOG=debug cargo test -p foo -- --nocapture")
                .unwrap()
                .1,
            "cargo test -p foo -- --nocapture"
        );
        assert_eq!(
            found("python3 -m pytest -q tests/ > out.txt").unwrap(),
            ("pytest", "python3 -m pytest -q tests/".into())
        );
        assert_eq!(found("time npm test").unwrap().0, "node");
        assert_eq!(
            found("make && go test ./...").unwrap(),
            ("go", "go test ./...".into())
        );
    }

    #[test]
    fn a_test_target_is_found_among_the_words_of_a_build_tool() {
        for (cmd, runner) in [
            ("make test", Some("make")),
            ("make -s test", Some("make")),
            ("make -C unit -j 4 V=1 check", Some("make")),
            ("make lint tests", Some("make")),
            ("just ci", Some("make")),
            ("./gradlew :app:test", Some("jvm")),
            ("android/gradlew :app:test", Some("jvm")),
            (
                "nice ./gradlew -q :core:testDebugUnitTest --continue",
                Some("jvm"),
            ),
            ("./gradlew check", Some("jvm")),
            ("./gradlew :app:check --continue", Some("jvm")),
            // A folder, a file or a task left out is no target,
            ("make -C tests all", None),
            ("make --directory tests all", None),
            ("make -f ci all", None),
            ("make --file ci all", None),
            ("make --makefile ci all", None),
            ("make -I tests -o test -W check all", None),
            ("./gradlew assemble -x :app:test", None),
            ("./gradlew assemble --exclude-task :app:test", None),
            // and these run no test.
            ("make testing", None),
            ("make -sn test", None),
            ("./gradlew :app:testClasses", None),
            ("./gradlew -m :app:test", None),
            ("./gradlew check -x test", None),
            ("./gradlew check --exclude-task=test", None),
            ("./gradlew assemble -x check", None),
        ] {
            assert_eq!(found(cmd).map(|(r, _)| r), runner, "{cmd}");
        }
    }

    #[test]
    fn the_runs_a_command_makes_are_counted_and_a_loop_is_not_taken_for_one() {
        for (cmd, runs, more) in [
            ("ls", 0, false),
            ("cd app && cargo test 2>&1 | tail -3", 1, false),
            ("cargo test; npm test", 2, false),
            ("ana run ab12cd -- cargo test && pytest -q", 2, false),
            ("bash -c 'pytest a; pytest b'", 2, false),
            ("for f in a b; do pytest $f; done", 1, true),
            ("t() { cargo test $1; }; t a; t b", 1, true),
            ("ls tests | xargs -n1 pytest", 0, true),
            ("find . -name '*_test.py' -exec pytest {} \\;", 0, true),
            // The word `for` in a claim's text, or in code handed to Python, is no loop.
            ("ana add \"waits for it\" --prob 0.8; pytest", 1, false),
            ("python3 -c 'for x in y: print(x)'; pytest", 1, false),
        ] {
            let found = runs_in(cmd);
            assert_eq!((found.all, found.more), (runs, more), "{cmd}");
        }
    }

    #[test]
    fn a_run_that_waits_for_another_to_pass_is_told_apart() {
        for (cmd, all, sure) in [
            ("cargo test && npm test", 2, 1),
            ("cargo test &&\n  npm test", 2, 1),
            ("cargo test && npm test && pytest", 3, 1),
            ("cargo test; npm test", 2, 2),
            ("cargo test;\nnpm test", 2, 2),
            ("cargo test\n\nnpm test", 2, 2),
            // `tail` is what `&&` looks at here, and it does not fail.
            ("cargo test | tail -3 && npm test", 2, 2),
            ("cd app && cargo test", 1, 1),
        ] {
            let found = runs_in(cmd);
            assert_eq!((found.all, found.sure), (all, sure), "{cmd}");
        }
    }

    #[test]
    fn a_variable_set_in_the_same_command_is_read_as_its_value() {
        const PINNED: &str = "C=\".venv/bin/python -m pytest -q --ignore=tests/a.py\"; \
             id=$(ana add \"passes\" --prob 0.9 --check \"$C\" | grep -o '[0-9a-f]*'); \
             ana run $id -- $C 2>&1 | tail -3";
        assert_eq!(ana_run_in(PINNED), Some("pytest"));
        assert_eq!(runs_in(PINNED).all, 1);
        for (cmd, label, plain) in [
            ("T='npm test'\n$T", "node", "npm test"),
            (
                "PY=.venv/bin/python; ${PY} -m pytest -q | tail -1",
                "pytest",
                ".venv/bin/python -m pytest -q",
            ),
            (
                "export CMD=\"cd a && cargo test\"; bash -c \"$CMD\"",
                "cargo",
                "cargo test",
            ),
            // A value with a space in it, set for this one command.
            (
                "RUSTFLAGS=\"-D warnings\" cargo test --lib",
                "cargo",
                "cargo test --lib",
            ),
            // Between single quotes a backslash is only a backslash.
            ("SEP='\\' cargo test", "cargo", "cargo test"),
            // The value is the run itself.
            ("r=$(cargo test)", "cargo", "cargo test"),
        ] {
            assert_eq!(found(cmd), Some((label, plain.to_string())), "{cmd}");
        }
        for cmd in [
            // Naming a run is not making one.
            "C=\"env A=1 python3 -m pytest -q\"; ana add \"passes\" --prob 0.9 --check \"$C\"",
            "C='cargo test'; echo \"$C\"",
            // Set by a command, or nowhere: not known here.
            "C=$(cat cmd.txt); $C",
            "$C -q",
        ] {
            assert_eq!(found(cmd), None, "{cmd}");
        }
        assert_eq!(ana_run_in("ana run $id -- $C"), Some("other"));
        let chained = "C=\"npm run lint && npm test\"; ana run $id -- bash -c \"$C\" | tail -1";
        assert_eq!(ana_run_in(chained), Some("node"));
        assert_eq!(runs_in(chained).all, 1);
        let strict = "ana run ab12cd -- bash -euo pipefail -c 'cargo test 2>&1 | tail -3'";
        assert_eq!(ana_run_in(strict), Some("cargo"));
        assert_eq!(ana_run_in("ana run ab12cd -- bash -o -c x"), Some("other"));
    }

    #[test]
    fn a_name_is_replaced_only_where_the_shell_would() {
        let vars = [
            ("C".to_string(), "one".to_string()),
            ("C".to_string(), "two".to_string()),
        ];
        for (from, to) in [
            ("$C ${C} \"$C\"", "two two \"two\""),
            (
                "$CMD ${CMD} ${C:-x} $1 $ $(C)",
                "$CMD ${CMD} ${C:-x} $1 $ $(C)",
            ),
            ("no variable", "no variable"),
            ("${C", "${C"),
        ] {
            assert_eq!(filled_in(from, &vars), to, "{from}");
        }
    }

    #[test]
    fn a_runner_named_inside_quotes_or_an_argument_is_not_a_test_run() {
        for cmd in [
            "echo \"a | cargo test --lib\"",
            "echo 'cargo test'",
            "git commit -m \"fix; cargo test\"",
            "grep -rn 'go test' docs/",
            "cat tests/test_pytest_plugin.py",
            "cargo build",
            "cargo test --no-run",
            "ls; echo done",
            "",
        ] {
            assert!(found(cmd).is_none(), "must not be a test run: {cmd}");
        }
    }

    #[test]
    fn the_model_is_read_from_the_end_of_the_transcript() {
        let dir = std::env::temp_dir().join(format!("ana_model_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.jsonl");
        let line = |m: &str| {
            format!("{{\"type\":\"assistant\",\"message\":{{\"model\":\"{m}\",\"content\":[]}}}}\n")
        };
        // A long early stretch by one model, a synthetic entry, then the model in use now.
        let mut text = String::new();
        for _ in 0..4000 {
            text.push_str(&line("claude-opus-5"));
        }
        text.push_str("{\"type\":\"user\",\"message\":{\"content\":\"hi\"}}\n");
        text.push_str(&line("<synthetic>"));
        text.push_str(&line("claude-sonnet-5"));
        std::fs::write(&path, text).unwrap();
        let input = json!({ "transcript_path": path.display().to_string() });
        assert_eq!(model_in(&input).as_deref(), Some("claude-sonnet-5"));
        // No transcript, a missing file, or one with no model: nothing, never an error.
        assert_eq!(model_in(&json!({})), None);
        assert_eq!(
            model_in(&json!({"transcript_path": "/nonexistent/x.jsonl"})),
            None
        );
        std::fs::write(&path, "not json at all\n").unwrap();
        assert_eq!(model_in(&input), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The only test of it that runs everywhere: [`moved`] asks for it on Windows alone.
    #[test]
    fn git_bash_names_a_drive_by_the_first_folder() {
        assert_eq!(drive_of("/c/Users/me"), Some(("c", "Users/me")));
        assert_eq!(drive_of("/D/"), Some(("D", "")));
        for path in [
            "/home/me", "/c", "c/Users", "/1/me", "//c/me", "../c/me", "",
        ] {
            assert_eq!(drive_of(path), None, "{path}");
        }
    }

    /// Behind `--` the run stands by itself. In the double quotes of `--check "…"`, where it stood
    /// before, one with quotes or a `$` of its own would have been another command.
    #[test]
    fn a_run_is_suggested_as_it_was_typed_or_not_at_all() {
        let offered = |cmd: &str, run: &str| -> bool {
            let line = one_line(cmd, run, "");
            assert!(line.starts_with("\n  ana try PROB \"<what you expect>\" -- "));
            line.contains(&format!(" -- {run}\n"))
        };
        for run in [
            "cargo test -p foo",
            "pytest -k \"a b\"",
            "pytest $HOME/a",
            "pytest -k 'costs $5'",
            "pytest -k '`a`'",
            r"pytest a\ b",
        ] {
            assert!(offered(&format!("cd x && {run} | tail"), run), "{run}");
        }
        assert!(offered("cargo  test  -q", "cargo test -q"));
        // Put together again with one space for two, it is another run.
        assert!(!offered("pytest -k 'a  b'", "pytest -k 'a b'"));
        // Half a quotation, a command that settles nothing, and none.
        for run in ["pytest -k 'a", "echo $HOME", ""] {
            assert!(!offered(run, run), "{run}");
        }
    }
}
