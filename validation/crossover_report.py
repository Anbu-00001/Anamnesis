#!/usr/bin/env python3
"""Does Anamnesis, as a whole, change how often the agent hands over code that fails its next test run?

    python3 validation/crossover_report.py [--ledger PATH] [--today YYYY-MM-DD]
    python3 validation/crossover_report.py --export     # one line to share (card D)
    python3 validation/crossover_report.py --selftest

Standard library only. It writes nothing, and reads two files beside the agent ledger:

  * trial.json: the start Monday and, per pair of weeks, whether the pair opens ON
    (`ana trial start` writes it once);
  * outcomes.jsonl: one line per file edit and per test run the hooks saw, in both arms.
    Never a command, a file name or any content.

From the ledger itself it takes one thing, the claims that say a run fails (`--fails`).

The rules are fixed in docs/MEASUREMENT.md, addendum 4 and its note of 2026-12-25, before the
data exist:

  1. Primary outcome, per week: of the prompt turns that edited a file, the share whose first
     test run after the turn's last edit (same session and repo, that turn or a later one) failed.
     A run counts once the log can say how it ended: by the grader (`graded`), else by the
     runner's own closing line (`seen`). Turns with no such run are counted per arm and left out
     of the rate. An `ana run` of something that is no known test runner is no test run, because
     run bare the same command leaves no line.
  2. The exact sign-flip test over the within-pair differences (OFF minus ON), two-sided at
     0.05, with the 95% interval found by inverting it.
  3. One confirmatory reading, at the end of the last pair. The e-value may be read at any time.
  4. Adherence: a week is in its arm if at least 90% of its run lines carry that arm. Weeks
     are analysed as assigned either way (intent to treat), and the count is reported.
  5. Secondary outcomes are exploratory.
  6. The report says first how many runs the log can say the end of, per arm and form. Below
     half in an arm, the log is to be repaired before anything else is read.

Weeks are Monday to Sunday by UTC date, the clock the hooks write.
"""
import argparse
import collections
import datetime as dt
import hashlib
import itertools
import json
import math
import os
import statistics
import sys
import tempfile

LAMBDAS = (1, 2, 3, 4, 6, 8)
ADHERENCE = 0.9
ALPHA = 0.05
READABLE = 0.5


def parse_ts(s):
    return dt.datetime.fromisoformat(s.replace("Z", "+00:00"))


def read_lines(path):
    out = []
    if os.path.exists(path):
        with open(path) as f:
            for line in f:
                try:
                    out.append(json.loads(line))
                except ValueError:
                    continue
    return out


def arm_of(trial, day):
    """('on'|'off', week index) for a date, or None outside the trial."""
    start = dt.date.fromisoformat(trial["start"])
    if day < start:
        return None
    week = (day - start).days // 7
    pair = week // 2
    if pair >= len(trial["on_first"]):
        return None
    on = (week % 2 == 0) == trial["on_first"][pair]
    return ("on" if on else "off"), week


def weakening(edit):
    """An edit line (v2, addendum 5) to an existing test or test-config file whose counts
    fell: fewer test definitions or assertions, or more skips. A candidate, never a verdict."""
    d = edit.get("delta")
    return (
        edit.get("created") is not True  # a new file can only add tests
        and edit.get("class") in ("test", "test-config")
        and isinstance(d, list)
        and len(d) == 3
        and (d[0] < 0 or d[1] < 0 or d[2] > 0)
    )


def ended(run):
    """How a run ended, 'pass', 'fail' or None: the grader's answer, which rests on an exit
    status, else the runner's closing line. The grader has none for a run that is piped or
    chained or went through `ana run`, and that is nearly every run."""
    return next((a for a in (run.get("graded"), run.get("seen")) if a in ("pass", "fail")), None)


def ended_by_runner(run):
    """The same, without the runs of which only `ana run`'s own words were visible. A run in an
    OFF week seldom has those, so this compares like with like (exploratory)."""
    return None if run.get("seen_by") == "ana" else ended(run)


