//! `ana` — the command-line face of Anamnesis.
//!
//! A deliberately small surface: record a belief, revise it, resolve it, and
//! then look in the mirror. Beliefs come in two flavours — **binary** (a yes/no
//! proposition with a probability) and **numeric** (a quantity with a credible
//! interval). Every command also speaks `--json`, so an agent, script, or future
//! UI can drive it without scraping prose.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use chrono::{NaiveDate, Utc};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{json, Value};

use anamnesis::model::{
    compose_reasoning, gen_id, normalize_tags, Claim, ClaimKind, Forecast, NumericForecast,
    Outcome, Resolution,
};
use anamnesis::report::{self, chance};
use anamnesis::scoring::{self, NumericSample};
use anamnesis::untrusted::{line, printable, tag, MAX_LINE};
use anamnesis::{mcp, store};

// What everything below prints with. The macros of `std` panic once the reader has gone, as it has
// after ten lines of `ana list | head`. Here the rest of the text is dropped, and the command ends
// as it would have. A full disk is still an error.
macro_rules! print {
    ($($text:tt)*) => { to_stdout(format_args!($($text)*)) };
}
macro_rules! println {
    ($($text:tt)*) => { to_stdout(format_args!("{}\n", format_args!($($text)*))) };
}
macro_rules! eprintln {
    ($($text:tt)*) => {{
        use std::io::Write;
        // Whoever would be told of a failure here is the one who does not listen.
        let _ = writeln!(std::io::stderr(), $($text)*);
    }};
}

fn to_stdout(text: std::fmt::Arguments) {
    use std::io::{ErrorKind, Write};
    if let Err(e) = std::io::stdout().write_fmt(text) {
        if e.kind() != ErrorKind::BrokenPipe {
            eprintln!("error: writing the output: {e}");
            std::process::exit(1);
        }
    }
}

#[derive(Parser)]
#[command(
    name = "ana",
    version,
    about = "Anamnesis — an instrument against self-deception",
    long_about = "Record what you believe, how sure you are, and why — before the outcome is \
known. Later, face the real shape of your judgement: where you are overconfident, whether you \
can tell truth from falsehood, and how honestly you change your mind."
)]
struct Cli {
    /// Ledger file to use (overrides $ANAMNESIS_DATA; default ~/.anamnesis.json)
    #[arg(long, global = true, value_name = "FILE")]
    data: Option<PathBuf>,

