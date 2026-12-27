# Data format

One JSON file. Greppable, diffable, git-friendly, and intelligible without this
program — a record of your own judgement should never be trapped in a format only
one tool can read.

```json
{
  "claims": [
    {
      "id": "3ef7f5",
      "statement": "Bitcoin closes above $200k at some point in 2026",
      "created_at": "2026-01-04T10:00:00Z",
      "resolve_by": "2026-12-31",
      "tags": ["markets", "crypto"],
      "forecasts": [
        { "at": "2026-01-04T10:00:00Z", "prob": 0.35, "because": "halving tailwind, macro headwind" },
        { "at": "2026-06-01T09:00:00Z", "prob": 0.20, "because": "rally fizzled" }
      ],
      "resolution": { "at": "2026-12-31T12:00:00Z", "outcome": "false", "note": "anchored on the bull case too long" }
    }
  ]
}
```

`outcome` is written `"true"` or `"false"`. When reading, `"yes"`/`"no"` in any case, a JSON
boolean and `1`/`0` are accepted too. The example above is loaded by the test suite
(`the_data_format_example_loads`), so it cannot drift from what the tool reads again.

A claim about a number has `"kind": "numeric"`; one without `kind` is `"binary"`. Its forecasts hold
`"interval": {"low": 3.0, "high": 9.0, "level": 0.8}` in place of `prob`, a range and how sure you are
that the number falls into it, and its resolution holds a `value` in place of the `outcome`.

A claim is a **palimpsest**: a revised forecast is *appended*, never overwritten, and a corrected
statement or tag leaves the old one in `amendments`. Writes are atomic (temp file + rename), so a crash
mid-save never corrupts the record. Beside `ledger.json` lie `ledger.json.bak`, the file as it was
before the last save, and `ledger.json.lock`, which is empty.

## Fields added since 0.3.0

All of them are `#[serde(default)]` and are not written when absent, so a ledger
written by an older version stays byte-identical through a load/save round trip.
That is guarded by `a_ledger_of_an_older_version_keeps_its_bytes` in
[`tests/hn_scenarios.rs`](../tests/hn_scenarios.rs), with one file that 0.3.0 wrote and one that
0.6.1 wrote in [`tests/fixtures/`](../tests/fixtures/).

| field | meaning |
|---|---|
| `check` | The exact command that settles the claim, pinned when it was logged: `cargo test`. Only compared, never executed; `ana run <id> -- <command>` runs the command it is given, and grades the claim only if it matches. Absent unless set. |
| `check_fails` | The same for a claim that the command will fail (`--fails`). It has a field of its own because a version before 0.7.0 would grade the claim backwards; so it finds no check and refuses. Where a claim has both, `check` holds. |
| `failed_tests` | `{names, more}`: what failed in the run that graded the claim, by the first three names its output gave, and how many there were beside them. Absent where nothing failed or nothing was named. |
| `void` | `{at, reason}` — the question was annulled. Kept in history, excluded from every score. A resolved claim cannot be voided. Every void counts, whenever it was made: past one in ten of the settled claims (due, resolved or voided), and at least three, the verdict is withheld. |
| `amendments` | `[{at, old_statement, new_statement, old_tags, new_tags}]` — corrections to wording or tags, pre-resolution only. Each names only what it changed. |
| `resolution.resolved_by` | `self` (default, not written), `auto` (graded from an observed fact, e.g. a test run's exit status) or `human` (graded by someone other than the forecaster; no command of this version writes it). |
| `stake` | how much the call matters; `1.0` by default and not written when default. |
| `horizon_days` | how many days after creation the claim becomes answerable when it has no `resolve_by`. Set at creation from the `kind:` tag (default 7; `tests-pass`/`tests-fail`/`bug-hypothesis`/`measurement` 1; `estimate`/`approach`/`compat`/`refactor` 3). Stored rather than computed at read time so the evidence order is auditable from the file and cannot shift when a default changes. Absent ⇒ the current default. |

## What is immutable

Probabilities and timestamps. `ana amend` can fix a typo in a statement or correct
its tags before the claim resolves; it cannot touch a forecast or a date. Forecasts
are appended, never overwritten — the claim is a palimpsest, and the whole point of
the instrument is that the record of what you believed cannot be quietly revised
once you know how it turned out.

## Ids

A claim's id is ASCII letters, digits, `.`, `_` and `-`, up to 64 characters. Generated ids are
six hex digits. A ledger holding any other id is refused at load, because every message the
tool prints names a claim by it. So is one with a number that cannot be scored: a probability
outside 0 to 1, a range whose `low` is above its `high`, or a `level` that is not between 0 and 1.

## Fields this version does not know

A claim logged from inside Claude Code also carries `origin`: `session` (the session id), `repo`
(the repository's folder name in lower case) and `client` (the Claude Code version string). It is there so the
agent's record can be read per session. Nothing renders it, and outside Claude Code it is not
written. If you share a ledger file, this travels with it.

A claim that `ana try` made has `unanswered` if its command ran without giving an answer: when that
was, last. The same line typed again that day is then taken for the same question.

A claim, or the file itself, may carry fields a newer version wrote. They are kept
through a load and a save and written back as they were, so an older `ana` no longer
erases them (it used to, silently). A field nested inside a forecast, a resolution or a
void is not kept. The file is written readable by its owner alone on Unix (0600).

## The threat model, stated plainly

This guards against **hindsight bias** — your own memory rewriting how sure you
were. It does **not** guard against someone editing their own JSON file. Nothing
here is cryptographically signed, and it is not trying to be: the ledger is yours,
on your disk, and if you want to lie to yourself you can always open it in an
editor. What the tool prevents is lying to yourself *by accident*, which is the
thing that actually happens.

The part that rests least on your word is `resolved_by: auto`: claims graded from a
command's exit status rather than from anyone's account of what happened. The grade is
not yours; the command was. A command that settles nothing (`true`, `echo`) is refused
by `--check`, but a test suite too narrow to fail still passes. The report shows what
fraction of your record those make up.