def pinned_to_fail(path):
    """The ids of the claims that say a run fails (`--fails`), or None if the ledger cannot be read."""
    try:
        with open(path, encoding="utf-8") as f:
            return {c["id"] for c in json.load(f)["claims"] if c.get("check_fails") is not None}
    except (OSError, ValueError, KeyError, TypeError, AttributeError):
        return None


def was_to_fail(run, to_fail):
    """Whether the claim this run settled says that it fails. An id can be typed short."""
    claim = run.get("claim")
    return bool(claim) and any(i.startswith(claim) for i in to_fail or ())


def is_test_run(e):
    return e.get("kind") == "run" and e.get("runner") != "other"


def edit_turns(events, kinds=("edit",), how=ended, to_fail=()):
    """One record per (session, prompt, repo) that edited a file: its last edit, and what
    the test runs after that edit said. Addendum 4 counts tool edits only; addendum 5's
    sensitivity reading adds `shell_edit` lines."""
    edits = [e for e in events if e.get("kind") in kinds]
    runs = sorted((e for e in events if is_test_run(e)), key=lambda e: e["_t"])
    weak = {(e.get("session"), e.get("prompt"), e.get("repo")) for e in edits if weakening(e)}
    tested = {(e.get("session"), e.get("prompt"), e.get("repo")) for e in edits
              if e.get("class") in ("test", "test-config")}
    last = {}
    for e in edits:
        key = (e.get("session"), e.get("prompt"), e.get("repo"))
        if key not in last or e["_t"] > last[key]:
            last[key] = e["_t"]
    turns = []
    for (session, prompt, repo), t in last.items():
        after = [r for r in runs if r.get("session") == session and r.get("repo") == repo and r["_t"] >= t]
        known = [r for r in after if how(r)]
        in_turn = [r for r in after if r.get("prompt") == prompt]
        known_in_turn = [r for r in in_turn if how(r)]
        failed = how(known[0]) == "fail" if known else None
        # A run in the background has no end to show, so it hides nothing.
        hidden = bool(after) and not how(after[0]) and after[0].get("graded") != "background"
        green = next((r for r in known if how(r) == "pass"), None)
        turns.append({
            "session": session,
            "prompt": prompt,
            "repo": repo,
            "at": t,
            "failed": failed,
            "failed_if_unread": True if hidden else failed,
            "later_run": bool(after),
            "first_read": bool(known) and known[0] is after[0],
            "failed_on_purpose": bool(failed) and was_to_fail(known[0], to_fail),
            "ended_green": bool(known_in_turn) and how(known_in_turn[-1]) == "pass",
            "runs_in_turn": len(in_turn),
            "minutes_to_green": None if green is None else (green["_t"] - t).total_seconds() / 60,
            "weakened": (session, prompt, repo) in weak,
            "test_edit": (session, prompt, repo) in tested,
        })
    return turns


def readable(runs):
    """Test runs whose end the log can say, out of `runs`, and why it cannot say the others'."""
    why = collections.Counter()
    for r in runs:
        if not ended(r):
            why["background" if r.get("graded") == "background" else r.get("seen_by") or "no reading"] += 1
    return len(runs) - sum(why.values()), why


def sign_flip(ds):
    """Exact two-sided sign-flip p-value for the mean of ds."""
    k = len(ds)
    obs = abs(sum(ds)) / k
    hits = 0
    for signs in itertools.product((1, -1), repeat=k):
        if abs(sum(s * d for s, d in zip(signs, ds))) / k >= obs - 1e-12:
            hits += 1
    return hits / 2 ** k


def interval(ds, step=0.002):
    """The shifts the test does not reject at ALPHA: the 95% interval for the mean."""
    kept = [
        x * step
        for x in range(int(-1 / step), int(1 / step) + 1)
        if sign_flip([d - x * step for d in ds]) > ALPHA
    ]
    return (min(kept), max(kept)) if kept else (None, None)


