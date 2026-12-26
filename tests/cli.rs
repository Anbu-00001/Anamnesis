//! End-to-end tests that drive the compiled `ana` binary exactly as a user
//! would, against a throwaway ledger file. These prove the whole pipeline —
//! parsing, storage, the immutability of resolved history, and reporting —
//! not just the math in isolation.

use std::io::Write;
use std::process::{Command, Stdio};

fn ana(data: &str, args: &[&str]) -> (String, String, bool) {
    let out = Command::new(env!("CARGO_BIN_EXE_ana"))
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("AI_AGENT")
        .arg("--data")
        .arg(data)
        .args(args)
        .output()
        .expect("failed to run ana");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.success(),
    )
}

/// Add a binary claim at `prob` and immediately resolve it `outcome` (yes/no),
/// going through the real CLI both times — the canned way to grow a ledger.
/// A past `--by` date, so the claim lands in the evidence sequence immediately.
/// The sequential test orders by resolve-by (fixed at creation) and only counts
/// claims whose date has passed — a claim with no date has no outcome-independent
/// place in the sequence and is deliberately excluded.
/// Due the day it is written, so it counts at once. A deadline in the past is refused.
fn due_now() -> String {
    chrono::Utc::now().date_naive().to_string()
}

fn add_resolve(data: &str, prob: &str, outcome: &str) {
    let (o, _, ok) = ana(
        data,
        &["add", "canned claim", "-p", prob, "--by", &due_now()],
    );
    assert!(ok, "add({prob}) failed: {o}");
    let id = extract_id(&o);
    let (o, e, ok) = ana(data, &["resolve", &id, outcome]);
    assert!(ok, "resolve({id},{outcome}) failed: {o}{e}");
}

/// Drive the `ana mcp` JSON-RPC server: write each request line to stdin, close
/// the pipe, and return everything it wrote to stdout.
fn ana_mcp(data: &str, requests: &[&str]) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ana"))
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("AI_AGENT")
        .arg("--data")
        .arg(data)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("failed to spawn `ana mcp`");
    {
        let stdin = child.stdin.as_mut().expect("mcp stdin");
        for r in requests {
            writeln!(stdin, "{r}").expect("write mcp request");
        }
    } // stdin dropped here → EOF → server loop exits
    let out = child.wait_with_output().expect("wait for `ana mcp`");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Pull the `[id]` out of a line like: `added [abc123]  30%  "..."`.
fn extract_id(stdout: &str) -> String {
    let line = stdout.lines().next().expect("no output");
    let start = line.find('[').expect("no [") + 1;
    let end = line.find(']').expect("no ]");
    line[start..end].to_string()
}