    /// Emit machine-readable JSON instead of human text
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Record a new belief. Use --prob for a yes/no claim, or --interval for a number.
    Add {
        /// The falsifiable statement
        statement: String,
        /// BINARY: probability it is true: 0.7, .7 or 70%
        #[arg(short, long, value_parser = prob_arg, allow_negative_numbers = true)]
        prob: Option<f64>,
        /// NUMERIC: credible interval "LOW..HIGH" (e.g. 120..180), or the two numbers
        #[arg(long, value_name = "LOW..HIGH", allow_hyphen_values = true)]
        interval: Option<String>,
        /// NUMERIC: confidence level of the interval (default 0.80)
        #[arg(long, default_value_t = 0.80)]
        level: f64,
        /// Date you expect to know the answer (YYYY-MM-DD)
        #[arg(long, value_name = "YYYY-MM-DD")]
        by: Option<String>,
        /// Comma-separated tags
        #[arg(long, value_delimiter = ',')]
        tags: Vec<String>,
        /// The reasoning behind the forecast — what hindsight will try to erase
        #[arg(long)]
        because: Option<String>,
        /// How much this call MATTERS (≥ 0; default 1) — weights the Brier toward
        /// your consequential predictions
        #[arg(long, default_value_t = 1.0)]
        stake: f64,
        /// BINARY: a SECOND, deliberately-opposite estimate ("consider the
        /// opposite"); the logged probability is the average of the two
        /// (dialectical bootstrapping — the wisdom of your own crowd)
        #[arg(long, value_parser = prob_arg, allow_negative_numbers = true)]
        second_prob: Option<f64>,
        /// The OUTSIDE VIEW: a reference class of similar past cases and its base
        /// rate, recorded with the forecast
        #[arg(long)]
        reference_class: Option<String>,
        /// The exact command that settles this claim, e.g. "cargo test", fixed NOW,
        /// before the outcome. It is then settled only by `ana run <id> -- <command>`,
        /// which grades it from the command's own exit status; `ana resolve` refuses it.
        #[arg(long, value_name = "COMMAND")]
        check: Option<String>,
        /// The claim is that this command will FAIL, as when a new test has to catch a bug.
        /// TRUE only if a test is seen to fail: code that does not build settles nothing
        #[arg(long, requires = "check")]
        fails: bool,
    },
    /// Predict how a command ends and run it, in one line. The prediction is logged first, and the
    /// command's own exit status grades it: `ana try 0.8 "all tests pass" -- cargo test`
    Try {
        /// Probability that the statement is true: 0.7, .7 or 70%
        #[arg(value_parser = prob_arg, allow_negative_numbers = true)]
        prob: f64,
        /// What you expect
        statement: String,
        /// The statement is that the command will FAIL, as when a new test has to catch a bug.
        /// TRUE only if a test is seen to fail: code that does not build settles nothing
        #[arg(long)]
        fails: bool,
        /// Comma-separated tags. The project is added, and for a test run its kind
        #[arg(long, value_delimiter = ',')]
        tags: Vec<String>,
        /// The command, after `--`
        #[arg(last = true, required = true, num_args = 1.., allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Run the command a claim was pinned to, and grade the claim from its exit status
    Run {
        id: String,
        /// The command, after `--`. It must be exactly the one the claim was logged
        /// with (`ana add --check`); anything else is refused and not run.
        #[arg(last = true, required = true, num_args = 1.., allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Revise a belief (history is preserved). Match the claim's kind.
    Update {
        id: String,
        /// BINARY: new probability: 0.7, .7 or 70%
        #[arg(short, long, value_parser = prob_arg, allow_negative_numbers = true)]
        prob: Option<f64>,
        /// NUMERIC: new interval "LOW..HIGH"
        #[arg(long, value_name = "LOW..HIGH", allow_hyphen_values = true)]
        interval: Option<String>,
        /// NUMERIC: confidence level (defaults to the claim's previous level)
        #[arg(long)]
        level: Option<f64>,
        #[arg(long)]
        because: Option<String>,
    },
    /// Resolve a belief. BINARY: yes/no. NUMERIC: --value N.
    Resolve {
        id: String,
        /// BINARY outcome: yes/true/y or no/false/n, in any case
        #[arg(value_enum, ignore_case = true)]
        outcome: Option<OutcomeArg>,
        /// NUMERIC outcome: the value that occurred
        #[arg(long, allow_negative_numbers = true)]
        value: Option<f64>,
        /// A post-mortem: with hindsight, what did you miss?
        #[arg(long)]
        note: Option<String>,
    },
    /// List beliefs (default: all)
    List {
        #[arg(long)]
        open: bool,
        #[arg(long)]
        resolved: bool,
        #[arg(long)]
        due: bool,
        /// Only claims carrying this exact tag (e.g. project:anamnesis)
        #[arg(long)]
        tag: Option<String>,
        /// Only annulled claims — the questions that turned out unanswerable
        #[arg(long)]
        void: bool,
    },
    /// Show the full history of one belief — the palimpsest of your mind
    Show { id: String },
    /// The calibration report: the real shape of your judgement
    Report {
        #[arg(long)]
        tag: Option<String>,
        #[arg(long, default_value_t = 10)]
        bins: usize,
        /// Plain-English view: every number translated into what it means for you
        #[arg(long)]
        plain: bool,
        /// Self-contained, offline HTML card (redirect to a file: `> card.html`)
        #[arg(long)]
        html: bool,
        /// Embeddable 400×100 README badge as SVG (redirect: `> badge.svg`)
        #[arg(long)]
        badge: bool,
    },
    /// Should you act on it? Corrects a stated probability through your earned
    /// recalibration map, then applies a stake-aware threshold: PROCEED / VERIFY / ABSTAIN.
    Decide {
        /// Your stated success probability: 0.7, .7 or 70%
        #[arg(long, short = 'p', value_parser = prob_arg, allow_negative_numbers = true)]
        prob: f64,
        /// Cost of a wrong action relative to one verification (1 = ordinary; raise it
        /// for consequential or irreversible calls — the bar to proceed climbs with it)
        #[arg(long, default_value_t = 1.0)]
        stake: f64,
        /// Cost of a verification step, in the same unit as stake
        #[arg(long, default_value_t = 0.2)]
        verify_cost: f64,
        /// Scope the correction map to claims carrying this tag (e.g. kind:estimate)
        #[arg(long)]
        tag: Option<String>,
    },
    /// Serve as a Model Context Protocol server over stdio — exposes
    /// predict/resolve/calibration/recalibrate/decide/list as tools for any MCP-capable agent.
    Mcp,
    /// Run a Claude Code hook: reads the hook JSON on stdin, writes the
    /// hookSpecificOutput on stdout. Replaces the shell scripts (and `jq`).
    Hook {
        /// Which hook is firing
        #[arg(value_enum)]
        event: HookEvent,
    },
    /// Try the tool on a fictional year of predictions: builds a demo ledger in
    /// a temporary directory, reports on it, and never touches your own.
    Demo {
        /// Write the demo ledger here instead of a temporary file, to poke at it
        #[arg(long)]
        keep: Option<PathBuf>,
        /// Plain-English report instead of the technical one
        #[arg(long)]
        plain: bool,
    },
    /// Export the ledger with every free-text field removed, so a real record
    /// can be published as evidence without publishing what it was about.
    Export {
        /// Strip statements, reasoning and notes; keep the numbers. Required —
        /// there is no un-anonymized export, because the obvious mistake is to
        /// publish one by accident.
        #[arg(long)]
        anonymize: bool,
        /// Write here instead of stdout
        #[arg(long)]
        out: Option<PathBuf>,
        /// Keep only these tag namespaces (default: kind, who, model, project)
        #[arg(long)]
        keep_tags: Option<String>,
    },
    /// Import an existing prediction history from CSV, so day one has a report.
    Import {
        /// CSV file. Columns: statement, prob, created, resolve_by, outcome,
        /// resolved_at, tags. Only `statement` and `prob` are required.
        file: PathBuf,
        /// Parse and report what would be imported, without writing anything
        #[arg(long)]
        dry_run: bool,
    },
    /// Annul an ambiguous or unanswerable question: it keeps its place in the
    /// history but is excluded from every score, the way a forecasting platform
    /// annuls a question rather than grading it.
    Void {
        /// Claim id, or any unambiguous prefix of one
        id: String,
        /// Why this question cannot fairly be graded
        #[arg(long)]
        reason: String,
    },
    /// Fix a typo in a statement, or correct its tags. Pre-resolution only, and
    /// never the probability or the timestamps — those are the record.
    Amend {
        /// Claim id, or any unambiguous prefix of one
        id: String,
        /// Replacement statement
        #[arg(long)]
        statement: Option<String>,
        /// Replacement tags, comma-separated (replaces the whole set)
        #[arg(long)]
        tags: Option<String>,
    },
    /// The weekly ON/OFF trial of the whole tool (docs/MEASUREMENT.md, addendum 4):
    /// `start` enrols once, `status` says which week it is without naming the arm.
    Trial {
        #[arg(value_enum)]
        action: TrialAction,
        /// The first Monday (YYYY-MM-DD); default: the first one the protocol allows
        #[arg(long, value_parser = parse_date)]
        from: Option<NaiveDate>,
        /// Pairs of weeks
        #[arg(long, default_value_t = anamnesis::trial::DEFAULT_PAIRS)]
        pairs: u32,
    },
    /// Print where everything lives: both ledger paths, which environment
    /// variables are overriding them, the lock and backup files, and the version.
    Where,
}

impl Cmd {
    /// Commands that write the ledger, and therefore need the exclusive lock
    /// held across the whole load-modify-save.
    fn mutates(&self) -> bool {
        matches!(
            self,
            Cmd::Add { .. }
                | Cmd::Update { .. }
                | Cmd::Resolve { .. }
                | Cmd::Void { .. }
                | Cmd::Amend { .. }
                | Cmd::Import { .. }
        )
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum TrialAction {
    Start,
    Status,
}

/// The hook events `ana hook` understands.
#[derive(Clone, Copy, ValueEnum)]
enum HookEvent {
    SessionStart,
    UserPrompt,
    PostTool,
    PreTool,
    PostToolFailure,
    Stop,
}

impl From<HookEvent> for anamnesis::hook::Event {
    fn from(e: HookEvent) -> Self {
        match e {
            HookEvent::SessionStart => anamnesis::hook::Event::SessionStart,
            HookEvent::UserPrompt => anamnesis::hook::Event::UserPrompt,
            HookEvent::PostTool => anamnesis::hook::Event::PostTool,
            HookEvent::PreTool => anamnesis::hook::Event::PreTool,
            HookEvent::PostToolFailure => anamnesis::hook::Event::PostToolFailure,
            HookEvent::Stop => anamnesis::hook::Event::Stop,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum OutcomeArg {
    #[value(alias = "true", alias = "y")]
    Yes,
    #[value(alias = "false", alias = "n")]
    No,
}

impl From<OutcomeArg> for Outcome {
    fn from(o: OutcomeArg) -> Self {
        match o {
            OutcomeArg::Yes => Outcome::True,
            OutcomeArg::No => Outcome::False,
        }
    }
}

/// The words typed, with `--interval 120 180` as `--interval 120..180`. More than a third of the
/// intervals agents typed were two numbers, and each was refused. They are joined here because a
/// switch that may take two values would take the claim's text for the second. What follows `--`
/// is the command of `ana run`, and is left as it is.
fn join_interval(mut words: Vec<OsString>) -> Vec<OsString> {
    let number = |w: &OsString| w.to_str().is_some_and(|w| w.parse::<f64>().is_ok());
    let ours = words.iter().take_while(|w| *w != "--");
    if let Some(at) = ours.clone().position(|w| w == "--interval") {
        if ours.skip(at + 1).take(2).filter(|w| number(w)).count() == 2 {
            let high = words.remove(at + 2);
            words[at + 1].push("..");
            words[at + 1].push(high);
        }
    }
    words
}

fn main() -> ExitCode {
    let cli = Cli::parse_from(join_interval(std::env::args_os().collect()));
    // These two hand back the command's own exit code, so they cannot go through
    // `run`, whose every error becomes exit status 1.
    let ran = match &cli.cmd {
        Cmd::Run { id, command } => Some(cmd_run(&cli, id, command)),
        Cmd::Try {
            prob,
            statement,
            fails,
            tags,
            command,
        } => Some(cmd_try(&cli, *prob, statement, *fails, tags, command)),
        _ => None,
    };
    if let Some(ended) = ran {
        return ended.unwrap_or_else(|msg| {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        });
    }
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

/// `ana run <id> -- <command>`: run the command a claim was pinned to, and settle the
/// claim from the process's own exit status.
///
/// Three things are deliberate. The ledger is looked at *without* the lock and the lock
/// is taken only to write the answer, because a test run can take minutes and holding
/// the lock across it blocked every other writer (and the hooks, which also lock). A
/// command that is not the pinned one is refused *before* it is run. And the pinned text
/// is only compared, never executed: the command that runs is the one the caller typed.
fn cmd_run(cli: &Cli, id: &str, command: &[String]) -> Result<ExitCode, String> {
    let path = path_of(cli, id)?;
    let ledger = store::load(&path).map_err(|e| load_error(&path, e))?;
    let idx = ledger.index_of(id)?;
    let c = &ledger.claims[idx];
    let cid = c.id.clone();
    if c.is_void() {
        return Err(format!("[{cid}] is void, so there is nothing to settle"));
    }
    if c.is_resolved() {
        return Err(format!("[{cid}] is already resolved"));
    }
    if !matches!(c.kind, ClaimKind::Binary) {
        return Err(format!(
            "[{cid}] is a numeric claim; an exit status settles a yes/no claim"
        ));
    }
    let Some(check) = c.pinned() else {
        return Err(format!(
            "[{cid}] has no check pinned, so there is nothing to hold the command to. Log a claim with --check \"<command>\", or settle this one with `ana resolve`."
        ));
    };
    if !c.check_matches(command) {
        return Err(format!(
            "[{cid}] is pinned to `{}`, and you gave `{}`. Nothing was run. The command is fixed when the claim is logged so that it cannot be chosen once the outcome is known.",
            printable(check),
            printable(&command.join(" "))
        ));
    }
    let to_fail = c.is_to_fail();
    drop(ledger);

    match start(command) {
        Ok(ran) => settle(cli, &path, &cid, to_fail, command, ran, None),
        Err((why, exit)) => {
            eprintln!("error: {why}");
            Ok(exit)
        }
    }
}

/// Run `command`, passing its output through. Where it cannot be started, the reason, and what to end
/// with.
fn start(command: &[String]) -> Result<anamnesis::check::Ran, (String, ExitCode)> {
    use anamnesis::check;
    check::run_command(command).map_err(|e| {
        let why = format!("could not start `{}`: {e}", line(&command[0], 80));
        (why, ExitCode::from(check::exit_unstarted(&e)))
    })
}

/// `ana try PROB "<statement>" -- <command>`: log the prediction, then run the command and grade it,
/// as `ana add --check` and `ana run` do in two steps with an id to carry from one to the other.
///
/// The prediction is in the ledger before the command starts. What `ana add` only remarks on, a
/// sentence that says the opposite of its pin, is refused here, because the wrong grade would come in
/// the same breath.
fn cmd_try(
    cli: &Cli,
    prob: f64,
    statement: &str,
    fails: bool,
    tags: &[String],
    command: &[String],
) -> Result<ExitCode, String> {
    use anamnesis::{check, pin};

    let statement = statement.trim();
    if statement.is_empty() {
        return Err("statement must not be empty".into());
    }
    if command.iter().any(|w| w == "--fails") {
        return Err("put --fails before the `--`; what stands behind it is the command's own. Nothing was logged or run.".into());
    }
    let pinned = check::pin_words(command)?;
    if let Some(odd) = check::at_odds(statement, &pinned, fails) {
        let how = match fails {
            true => "Leave --fails out",
            false => "Put --fails before the `--`",
        };
        return Err(format!(
            "{odd}. Nothing was logged or run. {how}, or say what you do expect."
        ));
    }
    note_certainty(prob);

    // Claude Code's hooks read the agent's ledger, so that is where a prediction goes that was typed
    // in one of its shells. A ledger that is named is the one.
    let named = std::env::var_os("ANAMNESIS_DATA").is_some_and(|p| !p.is_empty());
    let path = match cli.data.is_some() || named || !pin::in_claude_code() {
        true => data_path(cli)?,
        false => agent_ledger_path()?,
    };
    let now = Utc::now();
    let today = now.date_naive();
    let tags = tags_of_try(tags, command, fails, today);
    let forecast = Forecast {
        at: now,
        prob: Some(prob),
        interval: None,
        because: None,
    };

    let guard = store::lock(&path).map_err(|e| format!("locking {}: {e}", path.display()))?;
    let mut ledger = store::load(&path).map_err(|e| load_error(&path, e))?;
    // The same line typed again after a run that gave no answer asks the same question. One whose run
    // has not ended yet may be another agent's, about other code.
    let again = ledger.claims.iter_mut().find(|c| {
        c.is_open()
            && !c.is_void()
            && c.extra.contains_key(UNANSWERED)
            && c.statement == statement
            && c.check_matches(command)
            && c.is_to_fail() == fails
            && c.resolve_by == Some(today)
            && tags.iter().all(|t| c.tags.contains(t))
    });
    let is_new = again.is_none();
    let (id, said) = match again {
        Some(c) => {
            let before = c.forecasts.last().and_then(|f| f.prob);
            let revised = before.filter(|p| *p != prob).map(|p| {
                c.forecasts.push(forecast);
                format!(" ({} → {})", chance(p), chance(prob))
            });
            let id = tag(&c.id);
            let revised = revised.unwrap_or_default();
            let said =
                format!("[{id}] is still open from before, and this run may settle it{revised}");
            (c.id.clone(), said)
        }
        None => {
            let id = new_id(&ledger, statement, now);
            let said = format!(
                "added [{id}]  {}  \"{}\"",
                chance(prob),
                printable(statement)
            );
            ledger.claims.push(Claim {
                id: id.clone(),
                statement: statement.to_string(),
                created_at: now,
                resolve_by: Some(today),
                horizon_days: Some(anamnesis::evidence::horizon_for(&tags)),
                tags,
                kind: ClaimKind::Binary,
                stake: 1.0,
                forecasts: vec![forecast],
                resolution: None,
                void: None,
                check: Some(pinned.clone()).filter(|_| !fails),
                check_fails: Some(pinned.clone()).filter(|_| fails),
                failed_tests: None,
                extra: pin::origin_here(),
                amendments: Vec::new(),
            });
            (id, said)
        }
    };
    store::save(&path, &ledger).map_err(|e| format!("saving: {e}"))?;
    drop(guard);
    if !cli.json {
        println!("{said}");
    }

    let (why, exit) = match start(command) {
        Ok(ran) => return settle(cli, &path, &id, fails, command, ran, Some(&pinned)),
        Err(unstarted) => unstarted,
    };
    if is_new {
        // Nothing was run and nothing found out, so there is nothing to keep.
        change(&path, |ledger| ledger.claims.retain(|c| c.id != id))?;
        eprintln!("error: {why}, so [{id}] was taken out again.");
    } else {
        eprintln!("error: {why}. [{id}] is still open.");
    }
    Ok(exit)
}

/// The tags `ana try` gives a claim beside those it was given: its project, for a test run which way it
/// is to end, and inside Claude Code who it is and the day.
fn tags_of_try(given: &[String], command: &[String], fails: bool, today: NaiveDate) -> Vec<String> {
    use anamnesis::{check, pin};
    let agent = pin::in_claude_code();
    let given = normalize_tags(given);
    let missing = |ns: &str| !given.iter().any(|t| t.starts_with(ns));
    let mut tags = Vec::new();
    if agent && missing("who:") {
        tags.push("who:claude".to_string());
    }
    if check::runs_tests(command) {
        tags.push("kind:tests-pass".to_string());
    }
    if missing("project:") {
        tags.push(format!("project:{}", pin::project_here()));
    }
    if agent && missing("session:") {
        tags.push(format!("session:{today}"));
    }
    tags.extend(given);
    if fails {
        tags = check::tags_to_fail(&tags);
    }
    normalize_tags(&tags)
}

/// In a claim that `ana try` made: when its command last ran without giving an answer.
const UNANSWERED: &str = "unanswered";

/// Grade claim `cid` from how its command ended, and hand back the command's own exit code. `tried` is
/// the command as `ana try` pinned it: whoever typed that has not seen the way to settle the claim yet.
fn settle(
    cli: &Cli,
    path: &std::path::Path,
    cid: &str,
    to_fail: bool,
    command: &[String],
    ran: anamnesis::check::Ran,
    tried: Option<&str>,
) -> Result<ExitCode, String> {
    use anamnesis::model::{collapse_spaces, ResolvedBy};

    let cmdline = collapse_spaces(&command.join(" "));
    let answer = match ran.code {
        Some(code) => anamnesis::hook::answer(to_fail, command, i64::from(code), &ran.facts)
            .map(|came_true| (code, came_true))
            .map_err(|why| {
                let shown = line(&cmdline, MAX_LINE);
                format!("`{shown}` exited {code}, but {why}, so")
            }),
        None => Err("the command was ended by a signal, so there is no exit status and".into()),
    };
    // The command's own code is ana's, so `ana run -- cargo test` can stand in for it.
    let exit = ExitCode::from(ran.exit);
    let (code, happened) = match answer {
        Ok(answer) => answer,
        Err(why) => {
            // What was typed just now is no stranger's text, and has to be a line that can be typed.
            let how = tried.map_or(String::new(), |check| {
                let check = printable(check);
                format!(": type the same line again, or `ana run {cid} -- {check}`")
            });
            eprintln!("ana: {why} [{cid}] was not graded. It is still open{how}.");
            if cli.json {
                out_json(json!({ "id": cid, "outcome": null, "exit_code": ran.code }));
            }
            if tried.is_some() {
                change(path, |ledger| {
                    if let Some(c) = ledger.claims.iter_mut().find(|c| c.id == cid) {
                        c.extra.insert(UNANSWERED.into(), json!(Utc::now()));
                    }
                })?;
            }
            return Ok(exit);
        }
    };

    // Only now take the lock, and look again: the claim may have changed while the
    // command ran.
    let _guard = store::lock(path).map_err(|e| format!("locking {}: {e}", path.display()))?;
    let mut ledger = store::load(path).map_err(|e| load_error(path, e))?;
    let idx = ledger.index_of(cid)?;
    {
        let c = &ledger.claims[idx];
        let same = c.check_matches(command) && c.is_to_fail() == to_fail;
        if c.is_resolved() || c.is_void() || !same {
            eprintln!(
                "ana: [{cid}] changed while the command ran, so it was not graded. Nothing was written."
            );
            return Ok(exit);
        }
    }
    let prob = ledger.claims[idx].first_prob().unwrap_or(0.5);
    let run_failed = happened == to_fail;
    let failed = ran.facts.failed_tests().filter(|_| run_failed);
    ledger.claims[idx].failed_tests = failed.clone();
    ledger.claims[idx].resolution = Some(Resolution {
        at: Utc::now(),
        outcome: Some(if happened {
            Outcome::True
        } else {
            Outcome::False
        }),
        value: None,
        note: Some(format!("auto: `{cmdline}` exited {code} (ana run)")),
        resolved_by: Some(ResolvedBy::Auto),
    });
    store::save(path, &ledger).map_err(|e| format!("saving: {e}"))?;

    let brier = (prob - if happened { 1.0 } else { 0.0 }).powi(2);
    if cli.json {
        out_json(json!({
            "id": cid, "outcome": happened, "exit_code": code,
            "resolved_by": "auto", "brier": brier, "score_basis": "first",
            "to_fail": to_fail, "failed_tests": failed,
        }));
    } else {
        // `seen` reads these words, and takes from them how the run went, not the claim.
        let truth = match (to_fail, happened) {
            (false, true) => "TRUE.",
            (false, false) => "FALSE.",
            (true, true) => "TRUE: it was to fail, and it did.",
            (true, false) => "FALSE: it was to fail, and it passed.",
        };
        println!(
            "[{cid}] resolved {truth}  you said {}  →  Brier {:.3} on this one",
            chance(prob),
            brier
        );
        // Above the last line, which `| tail -1` leaves and the outcome log reads (`seen`).
        if let Some(failed) = failed {
            println!("  failed: {failed}");
        }
        println!(
            "  graded from `{}` exiting {code}, the command you pinned before the outcome. Grading is not up to you; choosing that command was.",
            line(&cmdline, MAX_LINE)
        );
    }
    Ok(exit)
}

/// The user's home directory.
///
/// `std::env::home_dir` reads `$HOME` on Unix and `USERPROFILE` (falling back to
/// `GetUserProfileDirectory`) on Windows. It was fixed for Windows in Rust 1.85
/// and un-deprecated in 1.87, so at our 1.89 MSRV this needs no crate.
///
/// Reading `$HOME` directly, as this used to, meant a normal Windows setup found
/// nothing and silently fell back to a ledger in the *current directory* — so
/// every folder quietly got its own separate record of the user's judgement, and
/// nothing ever said so.
fn home_dir() -> Option<PathBuf> {
    #[allow(deprecated)]
    std::env::home_dir().filter(|p| !p.as_os_str().is_empty())
}

/// Where the human ledger lives: `--data`, else `$ANAMNESIS_DATA`, else
/// `~/.anamnesis.json`. An error rather than a cwd fallback when there is no home
/// directory — a wrong ledger path is worse than a refusal.
fn data_path(cli: &Cli) -> Result<PathBuf, String> {
    if let Some(p) = &cli.data {
        return Ok(p.clone());
    }
    if let Ok(p) = std::env::var("ANAMNESIS_DATA") {
        if !p.is_empty() {
            return Ok(PathBuf::from(p));
        }
    }
    match home_dir() {
        Some(h) => Ok(h.join(".anamnesis.json")),
        None => Err(
            "no home directory found, so there is nowhere to keep your ledger.\n  \
             Pass --data <FILE>, or set ANAMNESIS_DATA, to say where it should live."
                .into(),
        ),
    }
}

/// The ledger that holds claim `id`: the one every command uses, or, where that has no such claim, the
/// agent's. The hooks and the MCP tools name claims of that one, and from a shell in which nothing
/// says where it is they could not be found.
fn path_of(cli: &Cli, id: &str) -> Result<PathBuf, String> {
    let path = data_path(cli)?;
    let has =
        |p: &PathBuf| store::load(p).is_ok_and(|l| l.claims.iter().any(|c| c.id.starts_with(id)));
    if cli.data.is_none() && !has(&path) {
        if let Some(agents) = agent_ledger_path().ok().filter(has) {
            return Ok(agents);
        }
    }
    Ok(path)
}

/// Change a ledger under its lock.
fn change(
    path: &std::path::Path,
    how: impl FnOnce(&mut anamnesis::model::Ledger),
) -> Result<(), String> {
    let _guard = store::lock(path).map_err(|e| format!("locking {}: {e}", path.display()))?;
    let mut ledger = store::load(path).map_err(|e| load_error(path, e))?;
    how(&mut ledger);
    store::save(path, &ledger).map_err(|e| format!("saving: {e}"))
}

/// The global agent ledger driven by `ana mcp` and the Claude Code plugin — the
/// cross-project calibration spine. `ANAMNESIS_AGENT_DATA` overrides it.
fn agent_ledger_path() -> Result<PathBuf, String> {
    if let Ok(p) = std::env::var("ANAMNESIS_AGENT_DATA") {
        if !p.is_empty() {
            return Ok(PathBuf::from(p));
        }
    }
    match home_dir() {
        Some(h) => Ok(h.join(".anamnesis").join("agent.json")),
        None => Err(
            "no home directory found, so there is nowhere to keep the agent ledger.\n  \
             Pass --data <FILE>, or set ANAMNESIS_AGENT_DATA, to say where it should live."
                .into(),
        ),
    }
}

/// A corrupt ledger is a data-loss emergency, not a parse error: say exactly
/// where the JSON went wrong and where the last good copy is, and never write
/// over the file.
fn load_error(path: &std::path::Path, e: std::io::Error) -> String {
    let mut msg = format!("reading {}: {e}", path.display());
    if e.kind() == std::io::ErrorKind::InvalidData {
        let bak = store::backup_path(path);
        msg.push_str("\n  the ledger was NOT modified.");
        if bak.exists() {
            msg.push_str(&format!(
                "\n  last good copy: {} (inspect it before overwriting anything)",
                bak.display()
            ));
        }
    }
    msg
}

/// `ana where` — the first thing to ask a bug reporter for.
///
/// Deliberately runs before any ledger is loaded, so it still answers when the
/// ledger is the thing that is broken.
fn cmd_where(cli: &Cli) -> Result<(), String> {
    let human = data_path(cli);
    let agent = agent_ledger_path();
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    // Of both ledgers, or of the one that was named. One that cannot be read has none to show.
    let mut files: Vec<&PathBuf> = match &cli.data {
        Some(named) => vec![named],
        None => human.iter().chain(&agent).collect(),
    };
    files.dedup();
    let today = Utc::now().date_naive();
    let never_failed: Vec<_> = files
        .into_iter()
        .filter_map(|p| store::load(p).ok())
        .flat_map(|l| anamnesis::check::never_failed(&l, today))
        .collect();

    if cli.json {
        let describe = |p: &Result<PathBuf, String>| match p {
            Ok(p) => json!({
                "path": p.display().to_string(),
                "exists": p.exists(),
                "lock": store::lock_path(p).display().to_string(),
                "backup": store::backup_path(p).display().to_string(),
            }),
            Err(e) => json!({ "error": e }),
        };
        out_json(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "human_ledger": describe(&human),
            "agent_ledger": describe(&agent),
            "home": home_dir().map(|h| h.display().to_string()),
            "env": {
                "ANAMNESIS_DATA": env("ANAMNESIS_DATA"),
                "ANAMNESIS_AGENT_DATA": env("ANAMNESIS_AGENT_DATA"),
            },
            "data_flag": cli.data.as_ref().map(|p| p.display().to_string()),
            "hooks": anamnesis::hook::hook_stats().iter().map(|h| json!({
                "event": h.event, "last": h.last, "fires": h.fires, "model_bytes": h.model_bytes,
            })).collect::<Vec<_>>(),
            "never_failed": never_failed.iter().map(|c| json!({
                "check": c.check, "project": c.project, "passes": c.passes,
                "expected_failures": c.expected, "chance": c.chance, "ungraded": c.ungraded,
            })).collect::<Vec<_>>(),
        }));
        return Ok(());
    }

    println!("ana {}", env!("CARGO_PKG_VERSION"));
    println!(
        "home                 {}",
        home_dir().map_or("(none found)".into(), |h| h.display().to_string())
    );
    for (label, p, var) in [
        ("human ledger", &human, "ANAMNESIS_DATA"),
        ("agent ledger", &agent, "ANAMNESIS_AGENT_DATA"),
    ] {
        match p {
            Ok(p) => {
                println!(
                    "\n{label}         {}  {}",
                    p.display(),
                    if p.exists() {
                        "(exists)"
                    } else {
                        "(not created yet)"
                    }
                );
                println!("  lock               {}", store::lock_path(p).display());
                println!("  backup             {}", store::backup_path(p).display());
            }
            Err(e) => println!("\n{label}         ERROR: {e}"),
        }
        match env(var) {
            Some(v) => println!("  overridden by      {var}={v}"),
            None => println!("  {var} is unset"),
        }
    }
    if let Some(p) = &cli.data {
        println!("\n--data {} overrides both of the above.", p.display());
    }
    // Liveness and cost: whether each hook has run here, and how much of what it printed
    // reached the model. A hook that never fired is the failure that is otherwise silent.
    println!("\nhooks on this machine     last ran (UTC)          runs   to the model");
    for h in anamnesis::hook::hook_stats() {
        let per = if h.fires > 0 {
            format!(
                "{} bytes in all, about {} tokens a run",
                h.model_bytes,
                (h.model_bytes as f64 / h.fires as f64 / 4.0).round()
            )
        } else {
            "-".into()
        };
        println!(
            "  {:<22}  {:<22}  {:>5}   {per}",
            h.event,
            h.last.as_deref().unwrap_or("never"),
            h.fires
        );
    }
    println!("  (counted since this engine was installed; tokens are bytes / 4, a rough guide)");
    // A check that cannot fail is the other silent failure.
    if !never_failed.is_empty() {
        println!("\nchecks that have never failed (break something once, and see that each can)");
    }
    for c in &never_failed {
        println!(
            "  `{}`  {}: {} passes, {:.1} failures expected, {} without a grade{}",
            line(&c.check, MAX_LINE),
            tag(&c.project),
            c.passes,
            c.expected,
            c.ungraded,
            if c.is_odd() { "  <- odd" } else { "" }
        );
    }
    Ok(())
}

/// `ana demo` — a result before we ask for a habit.
///
/// A new user's first report is empty, and a visitor decides in about two
/// minutes. This builds a fictional year of predictions in a temporary
/// directory, reports on it, and deletes it — the real ledger is never opened,
/// never mind written.
fn cmd_demo(cli: &Cli, keep: Option<&std::path::Path>, plain: bool) -> Result<(), String> {
    let ledger = anamnesis::demo::ledger();
    let today = Utc::now().date_naive();

    if cli.json {
        println!("{}", report::render_json(&ledger, None, 10, today));
    } else if plain {
        print!("{}", report::render_plain(&ledger, None, 10, today));
    } else {
        print!("{}", report::render(&ledger, None, 10, today));
    }

    match keep {
        Some(path) => {
            store::save(path, &ledger).map_err(|e| format!("writing {}: {e}", path.display()))?;
            if !cli.json {
                println!("\nDemo ledger written to {}", path.display());
                println!("Poke at it:  ana --data {} list", path.display());
            }
        }
        None if !cli.json => {
            println!("\nThis was a fictional ledger — nothing of yours was touched.");
            println!("Your own first prediction:");
            println!("  ana add \"this refactor takes under an hour\" --prob 0.7 --by {today}");
            println!("  ana resolve <id> yes|no      # the moment reality answers");
            println!("  ana report");
            println!("\nKeep a copy to explore:  ana demo --keep demo.json");
        }
        None => {}
    }
    Ok(())
}

/// `ana export --anonymize` — publish the shape of a record without its content.
///
/// Keeps every number: probabilities, intervals, outcomes, kinds, stakes, and
/// dates rounded to the day. Drops every free-text field — statements, reasoning,
/// resolution notes, names of failed tests, void reasons and amendments — and keeps
/// only whitelisted tag namespaces. Ids are replaced with sequential ones, so nothing
/// can be joined back to the original ledger.
///
/// `--anonymize` is required rather than default-on, because an export that can
/// be run without it is an export somebody will run without it.
fn cmd_export(
    ledger: &anamnesis::model::Ledger,
    anonymize: bool,
    out: Option<&std::path::Path>,
    keep_tags: Option<&str>,
) -> Result<(), String> {
    if !anonymize {
        return Err(
            "refusing to export raw statements. Pass --anonymize; there is no other mode.".into(),
        );
    }
    let allowed: Vec<String> = keep_tags
        .map(|s| {
            s.split(',')
                .map(|t| t.trim().to_lowercase())
                .filter(|t| !t.is_empty())
                .collect()
        })
        .unwrap_or_else(|| {
            ["kind", "who", "model", "project"]
                .iter()
                .map(|s| s.to_string())
                .collect()
        });

    let claims: Vec<Value> = ledger
        .claims
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let tags: Vec<&String> = c
                .tags
                .iter()
                .filter(|t| {
                    t.split_once(':')
                        .is_some_and(|(ns, _)| allowed.iter().any(|a| a == ns))
                })
                .collect();
            let forecasts: Vec<Value> = c
                .forecasts
                .iter()
                .map(|f| {
                    json!({
                        "at": f.at.date_naive().to_string(),
                        "prob": f.prob,
                        "interval": f.interval,
                    })
                })
                .collect();
            json!({
                "id": format!("c{i:05}"),
                "created_at": c.created_at.date_naive().to_string(),
                "resolve_by": c.resolve_by.map(|d| d.to_string()),
                "kind": c.kind,
                "stake": c.stake,
                "tags": tags,
                "forecasts": forecasts,
                "resolution": c.resolution.as_ref().map(|r| json!({
                    "at": r.at.date_naive().to_string(),
                    "outcome": r.outcome,
                    "value": r.value,
                    "resolved_by": r.resolved_by,
                })),
                "void": c.void.is_some(),
                "amendments": c.amendments.len(),
            })
        })
        .collect();

    let doc = json!({
        "anonymized": true,
        "note": "Statements, reasoning, notes and ids are removed; dates are rounded to the day. Numbers are unchanged.",
        "claims": claims,
    });
    let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    match out {
        Some(p) => {
            std::fs::write(p, &text).map_err(|e| format!("writing {}: {e}", p.display()))?;
            eprintln!(
                "wrote {} anonymized claim(s) to {}",
                ledger.claims.len(),
                p.display()
            );
        }
        None => println!("{text}"),
    }
    Ok(())
}

/// `ana import <file.csv>` — bring an existing prediction history in, so the
/// first report has something to say.
///
/// Columns, by header name: `statement, prob, created, resolve_by, outcome,
/// resolved_at, tags`. Only `statement` and `prob` are required. Unknown columns
/// are ignored; a row that cannot be parsed is reported by line number and
/// skipped rather than silently dropped.
fn cmd_import(
    cli: &Cli,
    path: &std::path::Path,
    ledger: &mut anamnesis::model::Ledger,
    file: &std::path::Path,
    dry_run: bool,
) -> Result<(), String> {
    let text =
        std::fs::read_to_string(file).map_err(|e| format!("reading {}: {e}", file.display()))?;
    // A spreadsheet's "CSV UTF-8" opens with a byte-order mark, which is no part of a name.
    let mut rows = text
        .trim_start_matches('\u{feff}')
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty());
    let (_, header) = rows.next().ok_or("the file is empty")?;
    let cols: Vec<String> = split_csv(header)
        .into_iter()
        .map(|c| c.trim().to_lowercase())
        .collect();
    let col = |name: &str| cols.iter().position(|c| c == name);
    let (Some(i_stmt), Some(i_prob)) = (col("statement"), col("prob")) else {
        return Err(format!(
            "the header must name at least `statement` and `prob`; found: {}",
            cols.join(", ")
        ));
    };
    let (i_created, i_by, i_outcome, i_resolved, i_tags) = (
        col("created"),
        col("resolve_by"),
        col("outcome"),
        col("resolved_at"),
        col("tags"),
    );

    let now = Utc::now();
    let mut added = 0usize;
    let mut skipped: Vec<String> = Vec::new();
    let mut salt = now.timestamp_nanos_opt().unwrap_or(0) as u64;

    for (n, line) in rows {
        let f = split_csv(line);
        let get = |i: Option<usize>| {
            i.and_then(|i| f.get(i))
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
        };
        let lineno = n + 1;

        let Some(statement) = f.get(i_stmt).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
            skipped.push(format!("line {lineno}: empty statement"));
            continue;
        };
        let prob: f64 = match f.get(i_prob).map(|s| s.trim()).unwrap_or("").parse() {
            Ok(p) => p,
            Err(_) => {
                skipped.push(format!("line {lineno}: unreadable prob"));
                continue;
            }
        };
        if !(0.0..=1.0).contains(&prob) {
            skipped.push(format!("line {lineno}: prob {prob} is not between 0 and 1"));
            continue;
        }
        let created = match get(i_created) {
            Some(d) => match parse_date(d) {
                Ok(d) => d
                    .and_hms_opt(12, 0, 0)
                    .map(|dt| dt.and_utc())
                    .unwrap_or(now),
                Err(e) => {
                    skipped.push(format!("line {lineno}: {e}"));
                    continue;
                }
            },
            None => now,
        };
        let resolve_by = match get(i_by) {
            Some(d) => match parse_date(d) {
                Ok(d) => Some(d),
                Err(e) => {
                    skipped.push(format!("line {lineno}: {e}"));
                    continue;
                }
            },
            None => None,
        };
        let word = get(i_outcome);
        let outcome = word.and_then(Outcome::from_word);
        if let (Some(word), None) = (word, outcome) {
            skipped.push(format!("line {lineno}: unreadable outcome '{word}'"));
            continue;
        }
        let resolved_at = get(i_resolved)
            .and_then(|d| parse_date(d).ok())
            .and_then(|d| d.and_hms_opt(12, 0, 0))
            .map(|dt| dt.and_utc());
        let tags = get(i_tags)
            .map(|t| {
                normalize_tags(
                    &t.split([',', ';', ' '])
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>(),
                )
            })
            .unwrap_or_default();

        salt = salt.wrapping_add(1);
        let mut id = gen_id(statement, salt);
        while ledger.has_id(&id) {
            salt = salt.wrapping_add(1);
            id = gen_id(statement, salt);
        }
        ledger.claims.push(Claim {
            id,
            statement: statement.to_string(),
            created_at: created,
            resolve_by,
            horizon_days: Some(anamnesis::evidence::horizon_for(&tags)),
            tags,
            kind: ClaimKind::Binary,
            stake: 1.0,
            forecasts: vec![Forecast {
                at: created,
                prob: Some(prob),
                interval: None,
                because: None,
            }],
            resolution: outcome.map(|o| Resolution {
                // A resolution with no date falls on the deadline if there is
                // one, so imported claims land in the evidence sequence in a
                // sensible place rather than all at "now".
                at: resolved_at
                    .or_else(|| {
                        resolve_by
                            .and_then(|d| d.and_hms_opt(12, 0, 0))
                            .map(|d| d.and_utc())
                    })
                    .unwrap_or(now),
                outcome: Some(o),
                value: None,
                note: None,
                resolved_by: None,
            }),
            void: None,
            check: None,
            check_fails: None,
            failed_tests: None,
            extra: Default::default(),
            amendments: Vec::new(),
        });
        added += 1;
    }

    if !dry_run {
        store::save(path, ledger).map_err(|e| format!("saving: {e}"))?;
    }

    if cli.json {
        out_json(json!({
            "imported": added,
            "skipped": skipped.len(),
            "problems": skipped,
            "dry_run": dry_run,
            "ledger": path.display().to_string(),
        }));
    } else {
        let verb = if dry_run { "would import" } else { "imported" };
        println!("{verb} {added} claim(s) from {}", file.display());
        if !skipped.is_empty() {
            println!("skipped {}:", skipped.len());
            for s in skipped.iter().take(10) {
                println!("  {s}");
            }
            if skipped.len() > 10 {
                println!("  … and {} more", skipped.len() - 10);
            }
        }
        if dry_run {
            println!("(--dry-run: nothing was written)");
        } else {
            println!("Now run:  ana report");
        }
    }
    Ok(())
}

/// Split one CSV line, honouring double-quoted fields and `""` escapes. Enough
/// for the documented column set; this is an importer, not a CSV library, and a
/// dependency for one function would not earn its place.
fn split_csv(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if in_quotes && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

/// A probability as people write one: `0.7`, `.7` or `70%`.
///
/// A bare `70` is refused with the fix, not read as 70%: it is as likely to be a slip for
/// `0.70` as for `0.07`, and guessing would put a wrong number in a record that cannot be
/// edited. A negative number reaches here too (`allow_negative_numbers`), so it gets this
/// message instead of clap's "unexpected argument '-0'".
fn prob_arg(s: &str) -> Result<f64, String> {
    let t = s.trim();
    let (num, percent) = match t.strip_suffix('%') {
        Some(n) => (n.trim(), true),
        None => (t, false),
    };
    let v: f64 = num
        .parse()
        .map_err(|_| format!("'{s}' is not a probability; write it as 0.7 or 70%"))?;
    if !percent && v > 1.0 && v <= 100.0 {
        return Err(format!(
            "probability must be between 0 and 1, got {v}; for {v} percent write {v}% or {}",
            v / 100.0
        ));
    }
    let p = if percent { v / 100.0 } else { v };
    if !p.is_finite() || !(0.0..=1.0).contains(&p) {
        return Err(format!("probability must be between 0 and 1, got {s}"));
    }
    Ok(p)
}

fn check_prob(p: f64) -> Result<(), String> {
    if (0.0..=1.0).contains(&p) {
        Ok(())
    } else {
        Err(format!("probability must be between 0 and 1, got {p}"))
    }
}

fn note_certainty(p: f64) {
    if p == 0.0 || p == 1.0 {
        eprintln!(
            "note: {} is certainty. If it turns out wrong, its log score is the worst there is (clamped to 13.8); say 0.99 or 0.01 if any doubt is left.",
            chance(p)
        );
    }
}

/// An id for a claim logged now that no other claim has.
fn new_id(
    ledger: &anamnesis::model::Ledger,
    statement: &str,
    now: chrono::DateTime<Utc>,
) -> String {
    let mut salt = now.timestamp_nanos_opt().unwrap_or(0) as u64;
    loop {
        let id = gen_id(statement, salt);
        if !ledger.has_id(&id) {
            return id;
        }
        salt = salt.wrapping_add(1);
    }
}

/// `ana trial start|status`. Neither prints the schedule or today's arm: an agent may be
/// the one running it, and the model is never told which week is which.
fn cmd_trial(
    cli: &Cli,
    ledger_path: &std::path::Path,
    action: TrialAction,
    from: Option<NaiveDate>,
    pairs: u32,
) -> Result<(), String> {
    use anamnesis::trial;
    let today = Utc::now().date_naive();
    let t = match action {
        TrialAction::Start => trial::start(ledger_path, from, pairs, today)?,
        TrialAction::Status => match trial::load(ledger_path) {
            Some(t) => t,
            None => {
                if cli.json {
                    println!("{}", json!({ "enrolled": false }));
                } else {
                    println!(
                        "no trial enrolled ({} does not exist or cannot be read). `ana trial start` enrols one.",
                        trial::path(ledger_path).display()
                    );
                }
                return Ok(());
            }
        },
    };
    let week = t.week_of(today);
    if cli.json {
        println!(
            "{}",
            json!({
                "enrolled": true, "id": t.id, "start": t.start, "end": t.end(),
                "pairs": t.on_first.len(), "week": week, "file": trial::path(ledger_path),
            })
        );
        return Ok(());
    }
    let verb = if matches!(action, TrialAction::Start) {
        "enrolled"
    } else {
        "trial"
    };
    println!(
        "{verb} [{}]: {} pairs of weeks, Monday {} to Sunday {} (UTC dates)",
        t.id,
        t.on_first.len(),
        t.start,
        t.end() - chrono::Duration::days(1)
    );
    match week {
        Some(w) => println!("  today is in week {w} of {}", 2 * t.on_first.len()),
        None if today < t.start => println!("  it has not started"),
        None => println!("  it has ended: python3 validation/crossover_report.py reads it"),
    }
    println!(
        "  the schedule is in {} and is not printed, so a model running this never reads it",
        trial::path(ledger_path).display()
    );
    Ok(())
}

fn parse_date(s: &str) -> Result<NaiveDate, String> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map_err(|_| format!("could not parse date '{s}' (expected YYYY-MM-DD)"))
}

fn out_json(v: Value) {
    println!("{}", serde_json::to_string_pretty(&v).unwrap());
}

fn run(cli: Cli) -> Result<(), String> {
    // Dispatched before any ledger load: `ana mcp` serves the AGENT ledger, so a
    // corrupt or unreadable human ledger must not be able to break it.
    if matches!(cli.cmd, Cmd::Mcp) {
        let ledger_path = match cli.data.clone() {
            Some(p) => p,
            None => agent_ledger_path()?,
        };
        return mcp::serve(ledger_path).map_err(|e| format!("mcp: {e}"));
    }

    if matches!(cli.cmd, Cmd::Where) {
        return cmd_where(&cli);
    }
    // Hooks read the AGENT ledger, like `mcp`, and must not be broken by a
    // corrupt human one.
    if let Cmd::Hook { event } = &cli.cmd {
        let ledger_path = match cli.data.clone() {
            Some(p) => p,
            None => agent_ledger_path()?,
        };
        return anamnesis::hook::run((*event).into(), &ledger_path);
    }
    // The trial lives beside the AGENT ledger, which the hooks read.
    if let Cmd::Trial {
        action,
        from,
        pairs,
    } = &cli.cmd
    {
        let ledger_path = match cli.data.clone() {
            Some(p) => p,
            None => agent_ledger_path()?,
        };
        return cmd_trial(&cli, &ledger_path, *action, *from, *pairs);
    }
    // `demo` must never be able to touch a real ledger, so it is dispatched
    // before one is even resolved.
    if let Cmd::Demo { keep, plain } = &cli.cmd {
        return cmd_demo(&cli, keep.as_deref(), *plain);
    }

    let path = match &cli.cmd {
        Cmd::Update { id, .. }
        | Cmd::Resolve { id, .. }
        | Cmd::Show { id }
        | Cmd::Void { id, .. }
        | Cmd::Amend { id, .. } => path_of(&cli, id)?,
        _ => data_path(&cli)?,
    };

    // Lock BEFORE loading, and hold it for the whole function, so concurrent
    // writers serialise instead of each overwriting the other's claim.
    let _guard = if cli.cmd.mutates() {
        Some(store::lock(&path).map_err(|e| format!("locking {}: {e}", path.display()))?)
    } else {
        None
    };

    let mut ledger = store::load(&path).map_err(|e| load_error(&path, e))?;

    match &cli.cmd {
        Cmd::Run { .. } | Cmd::Try { .. } => unreachable!("dispatched in main"),
        Cmd::Add {
            statement,
            prob,
            interval,
            level,
            by,
            tags,
            because,
            stake,
            second_prob,
            reference_class,
            check,
            fails,
        } => {
            let statement = statement.trim().to_string();
            let check = check.as_deref().map(anamnesis::check::pin).transpose()?;
            if statement.is_empty() {
                return Err("statement must not be empty".into());
            }
            let stake = scoring::check_cost("stake", *stake)?;
            let resolve_by = by.as_deref().map(parse_date).transpose()?;
            let now = Utc::now();
            if let Some(d) = resolve_by {
                anamnesis::evidence::check_deadline(d, now.date_naive()).map_err(|e| {
                    format!("--by {e}; to record past forecasts, use `ana import`.")
                })?;
            }
            if let Some(p) = prob {
                note_certainty(*p);
            }

            let (kind, forecast) = match (prob, interval) {
                (Some(_), Some(_)) => {
                    return Err(
                        "give either --prob (binary) or --interval (numeric), not both".into(),
                    )
                }
                (Some(p), None) => {
                    check_prob(*p)?;
                    // Dialectical bootstrapping: if a second "consider the opposite"
                    // estimate is given, log the average of the two.
                    let (p_eff, estimates) = match second_prob {
                        Some(sp) => {
                            check_prob(*sp)?;
                            (scoring::dialectical_mean(*p, *sp), Some((*p, *sp)))
                        }
                        None => (*p, None),
                    };
                    (
                        ClaimKind::Binary,
                        Forecast {
                            at: now,
                            prob: Some(p_eff),
                            interval: None,
                            because: compose_reasoning(
                                because.as_deref(),
                                reference_class.as_deref(),
                                estimates,
                            ),
                        },
                    )
                }
                (None, Some(iv)) => (
                    ClaimKind::Numeric,
                    Forecast {
                        at: now,
                        prob: None,
                        interval: Some(NumericForecast::parse(iv, *level)?),
                        because: compose_reasoning(
                            because.as_deref(),
                            reference_class.as_deref(),
                            None,
                        ),
                    },
                ),
                (None, None) => {
                    return Err("give --prob 0.7 (binary) or --interval 120..180 (numeric)".into())
                }
            };

            let id = new_id(&ledger, &statement, now);
            let mut tags = normalize_tags(tags);
            if *fails {
                tags = anamnesis::check::tags_to_fail(&tags);
            }

            let disp_prob = forecast.prob;
            let disp_iv = forecast.interval;
            ledger.claims.push(Claim {
                id: id.clone(),
                statement: statement.clone(),
                created_at: now,
                resolve_by,
                horizon_days: Some(anamnesis::evidence::horizon_for(&tags)),
                tags,
                kind,
                stake,
                forecasts: vec![forecast],
                resolution: None,
                void: None,
                check: check.clone().filter(|_| !fails),
                check_fails: check.clone().filter(|_| *fails),
                failed_tests: None,
                extra: anamnesis::pin::origin_here(),
                amendments: Vec::new(),
            });
            store::save(&path, &ledger).map_err(|e| format!("saving: {e}"))?;

            if let (Some(check), false) = (&check, cli.json) {
                let to_fail = if *fails { ", which is to fail" } else { "" };
                println!(
                    "  pinned to `{check}`{to_fail}: settle it with `ana run {id} -- {check}`"
                );
            }
            if cli.json {
                out_json(
                    json!({"id": id, "kind": kind, "prob": disp_prob, "interval": disp_iv, "statement": statement}),
                );
            } else {
                match kind {
                    ClaimKind::Binary => {
                        println!(
                            "added [{id}]  {}  \"{}\"",
                            chance(disp_prob.unwrap()),
                            printable(&statement)
                        )
                    }
                    ClaimKind::Numeric => {
                        let iv = disp_iv.unwrap();
                        println!(
                            "added [{id}]  {} interval [{}, {}]  \"{}\"",
                            chance(iv.level),
                            iv.low,
                            iv.high,
                            printable(&statement)
                        )
                    }
                }
            }
            let odd = check.and_then(|c| anamnesis::check::at_odds(&statement, &c, *fails));
            if let Some(odd) = odd {
                let how = if *fails { "without" } else { "with" };
                eprintln!(
                    "note: {odd}. To change it: ana void {id} --reason \"the wrong way round\", and log it again {how} --fails."
                );
            }
        }

        Cmd::Update {
            id,
            prob,
            interval,
            level,
            because,
        } => {
            let idx = ledger.index_of(id)?;
            if ledger.claims[idx].is_resolved() {
                return Err(format!(
                    "[{}] is already resolved; its history is final",
                    ledger.claims[idx].id
                ));
            }
            let kind = ledger.claims[idx].kind;
            let now = Utc::now();

            let (forecast, human) = match kind {
                ClaimKind::Binary => {
                    let p = prob.ok_or("this is a binary claim; revise it with --prob 0..1")?;
                    if interval.is_some() {
                        return Err("this is a binary claim; use --prob, not --interval".into());
                    }
                    check_prob(p)?;
                    let old = ledger.claims[idx].current_prob().unwrap_or(p);
                    (
                        Forecast {
                            at: now,
                            prob: Some(p),
                            interval: None,
                            because: because.clone(),
                        },
                        format!("{} → {}", chance(old), chance(p)),
                    )
                }
                ClaimKind::Numeric => {
                    let iv = interval
                        .as_deref()
                        .ok_or("this is a numeric claim; revise it with --interval LOW..HIGH")?;
                    if prob.is_some() {
                        return Err("this is a numeric claim; use --interval, not --prob".into());
                    }
                    let level = level
                        .or_else(|| ledger.claims[idx].current_interval().map(|i| i.level))
                        .unwrap_or(0.80);
                    let iv = NumericForecast::parse(iv, level)?;
                    (
                        Forecast {
                            at: now,
                            prob: None,
                            interval: Some(iv),
                            because: because.clone(),
                        },
                        format!("[{}, {}] @ {}", iv.low, iv.high, chance(level)),
                    )
                }
            };

            ledger.claims[idx].forecasts.push(forecast);
            let cid = ledger.claims[idx].id.clone();
            let rev = ledger.claims[idx].forecasts.len();
            store::save(&path, &ledger).map_err(|e| format!("saving: {e}"))?;

            if cli.json {
                out_json(json!({"id": cid, "kind": kind, "revision": rev}));
            } else {
                println!("[{cid}]  {human}  (revision #{rev})");
            }
        }

        Cmd::Resolve {
            id,
            outcome,
            value,
            note,
        } => {
            let idx = ledger.index_of(id)?;
            if ledger.claims[idx].is_resolved() {
                return Err(format!("[{}] is already resolved", ledger.claims[idx].id));
            }
            if let Some(check) = ledger.claims[idx].pinned() {
                return Err(anamnesis::check::pinned_message(
                    &ledger.claims[idx].id,
                    check,
                ));
            }
            let kind = ledger.claims[idx].kind;
            let now = Utc::now();
            let cid = ledger.claims[idx].id.clone();

            match kind {
                ClaimKind::Binary => {
                    if value.is_some() {
                        return Err(
                            "this is a binary claim; resolve it with yes/no, not --value".into(),
                        );
                    }
                    let o: Outcome = (*outcome
                        .as_ref()
                        .ok_or("resolve a binary claim with yes or no")?)
                    .into();
                    // The FIRST forecast is what gets graded (invariant #6): the
                    // belief recorded before the answer was known. Reporting the
                    // last one here told a reviser their score was the one they
                    // arrived at after the evidence came in.
                    let prob = ledger.claims[idx].first_prob().unwrap_or(0.5);
                    let final_prob = ledger.claims[idx].current_prob();
                    let revisions = ledger.claims[idx].forecasts.len();
                    ledger.claims[idx].resolution = Some(Resolution {
                        at: now,
                        outcome: Some(o),
                        value: None,
                        note: note.clone(),
                        resolved_by: None,
                    });
                    store::save(&path, &ledger).map_err(|e| format!("saving: {e}"))?;
                    let truth_f = if o.happened() { 1.0 } else { 0.0 };
                    let brier = (prob - truth_f).powi(2);
                    let final_brier = final_prob.map(|fp| (fp - truth_f).powi(2));
                    if cli.json {
                        out_json(json!({
                            "id": cid,
                            "kind": kind,
                            "outcome": o.happened(),
                            "prob": prob,
                            "brier": brier,
                            "score_basis": "first",
                            "final_prob": final_prob,
                            "final_brier": final_brier,
                        }));
                    } else {
                        let truth = if o.happened() { "TRUE" } else { "FALSE" };
                        println!(
                            "[{cid}] resolved {truth}.  you said {}  →  Brier {:.3} on this one",
                            chance(prob),
                            brier
                        );
                        if revisions > 1 {
                            if let (Some(fp), Some(fb)) = (final_prob, final_brier) {
                                println!(
                                    "  graded on your FIRST forecast; you later revised to {} ({:.3} — shown, not graded)",
                                    chance(fp),
                                    fb
                                );
                            }
                        }
                    }
                }
                ClaimKind::Numeric => {
                    if outcome.is_some() {
                        return Err("this is a numeric claim; resolve it with --value N".into());
                    }
                    let v = value.ok_or("resolve a numeric claim with --value N")?;
                    let iv = ledger.claims[idx]
                        .current_interval()
                        .ok_or("numeric claim has no interval forecast")?;
                    ledger.claims[idx].resolution = Some(Resolution {
                        at: now,
                        outcome: None,
                        value: Some(v),
                        note: note.clone(),
                        resolved_by: None,
                    });
                    store::save(&path, &ledger).map_err(|e| format!("saving: {e}"))?;
                    let ns = NumericSample {
                        low: iv.low,
                        high: iv.high,
                        level: iv.level,
                        value: v,
                    };
                    let w = scoring::winkler(&ns);
                    let caught = ns.contains();
                    if cli.json {
                        out_json(
                            json!({"id": cid, "kind": kind, "value": v, "interval": iv, "inside": caught, "winkler": w}),
                        );
                    } else {
                        let verdict = if caught { "caught it" } else { "MISSED" };
                        println!(
                            "[{cid}] resolved value {v}.  interval [{}, {}] {verdict}  →  Winkler {:.3}",
                            iv.low, iv.high, w
                        );
                    }
                }
            }
        }

        Cmd::Void { id, reason } => {
            let reason = reason.trim().to_string();
            if reason.is_empty() {
                return Err("a void needs a reason — it is the whole record of why".into());
            }
            let idx = ledger.index_of(id)?;
            let c = &mut ledger.claims[idx];
            if c.is_void() {
                return Err(format!("[{}] is already void", c.id));
            }
            // A resolved claim has had its answer seen. Voiding it then removes the
            // outcome from every score, and the ones people void are the misses.
            if c.is_resolved() {
                return Err(format!(
                    "[{}] is already resolved, and a resolved claim cannot be voided: that would remove an outcome after it was seen. A void is for a question that stopped making sense before you knew the answer.",
                    c.id
                ));
            }
            let cid = c.id.clone();
            c.void = Some(anamnesis::model::Void {
                at: Utc::now(),
                reason: reason.clone(),
            });
            store::save(&path, &ledger).map_err(|e| format!("saving: {e}"))?;
            if cli.json {
                out_json(json!({"id": cid, "void": true, "reason": reason}));
            } else {
                println!("[{cid}] voided — excluded from every score, kept in history.");
                println!("  reason: {reason}");
            }
        }

        Cmd::Amend {
            id,
            statement,
            tags,
        } => {
            if statement.is_none() && tags.is_none() {
                return Err("nothing to amend — pass --statement and/or --tags".into());
            }
            let idx = ledger.index_of(id)?;
            let c = &mut ledger.claims[idx];
            // Amending after the answer is known would let the record be rewritten
            // to match the outcome, which is the failure this whole tool exists to
            // prevent.
            if c.is_resolved() {
                return Err(format!(
                    "[{}] is already resolved — a resolved claim is the record, and the record does not change",
                    c.id
                ));
            }
            let cid = c.id.clone();
            let mut am = anamnesis::model::Amendment {
                at: Utc::now(),
                old_statement: None,
                new_statement: None,
                old_tags: None,
                new_tags: None,
            };
            if let Some(new) = statement {
                let new = new.trim().to_string();
                if new.is_empty() {
                    return Err("statement must not be empty".into());
                }
                am.old_statement = Some(c.statement.clone());
                am.new_statement = Some(new.clone());
                c.statement = new;
            }
            if let Some(new) = tags {
                let parsed: Vec<String> = new
                    .split(',')
                    .map(|t| t.trim().to_lowercase())
                    .filter(|t| !t.is_empty())
                    .collect();
                am.old_tags = Some(c.tags.clone());
                am.new_tags = Some(parsed.clone());
                c.tags = parsed;
            }
            c.amendments.push(am);
            let statement = ledger.claims[idx].statement.clone();
            let tags = ledger.claims[idx].tags.clone();
            store::save(&path, &ledger).map_err(|e| format!("saving: {e}"))?;
            if cli.json {
                out_json(json!({"id": cid, "statement": statement, "tags": tags}));
            } else {
                println!("[{cid}] amended — \"{}\"", printable(&statement));
                if !tags.is_empty() {
                    println!("  tags: {}", tags.join(", "));
                }
                println!("  the previous wording is kept in the claim's history.");
            }
        }

        Cmd::List {
            open,
            resolved,
            due,
            tag,
            void,
        } => {
            let today = Utc::now().date_naive();
            let tagf = tag.as_ref().map(|t| t.to_lowercase());
            let keep = |c: &Claim| {
                if let Some(t) = &tagf {
                    if !c.tags.iter().any(|x| x == t) {
                        return false;
                    }
                }
                // Voided claims are shown only when asked for: they are history,
                // not open work, and they are not part of any score.
                if *void {
                    return c.is_void();
                }
                if c.is_void() {
                    return false;
                }
                if *due {
                    c.is_due(today)
                } else if *open {
                    c.is_open()
                } else if *resolved {
                    c.is_resolved()
                } else {
                    true
                }
            };

            if cli.json {
                let arr: Vec<Value> = ledger
                    .claims
                    .iter()
                    .filter(|c| keep(c))
                    .map(|c| {
                        json!({
                            "id": c.id,
                            "kind": c.kind,
                            "statement": c.statement,
                            "prob": c.current_prob(),
                            "interval": c.current_interval(),
                            "tags": c.tags,
                            "resolve_by": c.resolve_by,
                            "resolved": c.is_resolved(),
                            "void": c.is_void(),
                            "outcome": c.outcome().map(|o| o.happened()),
                            "value": c.value(),
                        })
                    })
                    .collect();
                out_json(json!(arr));
                return Ok(());
            }

            let mut shown = 0;
            for c in ledger.claims.iter().filter(|c| keep(c)) {
                shown += 1;
                let belief = match c.kind {
                    ClaimKind::Binary => {
                        c.current_prob().map(chance).unwrap_or_else(|| "  ?".into())
                    }
                    ClaimKind::Numeric => c
                        .current_interval()
                        .map(|i| format!("[{},{}]", i.low, i.high))
                        .unwrap_or_else(|| "  ?".into()),
                };
                let status = match c.kind {
                    _ if c.is_void() => "– void".to_string(),
                    ClaimKind::Binary => match c.outcome() {
                        Some(Outcome::True) => "✓ true".to_string(),
                        Some(Outcome::False) => "✗ false".to_string(),
                        None => open_status(c, today),
                    },
                    ClaimKind::Numeric => match c.value() {
                        Some(v) => format!("= {v}"),
                        None => open_status(c, today),
                    },
                };
                let tags = if c.tags.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", printable(&c.tags.join(",")))
                };
                println!(
                    "{:<6}  {:>9}  {:<11}  {}{tags}",
                    c.id,
                    belief,
                    status,
                    truncate(&printable(&c.statement), 52)
                );
            }
            if shown == 0 {
                println!("(no matching claims)");
            }
        }

        Cmd::Show { id } => {
            let idx = ledger.index_of(id)?;
            let c = &ledger.claims[idx];
            if cli.json {
                out_json(serde_json::to_value(c).map_err(|e| e.to_string())?);
                return Ok(());
            }
            println!("[{}]  {}", c.id, printable(&c.statement));
            println!(
                "  kind: {}",
                match c.kind {
                    ClaimKind::Binary => "binary",
                    ClaimKind::Numeric => "numeric",
                }
            );
            println!("  created {}", c.created_at.date_naive());
            if let Some(d) = c.resolve_by {
                println!("  resolve by {d}");
            }
            if !c.tags.is_empty() {
                println!("  tags: {}", printable(&c.tags.join(", ")));
            }
            if let Some(check) = c.pinned() {
                let shown = printable(check);
                let to_fail = if c.is_to_fail() {
                    ", which is to fail"
                } else {
                    ""
                };
                println!(
                    "  check: `{shown}`{to_fail} — settle it with: ana run {} -- {shown}",
                    c.id
                );
            }
            if let Some(v) = &c.void {
                println!(
                    "  VOID since {} — excluded from every score",
                    v.at.date_naive()
                );
                println!("    reason: {}", printable(&v.reason));
            }
            for a in &c.amendments {
                if let (Some(o), Some(n)) = (&a.old_statement, &a.new_statement) {
                    println!(
                        "  amended {}: \"{}\" → \"{}\"",
                        a.at.date_naive(),
                        printable(o),
                        printable(n)
                    );
                }
                if let (Some(o), Some(n)) = (&a.old_tags, &a.new_tags) {
                    println!(
                        "  amended {}: tags [{}] → [{}]",
                        a.at.date_naive(),
                        printable(&o.join(", ")),
                        printable(&n.join(", "))
                    );
                }
            }
            println!("  forecasts:");
            for (i, f) in c.forecasts.iter().enumerate() {
                let marker = if i + 1 == c.forecasts.len() {
                    "→"
                } else {
                    " "
                };
                let belief = match (f.prob, f.interval) {
                    (Some(p), _) => chance(p),
                    (_, Some(iv)) => {
                        format!("[{}, {}] @ {}", iv.low, iv.high, chance(iv.level))
                    }
                    _ => "?".into(),
                };
                println!("    {marker} {}  {}", f.at.date_naive(), belief);
                if let Some(b) = &f.because {
                    println!("        because: {}", printable(b));
                }
            }
            match &c.resolution {
                Some(r) => {
                    match c.kind {
                        ClaimKind::Binary => {
                            let truth = if c.outcome().map(|o| o.happened()).unwrap_or(false) {
                                "TRUE"
                            } else {
                                "FALSE"
                            };
                            let how = match r.resolved_by {
                                Some(anamnesis::model::ResolvedBy::Auto) => {
                                    "  (graded from the exit status of the command pinned when it was logged)"
                                }
                                Some(anamnesis::model::ResolvedBy::Human) => {
                                    "  (graded by a human)"
                                }
                                _ => "",
                            };
                            println!("  resolved {truth} on {}{how}", r.at.date_naive());
                            if let Some(s) = c.sample() {
                                println!(
                                    "    Brier on your FIRST forecast: {:.3}",
                                    (s.prob - s.outcome).powi(2)
                                );
                                if let Some(f) = c.sample_final() {
                                    if (f.prob - s.prob).abs() > 1e-9 {
                                        println!(
                                            "    (final forecast {:.2} would score {:.3} — shown, not graded)",
                                            f.prob,
                                            (f.prob - f.outcome).powi(2)
                                        );
                                    }
                                }
                            }
                        }
                        ClaimKind::Numeric => {
                            if let Some(ns) = c.numeric_sample() {
                                let verdict = if ns.contains() { "inside" } else { "OUTSIDE" };
                                println!(
                                    "  resolved value {} on {} ({verdict} the interval)",
                                    ns.value,
                                    r.at.date_naive()
                                );
                                println!(
                                    "    Winkler on final interval: {:.3}",
                                    scoring::winkler(&ns)
                                );
                            }
                        }
                    }
                    if let Some(failed) = &c.failed_tests {
                        println!("    failed: {failed}");
                    }
                    if let Some(n) = &r.note {
                        println!("    post-mortem: {}", printable(n));
                    }
                }
                None => println!("  (open — reality has not yet spoken)"),
            }
        }

        Cmd::Report {
            tag,
            bins,
            plain,
            html,
            badge,
        } => {
            let today = Utc::now().date_naive();
            let tag = tag.as_deref();
            if cli.json {
                println!("{}", report::render_json(&ledger, tag, *bins, today));
            } else if *html {
                print!("{}", report::render_html(&ledger, tag, *bins, today));
            } else if *badge {
                print!("{}", report::render_badge_svg(&ledger, tag, *bins, today));
            } else if *plain {
                print!("{}", report::render_plain(&ledger, tag, *bins, today));
            } else {
                print!("{}", report::render(&ledger, tag, *bins, today));
            }
        }

        Cmd::Decide {
            prob,
            stake,
            verify_cost,
            tag,
        } => {
            let p = *prob;
            if !(0.0..=1.0).contains(&p) {
                return Err(format!("prob must be between 0 and 1, got {p}"));
            }
            scoring::check_cost("stake", *stake)?;
            scoring::check_cost("verify cost", *verify_cost)?;
            // Correct the number through the earned map (if any), then threshold by
            // the stakes — the same evidence gate as the report and the MCP tools.
            let (recal, earned, n, e) =
                report::earned_recalibration(&ledger, tag.as_deref(), Utc::now().date_naive());
            let map = if earned { recal } else { None };
            let d = scoring::decide(p, map, *stake, *verify_cost);
            let verb = match d.act {
                scoring::Act::Proceed => "PROCEED",
                scoring::Act::Verify => "VERIFY",
                scoring::Act::Abstain => "ABSTAIN",
            };
            if cli.json {
                println!(
                    "{}",
                    json!({
                        "act": verb.to_lowercase(),
                        "stated": p,
                        "adjusted": d.adjusted_p,
                        "proceed_threshold": d.proceed_threshold,
                        "margin": d.margin,
                        "stake": *stake,
                        "verify_cost": *verify_cost,
                        "used_recalibration": earned,
                        "map_kind": d.map_kind.as_str(),
                        "n": n,
                        "eprocess": e,
                    })
                );
            } else {
                let gloss = match d.act {
                    scoring::Act::Proceed => "confidence clears the bar for the stakes",
                    scoring::Act::Verify => "in the doubt zone — check before you commit: run it here if you can; if it lives off this machine, read the primary source",
                    scoring::Act::Abstain => {
                        "more likely to fail than succeed — replan or escalate"
                    }
                };
                let corr = if earned {
                    format!(
                        "  (corrected {}→{} from {n} resolved calls)",
                        chance(p),
                        chance(d.adjusted_p)
                    )
                } else {
                    String::new()
                };
                println!("{verb}  —  {gloss}");
                println!(
                    "  need ≥{} to proceed at stake {:.1}; you have {}{corr}",
                    chance(d.proceed_threshold),
                    *stake,
                    chance(d.adjusted_p)
                );
                // A collapsed map returns the same act for every stated p. Say so,
                // or it reads as the gate ignoring the input.
                if d.map_kind == scoring::MapKind::Constant {
                    println!(
                        "  note: your stated confidence hasn't tracked outcomes over {n} calls, so the number you gave was replaced with your base rate — every --prob returns this same answer until that changes."
                    );
                }
            }
        }

        Cmd::Import { file, dry_run } => cmd_import(&cli, &path, &mut ledger, file, *dry_run)?,

        Cmd::Export {
            anonymize,
            out,
            keep_tags,
        } => cmd_export(&ledger, *anonymize, out.as_deref(), keep_tags.as_deref())?,

        // All handled at the top of run(), before any ledger load.
        Cmd::Mcp | Cmd::Where | Cmd::Demo { .. } | Cmd::Hook { .. } | Cmd::Trial { .. } => {
            unreachable!("dispatched before the ledger load")
        }
    }
    Ok(())
}

fn open_status(c: &Claim, today: NaiveDate) -> String {
    match c.resolve_by {
        Some(d) if d <= today => format!("● due {d}"),
        Some(d) => format!("○ by {d}"),
        None => "○ open".to_string(),
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probabilities_are_read_as_people_write_them() {
        for (s, want) in [
            ("0.7", 0.7),
            (".7", 0.7),
            ("70%", 0.7),
            ("0%", 0.0),
            ("100%", 1.0),
            ("1", 1.0),
        ] {
            assert!((prob_arg(s).unwrap() - want).abs() < 1e-12, "{s}");
        }
        assert!(prob_arg("70").unwrap_err().contains("write 70% or 0.7"));
        for bad in ["-0.2", "1.5", "150%", "nan", "inf", "seventy"] {
            assert!(prob_arg(bad).is_err(), "{bad} was accepted");
        }
    }
}