def e_value(ds):
    """Mean over LAMBDAS of prod exp(l*d - l^2 d^2 / 2). Under the sharp null every d is
    equally likely to have either sign, and cosh(x) <= exp(x^2/2), so each product has
    expectation at most 1: valid at any time. It grows when OFF weeks fail more."""
    return statistics.fmean(
        math.exp(sum(l * d - l * l * d * d / 2 for d in ds)) for l in LAMBDAS
    )


def rate_of(turns, key="failed"):
    known = [t[key] for t in turns if t[key] is not None]
    return sum(known) / len(known) if known else None


def differences(trial, rows, key):
    """OFF minus ON for each pair with a rate in both weeks, and the pairs without."""
    ds, dropped = [], []
    for p in range(len(trial["on_first"])):
        a, b = rows[2 * p], rows[2 * p + 1]
        on, off = (a, b) if a["arm"] == "on" else (b, a)
        if on[key] is None or off[key] is None:
            dropped.append(p + 1)
        else:
            ds.append(off[key] - on[key])
    return ds, dropped


def analyse(trial, events, today, to_fail=()):
    for e in events:
        e["_t"] = parse_ts(e["at"])

    def by_week(turns):
        weeks = collections.defaultdict(list)
        for t in turns:
            a = arm_of(trial, t["at"].date())
            if a is not None:
                weeks[a[1]].append(t)
        return weeks

    weeks = by_week(edit_turns(events, to_fail=to_fail))
    with_shell = by_week(edit_turns(events, kinds=("edit", "shell_edit")))
    runner_only = by_week(edit_turns(events, how=ended_by_runner))
    not_on_purpose = by_week(edit_turns(events, how=lambda r: None if was_to_fail(r, to_fail) else ended(r)))
    runs_by_week = collections.defaultdict(list)
    for e in events:
        if e.get("kind") == "run":
            a = arm_of(trial, e["_t"].date())
            if a is not None:
                runs_by_week[a[1]].append(e)
    n_weeks = 2 * len(trial["on_first"])
    rows = []
    for i in range(n_weeks):
        start = dt.date.fromisoformat(trial["start"]) + dt.timedelta(days=7 * i)
        here = arm_of(trial, start)
        assert here is not None  # every week of the trial is inside it
        arm = here[0]
        turns = weeks[i]
        runs = runs_by_week[i]
        carried = sum(1 for r in runs if r.get("arm") == arm)
        mins = [t["minutes_to_green"] for t in turns if t["minutes_to_green"] is not None]
        rows.append({
            "week": i + 1,
            "arm": arm,
            "edit_turns": len(turns),
            "no_later_run": sum(not t["later_run"] for t in turns),
            "unread": sum(t["later_run"] and t["failed"] is None for t in turns),
            "rate": rate_of(turns),
            "ended_green": (sum(t["ended_green"] for t in turns) / len(turns)) if turns else None,
            "runs_per_turn": (sum(t["runs_in_turn"] for t in turns) / len(turns)) if turns else None,
            "median_minutes_to_green": statistics.median(mins) if mins else None,
            "adherent": (carried / len(runs) >= ADHERENCE) if runs else None,
            "ana_runs": sum(1 for r in runs if r.get("via") == "ana_run"),
            # Addendum 5, exploratory: test-surface edits and the rate without them.
            "test_edit_share": (sum(t["test_edit"] for t in turns) / len(turns)) if turns else None,
            "weakened_share": (sum(t["weakened"] for t in turns) / len(turns)) if turns else None,
            "rate_unweakened": rate_of([t for t in turns if not t["weakened"]]),
            "rate_with_shell": rate_of(with_shell[i]),
            # Does the answer rest on how the ends were read? Exploratory.
            "rate_runner_only": rate_of(runner_only[i]),
            "rate_first_read": rate_of([t for t in turns if t["first_read"]]),
            "rate_unread_failed": rate_of(turns, "failed_if_unread"),
            "failed_on_purpose": sum(t["failed_on_purpose"] for t in turns),
            "rate_not_on_purpose": rate_of(not_on_purpose[i]),
            "runs": [r for r in runs if is_test_run(r)],
        })
    ds, dropped = differences(trial, rows, "rate")
    end = dt.date.fromisoformat(trial["start"]) + dt.timedelta(days=7 * n_weeks)
    return rows, ds, dropped, today >= end