#[test]
fn full_lifecycle() {
    let dir = std::env::temp_dir().join(format!("ana_it_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ledger.json");
    let data = path.to_str().unwrap();

    // add ----------------------------------------------------------------
    let (o, _, ok) = ana(
        data,
        &[
            "add",
            "It rains tomorrow",
            "-p",
            "0.3",
            "--tags",
            "weather",
            "--because",
            "dry front",
        ],
    );
    assert!(ok, "add should succeed");
    let id = extract_id(&o);
    assert_eq!(id.len(), 6, "id should be 6 hex chars, got '{id}'");

    // update keeps history ----------------------------------------------
    let (o, _, ok) = ana(
        data,
        &["update", &id, "-p", "0.6", "--because", "front stalled"],
    );
    assert!(ok);
    assert!(
        o.contains("30% → 60%"),
        "update should show the transition, got: {o}"
    );

    // list --open shows it ----------------------------------------------
    let (o, _, ok) = ana(data, &["list", "--open"]);
    assert!(ok && o.contains(&id), "open list should contain the claim");

    // resolve ------------------------------------------------------------
    let (o, _, ok) = ana(
        data,
        &["resolve", &id, "yes", "--note", "stalled as feared"],
    );
    assert!(ok && o.contains("resolved TRUE"), "resolve output: {o}");

    // resolved history is final -----------------------------------------
    let (_, e, ok) = ana(data, &["resolve", &id, "no"]);
    assert!(
        !ok && e.contains("already resolved"),
        "double-resolve must fail: {e}"
    );
    let (_, e, ok) = ana(data, &["update", &id, "-p", "0.9"]);
    assert!(
        !ok && e.contains("already resolved"),
        "updating resolved must fail: {e}"
    );

    // show renders the full palimpsest ----------------------------------
    let (o, _, ok) = ana(data, &["show", &id]);
    assert!(ok);
    assert!(o.contains("resolved TRUE"));
    assert!(
        o.contains("dry front") && o.contains("front stalled"),
        "both reasons should survive"
    );
    // The graded figure is the FIRST forecast; the final one is shown beside it,
    // labelled as not graded.
    assert!(o.contains("Brier on your FIRST forecast"));
    assert!(
        o.contains("shown, not graded"),
        "the revised forecast must be visible but clearly ungraded:\n{o}"
    );

    // report works on a real ledger -------------------------------------
    let (o, _, ok) = ana(data, &["report"]);
    assert!(ok && o.contains("Brier score"), "{o}");
    // A handful of graded calls: the diagram and the band would describe noise.
    assert!(o.contains("Below 10, the band"), "{o}");
    assert!(!o.contains("Reliability diagram"), "{o}");

    // input validation ---------------------------------------------------
    let (_, e, ok) = ana(data, &["add", "bad", "-p", "1.5"]);
    assert!(
        !ok && e.contains("between 0 and 1"),
        "out-of-range prob must be rejected: {e}"
    );

    // ambiguous / missing ids are friendly errors -----------------------
    let (_, e, ok) = ana(data, &["show", "zzzzzz"]);
    assert!(!ok && e.contains("no claim matches"));

    std::fs::remove_dir_all(&dir).ok();
}

/// End-to-end proof of Tier 1: the report surfaces the anytime-valid e-process
/// and gates the recalibration map on real evidence — through the actual binary.
#[test]
fn tier1_report_surfaces_eprocess_and_recalibration() {
    let dir = std::env::temp_dir().join(format!("ana_t1_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ledger.json");
    let data = path.to_str().unwrap();

    // 1) Too few, unremarkable resolutions → the e-process must report NO evidence
    //    and the report must NOT offer a correction (never recalibrate on noise).
    add_resolve(data, "0.6", "yes");
    add_resolve(data, "0.5", "no");
    add_resolve(data, "0.7", "yes");
    let (o, _, ok) = ana(data, &["report"]);
    assert!(ok, "report should succeed");
    assert!(o.contains("Is it real?"), "e-process line missing:\n{o}");
    // Three graded calls is not "no evidence of miscalibration", it is "not
    // enough data" — and the report must say which, with the number.
    assert!(
        o.contains("not enough graded calls yet"),
        "small n must read as not-enough-data, not as a verdict:\n{o}"
    );
    assert!(
        !o.contains("Recalibration"),
        "must NOT offer a correction without evidence:\n{o}"
    );

    // 2) Pile on gross, consistent miscalibration — "10% sure" but it always
    //    happens — until the e-value blows past the significance threshold.
    for _ in 0..15 {
        add_resolve(data, "0.1", "yes");
    }
    let (o, _, ok) = ana(data, &["report"]);
    assert!(ok);
    assert!(
        o.contains("REAL"),
        "gross miscalibration should read as REAL:\n{o}"
    );
    assert!(
        o.contains("Recalibration"),
        "with evidence, a correction should appear:\n{o}"
    );
    // Tier 2 surfaces: a bootstrap band on the Brier, a recency trend (n ≥ 10),
    // and the confidence-vocabulary line.
    assert!(o.contains("bootstrap band"), "Brier band missing:\n{o}");
    assert!(o.contains("Lately"), "recency trend missing at n≥10:\n{o}");
    assert!(o.contains("Confidence vocab"), "vocab line missing:\n{o}");
    assert!(
        o.contains("Selective"),
        "selective-prediction line missing:\n{o}"
    );

    // 3) The JSON view exposes both, machine-readable, for any agent.
    let (o, _, ok) = ana(data, &["--json", "report"]);
    assert!(ok);
    assert!(
        o.contains("\"eprocess\""),
        "JSON must carry the e-value:\n{o}"
    );
    assert!(
        o.contains("\"recalibration\""),
        "JSON must carry the map:\n{o}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// End-to-end proof that the MCP `recalibrate` tool works over real stdio JSON-RPC
/// and honours the evidence gate (unchanged on noise, corrected once earned).
#[test]
fn mcp_recalibrate_tool_end_to_end() {
    let dir = std::env::temp_dir().join(format!("ana_mcp_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ledger.json");
    let data = path.to_str().unwrap();

    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#;
    let call = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"recalibrate","arguments":{"prob":0.6}}}"#;

    // Empty ledger → no evidence → the tool hands the number back UNCHANGED.
    let resp = ana_mcp(data, &[init, call]);
    assert!(
        resp.contains("\"protocolVersion\""),
        "initialize must respond:\n{resp}"
    );
    assert!(
        resp.contains("unchanged"),
        "no evidence ⇒ unchanged:\n{resp}"
    );

    // Now teach it a gross, consistent miscalibration and the tool must correct.
    for _ in 0..15 {
        add_resolve(data, "0.1", "yes");
    }
    let resp = ana_mcp(data, &[init, call]);
    assert!(
        resp.contains("corrected from"),
        "with evidence the tool should correct:\n{resp}"
    );
    // The advertised tool list must include recalibrate.
    let list = ana_mcp(data, &[r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#]);
    assert!(
        list.contains("\"recalibrate\""),
        "tools/list must advertise recalibrate:\n{list}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// End-to-end proof of stakes-weighting: a stake-weighted Brier appears once
/// stakes vary, and a negative stake is rejected — through the real binary.
#[test]
fn stakes_weighting_end_to_end() {
    let dir = std::env::temp_dir().join(format!("ana_stake_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ledger.json");
    let data = path.to_str().unwrap();

    // Three ordinary (default-stake) calls…
    for _ in 0..3 {
        add_resolve(data, "0.6", "yes");
    }
    // …and one high-stake call that gets blown.
    let (o, _, ok) = ana(data, &["add", "high stakes", "-p", "0.9", "--stake", "5"]);
    assert!(ok, "add --stake should succeed: {o}");
    let id = extract_id(&o);
    let (_, e, ok) = ana(data, &["resolve", &id, "no"]);
    assert!(ok, "resolve should succeed: {e}");

    // The stake-weighted Brier line appears only because stakes vary.
    let (o, _, ok) = ana(data, &["report"]);
    assert!(ok);
    assert!(
        o.contains("Stake-weighted"),
        "stake-weighted Brier should appear when stakes vary:\n{o}"
    );

    // A negative stake is a friendly error.
    let (_, e, ok) = ana(data, &["add", "bad", "-p", "0.5", "--stake=-1"]);
    assert!(
        !ok && e.contains("stake must be"),
        "negative stake must be rejected: {e}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// End-to-end proof of the elicitation protocol: a second "consider the opposite"
/// estimate is averaged into the logged probability, and the outside-view
/// reference class is recorded in the reasoning trail.
#[test]
fn dialectical_elicitation_end_to_end() {
    let dir = std::env::temp_dir().join(format!("ana_elicit_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ledger.json");
    let data = path.to_str().unwrap();

    let (o, _, ok) = ana(
        data,
        &[
            "add",
            "the refactor's tests pass first try",
            "-p",
            "0.7",
            "--second-prob",
            "0.5",
            "--reference-class",
            "similar refactors pass ~60%",
            "--because",
            "looks clean",
        ],
    );
    assert!(ok, "add with elicitation should succeed: {o}");
    // 0.7 and 0.5 average to 0.60 — that is what gets logged.
    assert!(
        o.contains("60%"),
        "logged probability should be the dialectical mean 60%:\n{o}"
    );
    let id = extract_id(&o);

    // The reasoning trail records the outside view, both estimates, and the note.
    let (o, _, ok) = ana(data, &["show", &id]);
    assert!(ok);
    assert!(
        o.contains("outside view: similar refactors pass ~60%"),
        "{o}"
    );
    assert!(o.contains("dialectical 0.70 & 0.50 → 0.60"), "{o}");
    assert!(o.contains("looks clean"), "{o}");

    std::fs::remove_dir_all(&dir).ok();
}

/// Add a binary claim carrying tags and resolve it, through the real CLI.
fn add_resolve_tagged(data: &str, prob: &str, outcome: &str, tags: &str) {
    let (o, _, ok) = ana(
        data,
        &[
            "add",
            "canned claim",
            "-p",
            prob,
            "--tags",
            tags,
            "--by",
            &due_now(),
        ],
    );
    assert!(ok, "tagged add({prob}) failed: {o}");
    let id = extract_id(&o);
    let (o, e, ok) = ana(data, &["resolve", &id, outcome]);
    assert!(ok, "resolve({id},{outcome}) failed: {o}{e}");
}

/// Add an 80% interval and resolve it to a value that falls outside — a miss.
/// `--interval 120 180` was more than a third of the intervals agents typed, and each was refused.
/// So was every range that begins below zero, and an answer below zero.
#[test]
fn an_interval_may_be_two_numbers_and_begin_below_zero() {
    let dir = std::env::temp_dir().join(format!("ana_two_numbers_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ledger.json");
    let data = path.to_str().unwrap();
    let add = |typed: &[&str]| {
        let mut args = vec!["add"];
        args.extend(typed);
        ana(data, &args)
    };

    for (typed, range) in [
        (&["ms", "--interval", "120..180"][..], "[120, 180]"),
        (&["ms", "--interval", "120", "180"], "[120, 180]"),
        (&["--interval", "120", "180", "ms"], "[120, 180]"),
        (&["--interval", "120..180", "ms"], "[120, 180]"),
        // Six digits can be the id of a claim to update.
        (&["--interval", "120..180", "204816"], "[120, 180]"),
        (
            &["ms", "--interval", "1.5", "2", "--level", "0.9"],
            "[1.5, 2]",
        ),
        (&["ms", "--interval", "-5", "5"], "[-5, 5]"),
        (&["ms", "--interval", "-5", "-1.5"], "[-5, -1.5]"),
        (&["ms", "--interval", "-5..5"], "[-5, 5]"),
        (&["ms", "--interval=-5..5"], "[-5, 5]"),
    ] {
        let (o, e, ok) = add(typed);
        assert!(ok && o.contains(range), "{typed:?}: {o}{e}");
    }
    let (o, _, _) = add(&["ms", "--interval", "-9", "5"]);
    let id = extract_id(&o);
    let (o, e, ok) = ana(data, &["update", &id, "--interval", "-8", "4"]);
    assert!(ok && o.contains("[-8, 4]"), "{o}{e}");
    let (o, e, ok) = ana(data, &["resolve", &id, "--value", "-3"]);
    assert!(ok && o.contains("resolved value -3"), "{o}{e}");

    // One number is no interval, nor is the second taken from anywhere else.
    let before = std::fs::read_to_string(data).unwrap();
    for typed in [
        &["ms", "--interval", "120"][..],
        &["--interval", "120", "ms"],
        &["ms", "--interval", "180", "120"],
        &["ms", "--interval", "--level", "0.9"],
        &["ms", "--interval", "1", "2", "3"],
    ] {
        let (o, _, ok) = add(typed);
        assert!(!ok, "{typed:?}: {o}");
    }
    assert_eq!(std::fs::read_to_string(data).unwrap(), before);

    // What stands behind `--` is the command of `ana run`, word for word.
    let (o, _, _) = add(&["t", "--prob", "0.7", "--check", "cargo test"]);
    let id = extract_id(o.lines().last().unwrap());
    let (_, e, ok) = ana(data, &["run", &id, "--", "bench", "--interval", "1", "2"]);
    assert!(!ok && e.contains("`bench --interval 1 2`"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn add_miss_interval(data: &str, interval: &str, value: &str) {
    let (o, _, ok) = ana(data, &["add", "canned interval", "--interval", interval]);
    assert!(ok, "interval add failed: {o}");
    let id = extract_id(&o);
    let (o, e, ok) = ana(data, &["resolve", &id, "--value", value]);
    assert!(ok, "resolve interval({id}) failed: {o}{e}");
}

/// Tier 3 end-to-end: the per-kind multicalibration verdict names the kind that is
/// *really* miscalibrated (anytime-valid, so a fluky small kind cannot trip it), and
/// the numeric side earns a conformal width correction once coverage evidence is real.
#[test]
fn tier3_multicalibration_and_conformal_recalibration() {
    let dir = std::env::temp_dir().join(format!("ana_t3_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ledger.json");
    let data = path.to_str().unwrap();

    // One kind is grossly overconfident ("10% sure" yet it always happens); another
    // is fine. The verdict must single out the bad kind, by name and direction.
    for _ in 0..12 {
        add_resolve_tagged(data, "0.1", "yes", "kind:bug-hypothesis");
    }
    add_resolve_tagged(data, "0.7", "yes", "kind:tests-pass");
    add_resolve_tagged(data, "0.3", "no", "kind:tests-pass");

    let (o, _, ok) = ana(data, &["report"]);
    assert!(ok, "report should succeed:\n{o}");
    // The breakdown keys off whichever grouping the ledger populates; here every
    // claim carries a `kind:` tag, so it picks that one and says so, with K.
    assert!(o.contains("By kind"), "per-kind table missing:\n{o}");
    assert!(
        o.contains("K=2 groups"),
        "K sets the multiplicity threshold, so it must be visible:\n{o}"
    );
    assert!(
        o.contains("'bug-hypothesis' is really overconfident"),
        "multicalibration verdict should name the bad kind:\n{o}"
    );

    // Eight 80% intervals that all miss → coverage evidence becomes REAL and the
    // conformal correction tells the agent to WIDEN (residual ratio 2.0 ⇒ ×2.00).
    for _ in 0..8 {
        add_miss_interval(data, "0..10", "15");
    }
    let (o, _, ok) = ana(data, &["report"]);
    assert!(ok);
    assert!(
        o.contains("Numeric forecasts"),
        "numeric section missing:\n{o}"
    );
    assert!(
        o.contains("Recalibration: WIDEN"),
        "conformal width correction should fire on real evidence:\n{o}"
    );
    assert!(
        o.contains("multiply your interval half-widths by 2.00"),
        "width factor should be the residual quantile 2.00:\n{o}"
    );

    // The JSON view exposes the Tier 3 fields, machine-readable.
    let (o, _, ok) = ana(data, &["--json", "report"]);
    assert!(ok);
    for key in [
        "\"coverage_shrunk\"",
        "\"coverage_eprocess\"",
        "\"width_factor\"",
        "\"eprocess\"",
    ] {
        assert!(o.contains(key), "JSON must carry {key}:\n{o}");
    }

    std::fs::remove_dir_all(&dir).ok();
}

/// End-to-end proof of the decision gate: stakes raise the bar to proceed, and an
/// earned recalibration discounts a stated number into a different action — through
/// the real binary and the MCP `decide` tool.
#[test]
fn decision_gate_end_to_end() {
    let dir = std::env::temp_dir().join(format!("ana_decide_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ledger.json");
    let data = path.to_str().unwrap();

    // 1) On a clean ledger (no correction earned), the stakes alone move the bar.
    let (o, _, ok) = ana(data, &["decide", "-p", "0.85"]);
    assert!(
        ok && o.contains("PROCEED"),
        "0.85 at ordinary stake should proceed:\n{o}"
    );
    let (o, _, ok) = ana(data, &["decide", "-p", "0.85", "--stake", "5"]);
    assert!(
        ok && o.contains("VERIFY") && o.contains("96%"),
        "high stakes should demand ~96% and force a verify:\n{o}"
    );
    // A long shot is sent back to replan, not verified.
    let (o, _, _) = ana(data, &["decide", "-p", "0.30"]);
    assert!(o.contains("ABSTAIN"), "a long shot should abstain:\n{o}");

    // 2) Teach the ledger gross overconfidence ("90% sure" that keeps failing). Now
    //    the gate must DISCOUNT a stated 0.9 through the earned correction.
    for _ in 0..12 {
        add_resolve(data, "0.9", "no");
    }
    let (o, _, ok) = ana(data, &["--json", "decide", "-p", "0.9"]);
    assert!(ok, "decide should succeed:\n{o}");
    assert!(
        o.contains("\"used_recalibration\":true"),
        "with evidence the gate must use the correction:\n{o}"
    );
    assert!(
        !o.contains("\"act\":\"proceed\""),
        "a discounted 0.9 must no longer be a blind proceed:\n{o}"
    );

    // 3) The MCP decide tool works over real JSON-RPC stdio and is advertised.
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#;
    let call = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"decide","arguments":{"prob":0.9,"stake":1}}}"#;
    let resp = ana_mcp(data, &[init, call]);
    assert!(
        resp.contains("corrected"),
        "MCP decide must apply the earned correction:\n{resp}"
    );
    let list = ana_mcp(data, &[r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#]);
    assert!(
        list.contains("\"decide\""),
        "tools/list must advertise decide:\n{list}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// End-to-end proof of the resolution-discipline diagnostic: the report flags
/// overdue-unresolved claims and a confidence-profile skew between graded and
/// ungraded calls (the selection-bias / honesty check) — through the real binary.
#[test]
fn resolution_discipline_end_to_end() {
    let dir = std::env::temp_dir().join(format!("ana_disc_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ledger.json");
    let data = path.to_str().unwrap();

    // Grade three BOLD calls…
    add_resolve(data, "0.9", "yes");
    add_resolve(data, "0.85", "no");
    add_resolve(data, "0.95", "yes");
    // …but leave three CAUTIOUS calls open and long past due (the drawer).
    for p in ["0.55", "0.6", "0.5"] {
        let (o, _, ok) = ana(
            data,
            &["add", "cautious & forgotten", "-p", p, "--by", &due_now()],
        );
        assert!(ok, "overdue add failed: {o}");
    }
    // A past deadline is refused at the door, so make these overdue the way time would.
    let mut led: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(data).unwrap()).unwrap();
    for c in led["claims"].as_array_mut().unwrap() {
        if c["statement"] == "cautious & forgotten" {
            c["created_at"] = "2020-01-01T00:00:00Z".into();
            c["forecasts"][0]["at"] = "2020-01-01T00:00:00Z".into();
            c["resolve_by"] = "2020-01-02".into();
        }
    }
    std::fs::write(data, led.to_string()).unwrap();

    let (o, _, ok) = ana(data, &["report"]);
    assert!(ok, "report should succeed:\n{o}");
    assert!(
        o.contains("Resolution discipline"),
        "discipline line missing:\n{o}"
    );
    assert!(
        o.contains("3 claim(s) past due"),
        "overdue warning should name the 3 stale claims:\n{o}"
    );
    assert!(
        o.contains("BOLDER") || o.contains("more CAUTIOUS"),
        "the boldness-skew caveat should fire (graded calls are bolder):\n{o}"
    );

    // JSON carries the machine-readable diagnostic.
    let (o, _, ok) = ana(data, &["--json", "report"]);
    assert!(ok);
    assert!(
        o.contains("\"resolution_discipline\"") && o.contains("\"overdue\": 3"),
        "JSON must carry resolution_discipline with overdue=3:\n{o}"
    );
    assert!(
        o.contains("\"boldness_asmd\""),
        "JSON must carry the ASMD:\n{o}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// The external review loaded the documented example and the tool refused it
/// (`unknown variant 'no'`). The doc is meant to be readable without this program, so its
/// example is loaded here, verbatim, every run.
#[test]
fn the_data_format_example_loads() {
    let doc = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/DATA_FORMAT.md"))
        .unwrap();
    let example = doc
        .split("```json\n")
        .nth(1)
        .and_then(|rest| rest.split("```").next())
        .expect("a json block");
    let dir = std::env::temp_dir().join(format!("ana_docfmt_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let data = dir.join("doc.json");
    std::fs::write(&data, example).unwrap();
    let (o, e, ok) = ana(data.to_str().unwrap(), &["list"]);
    assert!(ok, "the documented example does not load:\n{o}{e}");
    assert!(o.contains("3ef7f5"), "{o}");
    // and the looser spellings a person might write by hand
    for word in ["\"no\"", "\"No\"", "\"YES\"", "false", "true", "0"] {
        std::fs::write(&data, example.replace("\"false\"", word)).unwrap();
        let (o, e, ok) = ana(data.to_str().unwrap(), &["list"]);
        assert!(ok, "outcome {word} was refused:\n{o}{e}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A spreadsheet saves "CSV UTF-8" with a mark before the first letter, which was read as part of the
/// first column's name: the file was refused for want of the `statement` that stood there.
#[test]
fn a_table_saved_by_a_spreadsheet_is_imported() {
    let dir = std::env::temp_dir().join(format!("ana_bom_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (ledger, csv) = (dir.join("l.json"), dir.join("in.csv"));
    let (ledger, csv) = (ledger.to_str().unwrap(), csv.to_str().unwrap());
    let table = "\u{feff}Statement,Prob,Outcome\r\nrain,0.7, TRUE \r\nsnow,0.2,f\r\n";
    std::fs::write(csv, table).unwrap();
    let (o, e, ok) = ana(ledger, &["import", csv]);
    assert!(ok && o.contains("imported 2"), "{o}{e}");
    let (o, _, _) = ana(ledger, &["list"]);
    assert!(o.contains("✓ true") && o.contains("✗ false"), "{o}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `ana list --void` showed each claim that was taken back as "○ open".
#[test]
fn a_voided_claim_is_listed_as_void() {
    let dir = std::env::temp_dir().join(format!("ana_void_list_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let ledger = dir.join("l.json");
    let ledger = ledger.to_str().unwrap();
    let (o, _, _) = ana(ledger, &["add", "nobody asks any more", "--prob", "0.5"]);
    let id = extract_id(&o);
    assert!(ana(ledger, &["void", &id, "--reason", "dropped"]).2);
    let (o, _, _) = ana(ledger, &["list", "--void"]);
    assert!(o.contains("void") && !o.contains("open"), "{o}");
    let (o, _, _) = ana(ledger, &["--json", "list", "--void"]);
    let listed: serde_json::Value = serde_json::from_str(&o).unwrap();
    assert_eq!(listed[0]["void"], true, "{o}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A row that cannot be read is left out and named by its line. An outcome in no word we know must
/// not come in as an open claim, let alone as a no.
#[test]
fn an_import_takes_the_rows_it_can_read_and_names_the_rest() {
    let dir = std::env::temp_dir().join(format!("ana_import_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (ledger, csv) = (dir.join("l.json"), dir.join("in.csv"));
    let (ledger, csv) = (ledger.to_str().unwrap(), csv.to_str().unwrap());
    std::fs::write(
        csv,
        "Statement,prob,created,outcome,tags\n\
         \"rain, or snow\",0.7,2024-01-01,YES,weather\n\
         sun,0.4,2024-01-02,no,\n\
         \n\
         still open,0.5,2024-01-03,,\n\
         who knows,0.5,2024-01-04,maybe,\n\
         too sure,1.7,2024-01-05,yes,\n\
         no number,often,2024-01-06,yes,\n\
         ,0.5,2024-01-07,yes,\n\
         no such day,0.5,2024-02-30,yes,\n",
    )
    .unwrap();

    let (o, e, ok) = ana(ledger, &["import", csv, "--dry-run"]);
    assert!(ok && o.contains("would import 3"), "{o}{e}");
    assert!(!std::path::Path::new(ledger).exists(), "a dry run wrote");

    let (o, e, ok) = ana(ledger, &["import", csv]);
    assert!(ok && o.contains("imported 3"), "{o}{e}");
    for named in [
        "line 6: unreadable outcome 'maybe'",
        "line 7: prob 1.7",
        "line 8: unreadable prob",
        "line 9: empty statement",
        "line 10: could not parse date",
    ] {
        assert!(o.contains(named), "{named} is missing:\n{o}");
    }
    let raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(ledger).unwrap()).unwrap();
    let read: Vec<_> = raw["claims"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["statement"].clone(), c["resolution"]["outcome"].clone()))
        .collect();
    assert_eq!(
        read,
        [
            ("rain, or snow".into(), "true".into()),
            ("sun".into(), "false".into()),
            ("still open".into(), serde_json::Value::Null),
        ]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Git on Windows can put a carriage return before every line end of a checkout. The test above did
/// not find its example in such a file, and bash cannot run such a script. `.gitattributes` keeps
/// git from it.
#[test]
fn a_checkout_has_unix_line_ends_on_every_system() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut folders: Vec<_> = ["docs", "plugin", "scripts"].map(|f| root.join(f)).into();
    let mut read = 0;
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if let Ok(text) = std::fs::read_to_string(&path) {
                assert!(!text.contains('\r'), "{}", path.display());
                read += 1;
            }
        }
    }
    assert!(read >= 30, "only {read} text files were read");
}

/// `ana list | head` closes the pipe after ten lines, and `println!` panics when it finds nobody
/// there. A reader that has read enough is no error. A disk that is full is one.
#[test]
fn a_reader_that_stops_early_is_no_error() {
    let dir = std::env::temp_dir().join(format!("ana_gone_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (data, csv) = (dir.join("ledger.json"), dir.join("in.csv"));
    // More than a pipe holds, so that some of it is still to be written when the reader has gone.
    let rows: String = (0..2000).map(|i| format!("claim {i},0.7,yes\n")).collect();
    std::fs::write(&csv, format!("statement,prob,outcome\n{rows}")).unwrap();
    let data = data.to_str().unwrap();
    let (o, e, ok) = ana(data, &["import", csv.to_str().unwrap()]);
    assert!(ok, "{o}{e}");
    let (o, _, _) = ana(data, &["list"]);
    assert!(o.lines().filter(|l| l.contains("claim ")).count() == 2000);

    let start = |args: &[&str], out: Stdio, err: Stdio| {
        Command::new(env!("CARGO_BIN_EXE_ana"))
            .arg("--data")
            .arg(data)
            .args(args)
            .stdout(out)
            .stderr(err)
            .spawn()
            .unwrap()
    };
    for args in [&["list"][..], &["--json", "list"], &["report"]] {
        let mut child = start(args, Stdio::piped(), Stdio::piped());
        drop(child.stdout.take());
        let out = child.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && said.is_empty(), "{args:?}: {said}");
    }
    // `2>&1 | head`: an error that nobody hears still ends in status 1, not in a panic's 101.
    let mut child = start(&["show", "nosuch"], Stdio::piped(), Stdio::piped());
    drop((child.stdout.take(), child.stderr.take()));
    assert_eq!(child.wait().unwrap().code(), Some(1));

    if let Ok(full) = std::fs::OpenOptions::new().write(true).open("/dev/full") {
        let out = start(&["list"], full.into(), Stdio::piped());
        let out = out.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{said}");
        assert!(said.starts_with("error: writing the output: "), "{said}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