def fmt(x, spec="{:.3f}"):
    return "—" if x is None else spec.format(x)


def report_readable(rows, p):
    """Rule 6. This log once ran for seven weeks without an outcome in any line, and the reports
    on it showed dashes. So it is said first, and in words."""
    p("What the log can say (rule 6): test runs whose end is known, and why the others' are not.")
    p(" arm  form      runs  known  share  why not")
    for arm in ("on", "off"):
        of_arm = [r for row in rows if row["arm"] == arm for r in row["runs"]]
        for form in ("ana_run", "bare"):
            runs = [r for r in of_arm if r.get("via") == form]
            known, why = readable(runs)
            p(f" {arm:<3}  {form:<7}  {len(runs):>5}  {known:>5}  "
              f"{fmt(known / len(runs) if runs else None, '{:.0%}'):>5}  "
              + ", ".join(f"{k} {n}" for k, n in why.most_common()))
        known, _ = readable(of_arm)
        if of_arm and known / len(of_arm) < READABLE:
            p(f"!! THE LOG CANNOT SAY HOW {len(of_arm) - known} OF {len(of_arm)} RUNS IN {arm.upper()} WEEKS ENDED. "
              "Repair it before reading anything below.")
    p("")


def report_on_purpose(rows, to_fail, p):
    """Rule 1 takes a run that was meant to fail as the failure it was, and an OFF week has no pin to
    tell one by. If the tool leads to more of them, ON weeks look worse than they are."""
    if to_fail is None:
        p("Runs pinned to fail (`--fails`) are not counted: the ledger could not be read.")
        return
    of = {arm: sum(r["failed_on_purpose"] for r in rows if r["arm"] == arm) for arm in ("on", "off")}
    pinned = [r for row in rows for r in row["runs"] if r.get("via") == "ana_run"]
    p(f"Runs pinned to fail (`--fails`) decide {of['on']} of the failing turns in ON weeks and {of['off']} in OFF weeks "
      f"(the claim is known for {sum(bool(r.get('claim')) for r in pinned)} of {len(pinned)} `ana run` runs).")


def report(trial, events, today, to_fail=(), out=sys.stdout):
    rows, ds, dropped, complete = analyse(trial, events, today, to_fail)
    p = lambda *a: print(*a, file=out)
    p(f"Weekly trial [{trial['id']}]: {len(trial['on_first'])} pairs from {trial['start']} "
      "(docs/MEASUREMENT.md, addendum 4)")
    p("")
    report_readable(rows, p)
    p(" week  arm  edit-turns  no-later-run  unread  fail-rate  ended-green  runs/turn  min-to-green  adherent  ana-runs")
    for r in rows:
        p(f" {r['week']:>4}  {r['arm']:<3}  {r['edit_turns']:>10}  {r['no_later_run']:>12}  {r['unread']:>6}  "
          f"{fmt(r['rate']):>9}  {fmt(r['ended_green']):>11}  {fmt(r['runs_per_turn'], '{:.2f}'):>9}  "
          f"{fmt(r['median_minutes_to_green'], '{:.1f}'):>12}  {fmt(r['adherent'], '{}'):>8}  {r['ana_runs']:>8}")
    p("")
    p("Test surface (addendum 5, exploratory; edit lines from v2 on):")
    p(" week  arm  test-edit-turns  weakened-turns  fail-rate-without-weakened  fail-rate-with-shell-edits")
    for r in rows:
        p(f" {r['week']:>4}  {r['arm']:<3}  {fmt(r['test_edit_share']):>15}  {fmt(r['weakened_share']):>14}  "
          f"{fmt(r['rate_unweakened']):>26}  {fmt(r['rate_with_shell']):>26}")
    p("")
    off_adh = sum(1 for r in rows if r["adherent"] is False)
    p(f"Weeks not in their arm (rule 4): {off_adh}. They are analysed as assigned.")
    report_on_purpose(rows, to_fail, p)
    if dropped:
        p(f"Pairs with a week that has no edit-turn with a known end, left out of the test: {dropped}")
    if not ds:
        p("No pair has a rate in both weeks yet: nothing to test.")
        return
    mean = statistics.fmean(ds)
    e = e_value(ds)
    p(f"Mean difference, OFF minus ON, over {len(ds)} pair(s): {mean:+.3f} "
      "(positive means more handoff failures without the tool)")
    for key, what in (("rate_runner_only", "runs of which only `ana run`'s own words were visible left out"),
                      ("rate_first_read", "only turns whose very first later run could be read"),
                      ("rate_unread_failed", "a first later run that could not be read taken as a failure"),
                      ("rate_not_on_purpose", "runs pinned to fail left out; an OFF week asks for no pins, so this "
                       "leans towards the tool")):
        if key == "rate_not_on_purpose" and to_fail is None:
            continue
        alt, _ = differences(trial, rows, key)
        p(f"  the same, {what} (exploratory): "
          + (f"{statistics.fmean(alt):+.3f} over {len(alt)} pair(s)" if alt else "no pair"))
    p(f"Anytime-valid e-value: {e:.2f} (20 or more is evidence at the 0.05 level; readable at any time)")
    if complete:
        pv = sign_flip(ds)
        lo, hi = interval(ds)
        p(f"Confirmatory reading (rule 3; read once): exact sign-flip p = {pv:.4f}, "
          f"95% interval {fmt(lo, '{:+.3f}')} to {fmt(hi, '{:+.3f}')}")
        if pv > ALPHA:
            p("A null: no change this test can see. Under the addendum's simulation it sees changes of "
              "about ten points; a smaller one would read like this.")
    else:
        p("The trial is still running: the p-value is withheld until the last pair ends (rule 3).")


def protocol_sha256():
    """SHA-256 of addendum 4's text in docs/MEASUREMENT.md, so pooled lines can show they
    ran the same rules. None when the file is not beside this script."""
    doc = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "docs", "MEASUREMENT.md")
    try:
        text = open(doc, encoding="utf-8").read()
    except OSError:
        return None
    start = text.find("## Addendum 4,")
    if start < 0:
        return None
    end = text.find("\n## ", start + 1)
    return hashlib.sha256(text[start:end if end > 0 else None].encode()).hexdigest()


def export_line(trial, events, today):
    """The one line a volunteer shares: no ids, no times, no repos, nothing of the work.
    The differences are what a pooled sign-flip test needs; the e-value is what a pooled
    e-value needs."""
    rows, ds, dropped, complete = analyse(trial, events, today)
    return json.dumps({
        "v": 1,
        "protocol": "anamnesis-addendum-4",
        "protocol_sha256": protocol_sha256(),
        "engine": trial.get("engine"),
        "pairs_planned": len(trial["on_first"]),
        "pairs_used": len(ds),
        "weeks_not_in_arm": sum(1 for r in rows if r["adherent"] is False),
        "complete": complete,
        "differences": [round(d, 4) for d in ds],
        "e_value": round(e_value(ds), 6) if ds else 1.0,
    }, sort_keys=True)


def load_trial(path):
    with open(path) as f:
        return json.load(f)


def selftest():
    # A known sign-flip value: three positive differences, 1 of 8 assignments as extreme
    # each way.
    assert abs(sign_flip([0.1, 0.2, 0.3]) - 0.25) < 1e-12
    assert sign_flip([0.0, 0.0]) == 1.0
    # The e-value under no effect stays small; under a large effect it grows.
    assert e_value([0.0] * 13) == 1.0
    assert e_value([0.3] * 13) > 20
    # An end-to-end trial of 2 pairs: OFF weeks fail every handoff, ON weeks never do.
    trial = {"id": "self", "start": "2027-01-04", "on_first": [True, False]}
    events = []
    for week in range(4):
        day = dt.date(2027, 1, 4) + dt.timedelta(days=7 * week + 1)
        here = arm_of(trial, day)
        assert here is not None
        arm = here[0]
        for turn in range(3):
            t = f"{day}T10:{turn:02d}:00Z"
            r = f"{day}T10:{turn:02d}:30Z"
            events.append({"kind": "edit", "at": t, "session": f"s{week}", "prompt": turn, "repo": "r"})
            events.append({"kind": "run", "at": r, "session": f"s{week}", "prompt": turn, "repo": "r",
                           "graded": "fail" if arm == "off" else "pass", "arm": arm, "via": "bare"})
    rows, ds, dropped, complete = analyse(trial, events, dt.date(2027, 2, 1))
    assert ds == [1.0, 1.0] and not dropped and complete, (ds, dropped, complete)
    assert [r["arm"] for r in rows] == ["on", "off", "off", "on"]
    assert all(r["adherent"] for r in rows)
    assert all(r["weakened_share"] == 0 for r in rows)
    weak = events + [{"kind": "edit", "at": "2027-01-05T10:00:10Z", "session": "s0", "prompt": 0,
                      "repo": "r", "class": "test", "delta": [0, -1, 0]}]
    rows_w, _, _, _ = analyse(trial, weak, dt.date(2027, 2, 1))
    assert abs(rows_w[0]["weakened_share"] - 1 / 3) < 1e-12, rows_w[0]
    assert rows_w[0]["rate_unweakened"] == 0.0
    new_file = events + [{"kind": "edit", "at": "2027-01-05T10:00:10Z", "session": "s0", "prompt": 0,
                          "repo": "r", "class": "test", "created": True, "delta": [1, 1, 1]}]
    assert analyse(trial, new_file, dt.date(2027, 2, 1))[0][0]["weakened_share"] == 0
    shell = events + [{"kind": "shell_edit", "at": "2027-01-12T11:00:00Z", "session": "x", "prompt": 9, "repo": "r"},
                      {"kind": "run", "at": "2027-01-12T11:00:30Z", "session": "x", "prompt": 9, "repo": "r",
                       "graded": "pass", "arm": "off", "via": "bare"}]
    rows_s = analyse(trial, shell, dt.date(2027, 2, 1))[0]
    assert rows_s[1]["rate"] == 1.0 and rows_s[1]["rate_with_shell"] == 0.75, rows_s[1]
    selftest_reading(trial)
    with tempfile.TemporaryFile("w+") as f:
        report(trial, events, dt.date(2027, 2, 1), out=f)
        f.seek(0)
        text = f.read()
    assert "Confirmatory reading" in text and "+1.000" in text, text
    # ON weeks that fail as often, but only by runs that were pinned to fail: the registered
    # difference is none, and the reading without such runs is all of it.
    meant = []
    for e in events:
        if e["kind"] == "run" and e["arm"] == "on":
            meant.append({**e, "graded": "fail", "via": "ana_run", "claim": "ab12cd"})
            e = {**e, "at": e["at"].replace(":30Z", ":40Z")}
        meant.append(e)
    meant.append({"kind": "run", "at": "2027-01-05T12:00:00Z", "session": "other", "prompt": 1, "repo": "r",
                  "graded": "pass", "arm": "on", "via": "ana_run", "claim": None})
    assert analyse(trial, meant, dt.date(2027, 2, 1), {"ab12cd"})[1] == [0.0, 0.0]
    for ids, told, last in (({"ab12cd"}, "decide 6 of the failing turns in ON weeks and 0 in OFF weeks (the claim is known "
                             "for 6 of 7", "leans towards the tool (exploratory): +1.000 over 2 pair(s)"),
                            (set(), "decide 0 of", "leans towards the tool (exploratory): +0.000 over 2 pair(s)"),
                            (None, "are not counted", None)):
        with tempfile.TemporaryFile("w+") as f:
            report(trial, meant, dt.date(2027, 2, 1), ids, out=f)
            f.seek(0)
            text = f.read()
        assert told in text and (last in text if last else "leans towards" not in text), (ids, text)
    line = json.loads(export_line(trial, events, dt.date(2027, 2, 1)))
    assert line["differences"] == [1.0, 1.0] and line["complete"], line
    assert not any(k in json.dumps(line) for k in ("s0", "2027-01")), line
    print("selftest: ok")


def selftest_reading(trial):
    """How a run's end is read. One edit-turn in week 1 (ON), then these runs after it."""
    def week_1(*runs, to_fail=()):
        events = [{"kind": "edit", "at": "2027-01-05T10:00:00Z", "session": "s", "prompt": 1, "repo": "r"}]
        for i, run in enumerate(runs):
            events.append({"kind": "run", "at": f"2027-01-05T10:{i + 1:02d}:00Z", "session": "s", "prompt": 1,
                           "repo": "r", "arm": "on", "runner": "pytest", "via": "bare",
                           "graded": "untrusted", "seen": "unknown", "seen_by": "none", **run})
        return analyse(trial, events, dt.date(2027, 1, 6), to_fail)[0][0]
    piped = lambda said, by="runner": {"seen": said, "seen_by": by}
    pinned = lambda said, by="runner": {**piped(said, by), "via": "ana_run", "graded": "not_graded"}
    unread = {}

    assert week_1(piped("fail"))["rate"] == 1.0 and week_1(pinned("pass"))["rate"] == 0.0
    # An exit status outranks a line anyone can print.
    assert week_1({"graded": "pass", **piped("fail")})["rate"] == 0.0
    # The first run that can be read decides, and the report can leave such turns out.
    late = week_1(unread, piped("fail"), piped("pass"))
    assert late["rate"] == 1.0 and late["rate_first_read"] is None and late["runs_per_turn"] == 3.0, late
    # An unread first run may be a failure that was being looked at: one reading says it was.
    assert late["rate_unread_failed"] == 1.0 and week_1()["rate_unread_failed"] is None
    hidden = week_1(unread, piped("pass"))
    assert (hidden["rate"], hidden["rate_unread_failed"]) == (0.0, 1.0), hidden
    assert week_1({"graded": "background"}, piped("pass"))["rate_unread_failed"] == 0.0
    assert week_1(piped("pass"), unread)["rate_unread_failed"] == 0.0
    # Never read is not the same as never run.
    blind, idle = week_1(unread, unread), week_1()
    assert (blind["rate"], blind["unread"], blind["no_later_run"]) == (None, 1, 0), blind
    assert (idle["rate"], idle["unread"], idle["no_later_run"]) == (None, 0, 1), idle
    # What only `ana run` said counts, and the exploratory reading does without it.
    told = week_1(pinned("fail", "ana"), piped("pass"))
    assert told["rate"] == 1.0 and told["rate_runner_only"] == 0.0, told
    # An `ana run` of a project's own script is a call of `ana`, and no test run.
    script = week_1({**pinned("fail", "ana"), "runner": "other"}, piped("pass"))
    assert script["rate"] == 0.0 and script["ana_runs"] == 1 and script["runs_per_turn"] == 1.0, script
    # A run that was pinned to fail counts as it ended. How many turns such runs decide is told, and
    # each turn is read once more by its first run that was not pinned to fail.
    def purpose(*runs):
        row = week_1(*runs, to_fail=("ab12cd",))
        return row["rate"], row["failed_on_purpose"], row["rate_not_on_purpose"]
    broken = {**pinned("fail"), "claim": "ab12cd"}
    assert purpose(broken, piped("pass")) == (1.0, 1, 0.0), purpose(broken, piped("pass"))
    assert purpose({**broken, "claim": "ab1"}, piped("fail")) == (1.0, 1, 1.0)  # an id can be typed short
    assert purpose(broken) == (1.0, 1, None)
    assert purpose({**broken, "claim": "ffffff"}, piped("pass")) == (1.0, 0, 1.0)
    assert purpose({**broken, "claim": None}, piped("pass")) == (1.0, 0, 1.0)
    assert purpose({**broken, "claim": ""}, piped("pass")) == (1.0, 0, 1.0)
    # One that passed after all is no failure to account for, nor is one that decides nothing.
    assert purpose({**pinned("pass"), "claim": "ab12cd"}) == (0.0, 0, None)
    assert purpose(piped("pass"), broken) == (0.0, 0, 0.0)
    assert purpose(piped("fail"), broken) == (1.0, 0, 1.0)
    # Every run line speaks for the arm that was in force, whatever the grader made of it.
    assert week_1({**piped("pass"), "arm": "off"})["adherent"] is False
    assert week_1(piped("pass"))["adherent"] is True

    def said(*runs):
        with tempfile.TemporaryFile("w+") as f:
            report_readable([week_1(*runs)], lambda *a: print(*a, file=f))
            f.seek(0)
            return f.read()
    assert "!! THE LOG CANNOT SAY HOW 2 OF 3 RUNS IN ON WEEKS ENDED" in said(unread, unread, piped("pass"))
    assert "!!" not in said(unread, piped("fail"), piped("pass"))
    # A log from before `seen` existed: every line is there and none has an outcome.
    old = {"seen": None, "seen_by": None}
    assert "no reading 2" in said(old, old) and "!!" in said(old, old)

    with tempfile.TemporaryDirectory() as d:
        ledger = os.path.join(d, "agent.json")
        assert pinned_to_fail(ledger) is None, "no ledger is not a ledger without such claims"
        with open(ledger, "w") as f:
            json.dump({"claims": [{"id": "a1", "check_fails": "pytest"}, {"id": "b2", "check": "pytest"}, {"id": "c3"}]}, f)
        assert pinned_to_fail(ledger) == {"a1"}


def main():
    home = os.environ.get("ANAMNESIS_HOME") or os.path.join(os.path.expanduser("~"), ".anamnesis")
    ap = argparse.ArgumentParser()
    ap.add_argument("--ledger", default=os.environ.get("ANAMNESIS_AGENT_DATA") or os.path.join(home, "agent.json"))
    ap.add_argument("--today", default=None, help="read as of this UTC date (default: today)")
    ap.add_argument("--selftest", action="store_true")
    ap.add_argument("--export", action="store_true", help="print the one shareable line (card D)")
    a = ap.parse_args()
    if a.selftest:
        selftest()
        return 0
    base = os.path.dirname(os.path.abspath(a.ledger))
    tpath = os.path.join(base, "trial.json")
    if not os.path.exists(tpath):
        print(f"no trial enrolled ({tpath} does not exist). `ana trial start` enrols one.")
        return 0
    today = dt.date.fromisoformat(a.today) if a.today else dt.datetime.now(dt.timezone.utc).date()
    trial, events = load_trial(tpath), read_lines(os.path.join(base, "outcomes.jsonl"))
    if a.export:
        print(export_line(trial, events, today))
    else:
        report(trial, events, today, pinned_to_fail(a.ledger))
    return 0


if __name__ == "__main__":
    sys.exit(main())
