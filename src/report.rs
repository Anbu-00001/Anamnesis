//! Rendering the calibration report — the moment the ledger stops being a diary
//! and becomes a mirror.
//!
//! The metrics are computed exactly once into a serializable [`ReportData`]; the
//! human ([`render`]) and machine ([`render_json`]) views are two renderings of
//! that single source of truth, so they can never silently disagree. Every
//! metric that can be undefined is an `Option<f64>` — which serialises to JSON
//! `null` rather than a `NaN` that serde_json would quietly turn into `null`
//! anyway (and could never read back).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::Serialize;

use chrono::NaiveDate;

use crate::model::Ledger;
use crate::scoring::{self, NumericSample, Sample};
use crate::untrusted;

const LANE_W: usize = 34;

/// Coerce a possibly-NaN/Infinite float to `Some(finite)` or `None`.
fn finite(x: f64) -> Option<f64> {
    x.is_finite().then_some(x)
}

// ─────────────────────────── computed data ──────────────────────────────────

/// One bin of the reliability diagram, machine-readable.
#[derive(Serialize, Clone, Debug)]
pub struct BinData {
    pub lo: f64,
    pub hi: f64,
    pub count: usize,
    /// Mean forecast in the bin; `None` when the bin is empty.
    pub mean_pred: Option<f64>,
    /// Observed frequency of "true" in the bin; `None` when empty.
    pub observed: Option<f64>,
}

/// Per-tag slice of the binary record.
#[derive(Serialize, Clone, Debug)]
pub struct TagStat {
    pub tag: String,
    pub n: usize,
    pub brier: Option<f64>,
    pub confidence_gap: Option<f64>,
    /// Confidence gap with accuracy shrunk toward the overall rate — the
    /// small-n-robust number to trust when `n` is tiny.
    pub confidence_gap_shrunk: Option<f64>,
    /// Anytime-valid calibration e-value *within this slice* — the multicalibration
    /// view: which kind of prediction is *really* miscalibrated, not just by luck.
    /// Valid at tiny subgroup `n` (it cannot false-alarm), unlike a raw worst-group
    /// gap. `None` for the by-tag rows, where it is not surfaced.
    pub eprocess: Option<f64>,
}

/// Summary of the claims whose probability you revised before they resolved.
#[derive(Serialize, Clone, Debug)]
pub struct MindChange {
    pub revised: usize,
    pub brier_first: f64,
    pub brier_last: f64,
    /// `brier_first − brier_last`; positive ⇒ your revisions moved toward truth.
    pub improvement: f64,
}

/// Numeric / interval-forecast summary.
#[derive(Serialize, Clone, Debug)]
pub struct NumericData {
    pub count: usize,
    pub mean_winkler: f64,
    /// Mean Winkler score as a multiple of each interval's own width — unitless,
    /// so a question measured in dollars cannot dominate one in milliseconds.
    /// `1.0` = every value landed inside.
    pub mean_winkler_ratio: Option<f64>,
    /// The median of the same quantity, which one disastrous miss cannot move.
    pub median_winkler_ratio: Option<f64>,
    /// Average nominal level of your intervals (e.g. 0.80 for 80% intervals).
    pub nominal_coverage: f64,
    /// Fraction of intervals that actually contained the outcome.
    pub empirical_coverage: f64,
    /// `empirical − nominal`; negative ⇒ your intervals are too narrow
    /// (overconfident), positive ⇒ too wide.
    pub coverage_gap: f64,
    pub mean_width: f64,
    /// Jeffreys-shrunk coverage `(k+½)/(n+1)` — the de-noised coverage point that
    /// keeps a 0-of-3 or 3-of-3 fluke from reading as 0% or 100%.
    pub coverage_shrunk: f64,
    /// Anytime-valid e-value on interval coverage (the same betting test as the
    /// binary side, fed `prob = nominal level`, `outcome = contained`): is the
    /// miscoverage real, or too few intervals to tell?
    pub coverage_eprocess: Option<f64>,
    /// Conformal width multiplier: multiply your interval half-widths by this to
    /// hit your nominal coverage (`>1` widen, `<1` sharpen). `None` below three
    /// usable intervals. Acted on only once `coverage_eprocess` finds real evidence.
    pub width_factor: Option<f64>,
}

/// Prior strength pulling the recalibration map toward the identity — high enough
/// that a handful of resolutions barely move it (you must *earn* a correction).
pub(crate) const RECAL_RIDGE: f64 = 1.5;
/// Minimum e-value (at least *suggestive* evidence) and sample count before a
/// correction is offered — never recalibrate on noise. Shared by the report and
/// the MCP `recalibrate` tool so the two can never disagree.
pub(crate) use scoring::{RECAL_MIN_E, RECAL_MIN_N};

/// The recalibration map for the resolved binary claims matching `tag` (in
/// resolution order), together with whether the e-process has **earned** applying
/// it — real evidence (`≥ RECAL_MIN_E`) over enough samples (`≥ RECAL_MIN_N`). The
/// fitted map is returned regardless; `earned` says whether to trust it. Defined
/// once here, next to the gate constants, so the report, the MCP `recalibrate`/
/// `decide` tools, and the CLI can never disagree about when a correction is real.
pub fn earned_recalibration(
    ledger: &Ledger,
    tag: Option<&str>,
    today: NaiveDate,
) -> (Option<scoring::Recalibration>, bool, usize, Option<f64>) {
    // The gate must consume exactly the sequence the report's headline test does,
    // in the same outcome-independent order, or `decide` and `report` will
    // disagree about whether the evidence exists.
    let evidence = crate::evidence::binary_evidence(&ledger.claims, today, tag);
    // The map itself is fitted on every graded claim: more data makes a better
    // correction, and it is the *gate*, not the fit, that guards validity.
    let all: Vec<Sample> = ledger
        .claims
        .iter()
        .filter(|c| tag.is_none_or(|t| c.tags.iter().any(|x| x == t)))
        .filter_map(|c| c.sample())
        .collect();
    let n = evidence.samples.len();
    let (recal, earned, e) = scoring::gate_recalibration_seq(&all, &evidence.steps, RECAL_RIDGE);
    (recal, earned, n, e)
}

/// Bootstrap settings for the Brier band — a fixed seed makes the report
/// reproducible run-to-run (a band that jittered every run would unsettle).
const BRIER_CI_RESAMPLES: usize = 2000;
const BRIER_CI_SEED: u64 = 0xA11A_5EED_C0FF_EE00;
/// EWMA half-life (in resolutions) for the "lately" Brier, and the minimum record
/// before a recency trend is worth showing at all.
const EWMA_HALF_LIFE: f64 = 5.0;
const TREND_MIN_N: usize = 10;
/// The standardized mean difference in boldness from which graded and ungraded calls count as
/// different (the conventional covariate-balance cutoff). It has to pass two standard errors of a
/// chance split as well, `2·sqrt(1/n + 1/m)`: of random splits of 200 calls and 20, two in three
/// pass 0.1.
const SELECTION_ASMD_FLAG: f64 = 0.1;
/// Draws and seed for the MCB noise floor. Fixed, so the floor never moves under
/// a user who simply re-runs the report.
const MCB_NULL_DRAWS: usize = 400;
const MCB_NULL_SEED: u64 = 0xA11C_E5EE_D000_0001;

/// Below this many graded calls, no calibration verdict is possible at all.
pub const VERDICT_MIN_N: usize = 20;
/// And below this many, the report never says "well calibrated" — absence of
/// evidence at n = 25 is not evidence of calibration.
pub const VERDICT_CONFIDENT_N: usize = 50;
/// The e-value at which miscalibration counts as demonstrated: `1/20 = α 0.05`
/// by Ville's inequality, at any stopping time.
pub const EVIDENCE_ALARM: f64 = 20.0;

/// How much of the record has to carry a `kind:` tag before a per-type breakdown
/// is worth showing.
///
/// A breakdown over a self-selected slice is the same defect as a calibration
/// computed on a self-selected sample. Measured on a real 426-claim agent ledger,
/// **363 of 422 binary claims carried no `kind:` tag at all** — the per-kind
/// table, the per-kind e-values and the hook's "worst type" line all keyed off a
/// field 86% of the data did not have, so the machinery was inert in practice and
/// a new user's first report showed the same emptiness. Below this bar the
/// section collapses to one line saying what is missing and how to fill it.
pub const KIND_MIN_COVERAGE: f64 = 0.5;

/// How many times its own noise floor the calibration error has to reach before
/// the report says anything about it in prose.
///
/// Note what the floor *is*: the **95th percentile** of the null, i.e. a ceiling
/// only 1 calibrated forecaster in 20 exceeds — not what a calibrated forecaster
/// typically scores: measured, the median calibrated ratio is `0.70-0.80` across
/// n = 100..1000, never `1.0`. Describing it as a normal value makes every ratio
/// read as less severe than it is, which matters most in the 1.0–1.5 band where
/// most real miscalibration sits between n = 200 and n = 1000.
///
/// The floor is a **95th percentile**, so `mcb > floor` is a fixed-n test at
/// α = 0.05: about one calibrated forecaster in twenty crosses it on any given
/// look, and a well-calibrated user running `ana report` weekly will cross it
/// within months with near certainty. That is the peeking problem again, in the
/// one instrument with no anytime-valid protection — so the crossing is not
/// treated as an event. The **ratio** is printed instead, because reporting the
/// size is MCB's entire job, and prose is reserved for ratios large enough that
/// repeated looking will not produce them.
///
/// Measured at n = 200, 400 runs each (`validation/ratio.py`):
///
/// | cut | calibrated | diffuse (≤13.5 pts) | sharp (25 pts) |
/// |---|---|---|---|
/// | ≥ 1.00 | 0.060 | 0.507 | 1.000 |
/// | ≥ 1.25 | 0.010 | 0.205 | 0.998 |
/// | ≥ 1.50 | 0.000 | 0.055 | 0.993 |
pub const MCB_RATIO_NOTABLE: f64 = 1.5;

/// A breakdown needs at least two groups to be a breakdown, and few enough that
/// the multiplicity correction leaves any power.
///
/// Every per-group e-value pays a factor of `K` in its alarm threshold, so a
/// grouping with `K = 66` — which is what `session:` produces on a real agent
/// ledger, at 100% coverage — buys a 66-fold penalty and an unreadable table.
/// `who:` sits at the other end with `K = 1`, which is not a breakdown at all.
/// Bounding `K` excludes both without a hand-maintained list of "bookkeeping"
/// namespaces, and the bound is a property of the correction rather than a taste.
pub const GROUP_MIN_K: usize = 2;
pub const GROUP_MAX_K: usize = 12;

/// The calibration error as a multiple of its own noise floor, when both exist.
/// One definition, so the report, the cat and the plain view cannot disagree
/// about how big the error is.
fn mcb_ratio(d: &ReportData) -> Option<f64> {
    match (d.mcb, d.mcb_null_q95) {
        (Some(m), Some(f)) if f > 0.0 => Some(m / f),
        _ => None,
    }
}

/// The group whose calls are off beyond doubt, the worst where there are several: its row, its
/// e-value and the way it leans. Searching K groups for the worst one is K tests, not one, so a row
/// has to clear `EVIDENCE_ALARM × K` (Ville plus a union bound); below that the table only
/// describes. Nothing under a withheld verdict. The reports and the hook all ask here.
pub fn worst_group(d: &ReportData) -> Option<(&TagStat, f64, &'static str)> {
    let threshold = d
        .kind_alarm_threshold
        .filter(|_| d.verdict != Verdict::Withheld)?;
    let (row, e) = d
        .by_kind
        .iter()
        .filter_map(|t| t.eprocess.map(|e| (t, e)))
        .filter(|&(_, e)| e >= threshold)
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    let way = match row.confidence_gap {
        Some(g) if g > 0.0 => "overconfident",
        Some(_) => "underconfident",
        None => "miscalibrated",
    };
    Some((row, e, way))
}

/// How the number ranges miss, and the e-value of that. Whether a range holds the value is a call at
/// the range's own level, so it is put to the same test as the yes/no calls. `None` where they catch
/// about as many values as they were meant to. Of honest records of 5 to 20 ranges six in ten miss by
/// more than five points, so without the e-value it says nothing.
fn ranges_off(num: &NumericData) -> Option<(&'static str, f64)> {
    let way = if num.coverage_gap < -AVERAGE_NEAR {
        "TOO NARROW"
    } else if num.coverage_gap > AVERAGE_NEAR {
        "too WIDE"
    } else {
        return None;
    };
    Some((way, num.coverage_eprocess.unwrap_or(0.0)))
}

/// What to say of the ranges after "Your number ranges", in the words that the evidence allows.
fn ranges_reading(num: &NumericData) -> String {
    match ranges_off(num) {
        None => "caught about as many values as they were meant to.".into(),
        Some((way, e)) if e >= EVIDENCE_ALARM && num.coverage_gap < 0.0 => {
            format!("are {way} — overconfident about numbers.")
        }
        Some((way, e)) if e >= EVIDENCE_ALARM => {
            format!("are {way} — you could afford to be sharper.")
        }
        Some((way, e)) if e >= RECAL_MIN_E => {
            format!("look {way}: there are signs of it, and no proof yet.")
        }
        Some((way, _)) => format!("look {way}, which is not shown to be more than luck."),
    }
}

/// What to multiply the width of the number ranges by, once there is evidence for it: the gate from
/// which the yes/no calls are corrected too, and only in the direction in which the ranges miss.
fn ranges_factor(num: &NumericData) -> Option<f64> {
    num.width_factor.filter(|m| {
        (m - 1.0).abs() > 0.10
            && (*m > 1.0) == (num.coverage_gap < 0.0)
            && num.coverage_eprocess.is_some_and(|e| e >= RECAL_MIN_E)
    })
}

/// The number ranges where they are proven off, and what to do about it. The verdict speaks of the
/// yes/no calls alone, so every page and the hook ask here before they say that nothing is off.
pub fn ranges_proven_off(d: &ReportData) -> Option<String> {
    let num = d.numeric.as_ref();
    let num = num.filter(|_| d.verdict != Verdict::Withheld)?;
    let (way, _) = ranges_off(num).filter(|r| r.1 >= EVIDENCE_ALARM)?;
    let resize = ranges_factor(num)
        .map(|m| format!(" Make them about {m:.2} times as wide."))
        .unwrap_or_default();
    Some(format!(
        "your number ranges are {way}: they caught {} of the values and should catch {}.{resize}",
        pct(num.empirical_coverage),
        pct(num.nominal_coverage)
    ))
}

/// Whether both averages hold: as often right as sure, and as many calls true as said. Of calls that
/// sort nothing the reports said "right on average" without looking.
pub fn right_on_average(d: &ReportData) -> bool {
    let near = |x: Option<f64>| x.is_some_and(|x| x.abs() <= AVERAGE_NEAR);
    near(d.confidence_gap) && near(d.directional_bias)
}

/// Signs of an error that prove nothing yet: an e-value at which `decide` begins to correct your
/// numbers, or an error well over its noise floor in a record of some size. The verdict stays at
/// "no miscalibration found"; what is said beside it may not be "nothing is off".
pub fn signs_short_of_proof(d: &ReportData) -> bool {
    d.verdict == Verdict::NoEvidenceOfMiscalibration
        && (d.eprocess.is_some_and(|e| e >= RECAL_MIN_E)
            || d.resolved_binary >= VERDICT_CONFIDENT_N
                && mcb_ratio(d).is_some_and(|r| r >= MCB_RATIO_NOTABLE))
}

/// How far a directional (yes/no) lean has to run before it is the headline
/// rather than a footnote.
const BIAS_DOMINATES: f64 = 0.1;
/// Below this, the confidence gap is too small to name a direction from — the
/// errors have cancelled, and the sign of what is left is noise.
const DIRECTION_MIN_GAP: f64 = 0.02;
/// Below this much discrimination, the forecasts do not order the outcomes at
/// all, and that fact outranks anything to be said about their level.
const DSC_UNINFORMATIVE: f64 = 1e-9;
/// How far an average may be off and still be said to match.
const AVERAGE_NEAR: f64 = 0.05;

/// The one calibration verdict.
///
/// Every shareable surface — the plain report and its cat, the badge SVG, the
/// HTML card, `--json`, the MCP `calibration` tool, the shell hooks, the `decide`
/// explanation — used to key off the **confidence gap**, and over- and
/// under-confidence cancel inside that single number. Measured consequence: a
/// ledger of 50 calls at 0.9 on coin flips plus 50 at 0.6 on sure things, whose
/// Brier skill is −0.520 and whose calibration error is the worst in the test
/// suite, produced a gap of −0.000000000000001 and was therefore announced as
/// `[DIALED IN] · well calibrated`, badged `Well calibrated`, and advised to
/// "keep doing what you're doing".
///
/// So the pass/fail decision is made **here, once**, from evidence (`mcb` against
/// its own noise floor, and the e-process) — never from the gap. The gap is
/// consulted only to name the *direction* of a failure already established.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Too few graded calls to say anything.
    InsufficientData,
    /// More than one in ten of the settled claims were voided (at least
    /// [`crate::evidence::VOID_WITHHOLD_MIN`] of them), whenever the voids were made, so
    /// no reading can be trusted.
    ///
    /// Every score leaves voided claims out, which means a ledger can be made to
    /// look as good as its owner likes by voiding the misses. The tool cannot tell
    /// a bad question noticed late from a bad answer disowned, so past this share it
    /// declines to read the record at all. See [`crate::evidence::VoidAccount`].
    Withheld,
    /// No miscalibration has been demonstrated. Not the same as "calibrated":
    /// the test can miss patterns, and small records hide a lot.
    NoEvidenceOfMiscalibration,
    /// The forecasts carry no information about which calls come true: after
    /// isotonic recalibration they all collapse to one value.
    ///
    /// This outranks any statement about over- or under-confidence, including a
    /// demonstrated one. A forecaster whose confidence does not sort the outcomes
    /// has a ranking problem, and shading every number up or down cannot fix it —
    /// it just produces a well-calibrated constant. Fix the ranking first.
    CalibratedButUninformative,
    /// Demonstrably too sure of yourself.
    Overconfident,
    /// Demonstrably not sure enough.
    Underconfident,
    /// Miscalibrated with a directional lean toward YES.
    BiasedYes,
    /// Miscalibrated with a directional lean toward NO.
    BiasedNo,
    /// Demonstrably miscalibrated, with the errors running **both** ways at once
    /// — too sure at the top of the range and not sure enough at the bottom, or
    /// the reverse — so there is no single direction to shade toward.
    ///
    /// This state exists because of a measurement. The 50-coin-flips-at-0.9 plus
    /// 50-sure-things-at-0.6 ledger has a confidence gap of about −1e-15: naming
    /// a direction from it is naming the sign of floating-point noise, and the
    /// answer it happened to give ("underconfident") would have sent the reader
    /// to raise the very 0.9s that were the problem.
    MiscalibratedBothWays,
}

impl Verdict {
    /// Whether miscalibration has actually been demonstrated.
    pub fn is_miscalibrated(self) -> bool {
        matches!(
            self,
            Verdict::Overconfident
                | Verdict::Underconfident
                | Verdict::BiasedYes
                | Verdict::BiasedNo
                | Verdict::MiscalibratedBothWays
        )
    }

    /// A stable machine-readable slug, used by the hooks and the badge.
    pub fn slug(self) -> &'static str {
        match self {
            Verdict::InsufficientData => "insufficient_data",
            Verdict::Withheld => "withheld",
            Verdict::NoEvidenceOfMiscalibration => "no_evidence_of_miscalibration",
            Verdict::CalibratedButUninformative => "calibrated_but_uninformative",
            Verdict::Overconfident => "overconfident",
            Verdict::Underconfident => "underconfident",
            Verdict::BiasedYes => "biased_yes",
            Verdict::BiasedNo => "biased_no",
            Verdict::MiscalibratedBothWays => "miscalibrated_both_ways",
        }
    }

    /// The short label for the badge and the card.
    ///
    /// **Never the words "well calibrated."** Absence of evidence is not evidence
    /// of calibration, and the two instruments this report runs have opposite
    /// blind spots: the e-process is strong on sharp patterns and weak on gentle
    /// shrinkage toward 0.5, while MCB-against-its-floor measures the *size* of an
    /// error but cannot establish that it is real. Measured: a forecaster 11
    /// points overconfident at n = 160 had MCB 0.022 against a 0.011 floor — twice
    /// the noise — while the e-process sat at 16.5, under the alarm. That ledger
    /// was labelled "WELL CALIBRATED" on every surface until this was removed.
    pub fn label(self) -> &'static str {
        match self {
            Verdict::InsufficientData => "not enough data",
            Verdict::Withheld => "withheld",
            Verdict::NoEvidenceOfMiscalibration => "no miscalibration found",
            Verdict::CalibratedButUninformative => "uninformative",
            Verdict::Overconfident => "overconfident",
            Verdict::Underconfident => "underconfident",
            Verdict::BiasedYes => "leans yes",
            Verdict::BiasedNo => "leans no",
            Verdict::MiscalibratedBothWays => "miscalibrated",
        }
    }
}

/// The pseudo-namespace for bare tags — ones with no `prefix:`. A human ledger
/// tags `markets` and `tech`; an agent ledger tags `kind:tests-pass`. Both answer
/// "where in my record am I wrong", so both can drive the same breakdown.
pub const TOPIC_NS: &str = "topic";

/// The group keys a claim contributes under namespace `ns`.
///
/// The one definition of "which groups is this claim in". The descriptive
/// by-domain table and the tested breakdown both read it; they used to carry
/// separate copies of the bare-tag rule, which is how the same rows came to be
/// printed twice under two headings.
fn group_keys<'a>(c: &'a crate::model::Claim, ns: &'a str) -> impl Iterator<Item = &'a str> {
    c.tags.iter().filter_map(move |t| {
        if ns == TOPIC_NS {
            (!t.contains(':')).then_some(t.as_str())
        } else {
            t.strip_prefix(ns).and_then(|r| r.strip_prefix(':'))
        }
    })
}

/// A grouping, materialised once: its namespace, how much of the record it
/// covers, and the groups themselves, each holding its samples in evidence order
/// so a per-group e-value carries the same guarantee as the headline one.
///
/// The table, `K`, the multiplicity-corrected alarm and the hook's "worst group"
/// all read this one value. `K` is `groups.len()` and has no other definition, so
/// the correction and the display cannot come from two different groupings.
#[derive(Clone, Debug)]
struct Grouping {
    ns: String,
    coverage: f64,
    groups: BTreeMap<String, Vec<Sample>>,
    /// The partition this grouping induces on the graded claims, with the labels
    /// thrown away: each group as the sorted indices of its claims, and the groups
    /// sorted. Two namespaces that tag the same claims together have the same
    /// signature, whatever they call their groups.
    signature: Vec<Vec<usize>>,
}

impl Grouping {
    fn k(&self) -> usize {
        self.groups.len()
    }

    fn usable(&self) -> bool {
        self.coverage >= KIND_MIN_COVERAGE && (GROUP_MIN_K..=GROUP_MAX_K).contains(&self.k())
    }
}

/// Materialise the grouping namespace `ns` induces on `graded`, which must already
/// be in evidence order. `None` when no graded claim carries a tag in `ns`.
fn materialise(graded: &[&crate::model::Claim], ns: &str) -> Option<Grouping> {
    let mut groups: BTreeMap<String, Vec<Sample>> = BTreeMap::new();
    let mut members: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut covered = 0usize;
    for (i, c) in graded.iter().enumerate() {
        let Some(s) = c.evidence_sample() else {
            continue;
        };
        let mut any = false;
        for key in group_keys(c, ns) {
            any = true;
            groups.entry(key.to_string()).or_default().push(s);
            members.entry(key.to_string()).or_default().push(i);
        }
        covered += usize::from(any);
    }
    if groups.is_empty() {
        return None;
    }
    let mut signature: Vec<Vec<usize>> = members.into_values().collect();
    for m in &mut signature {
        m.sort_unstable();
        m.dedup();
    }
    signature.sort();
    Some(Grouping {
        ns: ns.to_string(),
        coverage: covered as f64 / graded.len() as f64,
        groups,
        signature,
    })
}

/// What the selector decided, and enough about the best candidate for a
/// collapsed section to say which bar it missed.
#[derive(Clone, Debug, Default)]
struct GroupingChoice {
    chosen: Option<Grouping>,
    /// Coverage and `K` of the chosen grouping, or of the best rejected one.
    coverage: f64,
    k: usize,
    /// The bare-tag partition over the same claims. When it equals the chosen
    /// partition, the descriptive by-domain table would repeat the breakdown.
    topic_signature: Option<Vec<Vec<usize>>>,
}

/// Which grouping this ledger can actually support.
///
/// `kind:` is preferred because it is the namespace the agent workflow writes and
/// the one the docs teach. When it is not there — measured on a real 426-claim
/// ledger, **363 of 422** binary claims carried no `kind:` tag — the breakdown
/// falls back to whichever namespace the ledger *does* populate, rather than
/// advertising a section it cannot fill.
///
/// Selection rule, in full:
///
/// 0. Candidates that induce the **same partition** of the record are one
///    candidate, represented by the first in preference order (`kind` first, then
///    namespace name ascending). `kind:alpha` alongside a bare `alpha` on every
///    claim is one grouping, not two; so are `area:` and `team:` when they always
///    agree. Duplicates have identical coverage and `K`, so this changes no
///    decision — it guarantees there is exactly one grouping to report, and one `K`.
/// 1. `kind:` when it meets both bars.
/// 2. Otherwise, among candidates meeting both bars, **highest coverage wins;
///    ties are broken by namespace name, ascending**.
/// 3. Otherwise nothing is selected and the section collapses, naming which bar
///    the best candidate missed.
///
/// The bars are coverage ≥ [`KIND_MIN_COVERAGE`] and
/// [`GROUP_MIN_K`] ≤ K ≤ [`GROUP_MAX_K`].
///
/// Selection depends on tagging behaviour, never on outcomes, so the evidence
/// ordering and its guarantee are untouched. It is spelled out and deterministic
/// so that no one has to wonder whether the grouping showing the best result is
/// the one that got picked.
fn pick_grouping(
    claims: &[crate::model::Claim],
    today: NaiveDate,
    tag: Option<&str>,
) -> GroupingChoice {
    let graded = crate::evidence::binary_evidence_claims(claims, today, tag);
    if graded.is_empty() {
        return GroupingChoice::default();
    }

    // Every namespace present, bare tags included, in the preference order the
    // rule fixes before any result is looked at: `kind` first, then by name.
    let mut namespaces: Vec<String> = graded
        .iter()
        .flat_map(|c| c.tags.iter())
        .map(|t| match t.split_once(':') {
            Some((ns, _)) => ns.to_string(),
            None => TOPIC_NS.to_string(),
        })
        .collect();
    namespaces.sort_by(|a, b| {
        (a.as_str() != "kind")
            .cmp(&(b.as_str() != "kind"))
            .then(a.cmp(b))
    });
    namespaces.dedup();

    // One representative per induced partition: the first in preference order.
    let mut candidates: Vec<Grouping> = Vec::new();
    let mut topic_signature = None;
    for ns in &namespaces {
        let Some(g) = materialise(&graded, ns) else {
            continue;
        };
        if ns.as_str() == TOPIC_NS {
            topic_signature = Some(g.signature.clone());
        }
        if candidates.iter().all(|c| c.signature != g.signature) {
            candidates.push(g);
        }
    }

    // Ranking by coverage, then name, serves both rule 2 and the collapsed
    // section's "best candidate".
    let mut ranked: Vec<&Grouping> = candidates.iter().collect();
    ranked.sort_by(|a, b| b.coverage.total_cmp(&a.coverage).then(a.ns.cmp(&b.ns)));

    let chosen = candidates
        .iter()
        .find(|g| g.ns == "kind" && g.usable())
        .or_else(|| ranked.iter().copied().find(|g| g.usable()))
        .cloned();

    match (chosen, ranked.first()) {
        (Some(g), _) => GroupingChoice {
            coverage: g.coverage,
            k: g.k(),
            chosen: Some(g),
            topic_signature,
        },
        (None, Some(best)) => GroupingChoice {
            chosen: None,
            coverage: best.coverage,
            k: best.k(),
            topic_signature,
        },
        (None, None) => GroupingChoice {
            topic_signature,
            ..GroupingChoice::default()
        },
    }
}

/// Decide the verdict from evidence alone.
///
/// Inputs: `n` graded calls, the CORP miscalibration and its noise floor, the
/// discrimination (`None` where a lack of it would say nothing), the e-value, and — for
/// *direction only* — the confidence gap and directional bias.
#[allow(clippy::too_many_arguments)]
pub fn verdict_from(
    n: usize,
    mcb: Option<f64>,
    mcb_floor: Option<f64>,
    dsc: Option<f64>,
    eprocess: Option<f64>,
    confidence_gap: Option<f64>,
    directional_bias: Option<f64>,
    distinct_forecasts: usize,
    voids_withhold: bool,
) -> Verdict {
    // Before anything else, the number of calls included: the numbers below are computed
    // from a record the owner may have edited. Voiding the misses of a new ledger, whose
    // claims are not due yet, used to read "not enough data" over a Brier of 0.010.
    if voids_withhold {
        return Verdict::Withheld;
    }
    if n < VERDICT_MIN_N {
        return Verdict::InsufficientData;
    }

    // Ranking outranks calibration, whenever the forecasts sort nothing.
    //
    // On the 90%-coin-flips-plus-60%-sure-things ledger, DSC is exactly 0.0000:
    // the isotonic fit collapses every forecast to one value because higher
    // stated confidence went with a LOWER hit rate. The honest statement there is
    // not about confidence levels at all — it is that the ordering carries no
    // information, and advice about shading numbers up or down is premature. Fix
    // the ranking first; calibrating an uninformative forecast just produces a
    // well-calibrated constant.
    //
    // The guard on `distinct_forecasts` matters: with a single forecast value
    // DSC is zero by construction, because there is nothing to rank. Telling
    // someone who said 0.9 to everything and was right a third of the time to
    // "fix the ranking" would be useless — the finding there really is the level.
    if distinct_forecasts >= 2 && dsc.is_some_and(|d| d.abs() < DSC_UNINFORMATIVE) {
        return Verdict::CalibratedButUninformative;
    }

    if eprocess.is_some_and(|e| e >= EVIDENCE_ALARM) {
        // Real miscalibration, whatever its size: the evidence test alone says what is real. It
        // took an error over its noise floor as well, and a steady lean of five points spread over
        // eleven levels stays under that floor at an e-value past 1,000. Now, and only now, look
        // at the direction.
        let bias = directional_bias.unwrap_or(0.0);
        // Where every call goes one way the two are one number, up to the last bit of a sum.
        let over_the_gap = bias.abs() - confidence_gap.map_or(0.0, f64::abs) > 1e-9;
        if bias.abs() >= BIAS_DOMINATES && over_the_gap {
            return if bias > 0.0 {
                Verdict::BiasedYes
            } else {
                Verdict::BiasedNo
            };
        }
        // A direction is only worth naming when there is one. Below this, the
        // over- and under-confident halves have cancelled and the sign of the
        // remainder is noise.
        let gap = confidence_gap.unwrap_or(0.0);
        if gap.abs() < DIRECTION_MIN_GAP {
            return Verdict::MiscalibratedBothWays;
        }
        return if gap > 0.0 {
            Verdict::Overconfident
        } else {
            Verdict::Underconfident
        };
    }

    // Nothing demonstrated, and the forecasts sort nothing: the textbook
    // calibrated-but-useless case, saying 0.5 to everything on a fair coin. It
    // reaches here rather than the check above because with a single forecast
    // value there was never anything to rank.
    //
    // Not when the level is visibly off, though: 50 calls at 0.9 that came true 80% of
    // the time also sort nothing (one value), and were told "right on average" with the
    // calibration error at 1.56x its floor. That is the level, not the ranking.
    let level_off =
        matches!((mcb, mcb_floor), (Some(m), Some(f)) if f > 0.0 && m / f >= MCB_RATIO_NOTABLE);
    if !level_off && dsc.is_some_and(|d| d.abs() < DSC_UNINFORMATIVE) {
        return Verdict::CalibratedButUninformative;
    }
    Verdict::NoEvidenceOfMiscalibration
}

/// A learned recalibration map, machine-readable: `p ↦ σ(a + b·logit p)` plus a
/// few worked corrections for the human view.
#[derive(Serialize, Clone, Debug)]
pub struct RecalData {
    /// Log-odds bias (`≠ 0` ⇒ over/under-confident on average).
    pub a: f64,
    /// Slope (`< 1` ⇒ too extreme, `> 1` ⇒ too timid).
    pub b: f64,
    pub n: usize,
    /// `(stated, recalibrated)` pairs — what your stated confidences *should* be.
    pub examples: Vec<(f64, f64)>,
}

/// Resolution-discipline / selection-bias diagnostic: is the calibration above
/// computed on a fair sample of your calls, or a self-selected one? Every metric
/// rests only on *resolved* claims; if resolution is non-random (you grade your wins
/// and let your misses rot), the numbers flatter you. This is the honesty check.
#[derive(Serialize, Clone, Debug)]
pub struct ResolutionDiscipline {
    /// Resolved / (resolved + open) across all matching claims. Low ⇒ the report
    /// rests on a self-selected subset.
    pub resolution_rate: f64,
    pub resolved: usize,
    pub open: usize,
    /// Open claims whose due date is over (their `resolve_by`, or the horizon of a claim
    /// that gave none: `evidence::came_due`, as the Stop hook counts them) — rotting in
    /// the drawer rather than legitimately pending.
    pub overdue: usize,
    /// Mean boldness of resolved vs. still-open binary forecasts — the confidence
    /// profile of what you graded vs. what you didn't. `None` when a side is empty.
    pub resolved_boldness: Option<f64>,
    pub open_boldness: Option<f64>,
    /// Resolutions that were graded from an observed fact rather than the
    /// forecaster's own word — a test run's exit status, say. "Why trust a
    /// self-graded ledger?" is the first fair objection, and this is the part of
    /// the answer that is a number.
    pub auto_graded: usize,
    /// Of `auto_graded`, those pinned with `--check` when they were logged, so the
    /// command was fixed before the outcome. The rest were graded by whichever plain
    /// test run the hook saw next.
    pub auto_pinned: usize,
    /// Standardized gap (ASMD) between those two boldness profiles — the
    /// missing-not-at-random diagnostic, an effect size. `None` below two per side.
    pub boldness_asmd: Option<f64>,
    /// Whether that gap is worth telling: above 0.1, and above what a chance split of so many calls
    /// shows ([`SELECTION_ASMD_FLAG`]).
    pub boldness_differs: bool,
}

/// Selective-prediction summary: how your error falls when you act only on your
/// most-confident calls.
#[derive(Serialize, Clone, Debug)]
pub struct SelectiveData {
    /// Directional error acting on every call.
    pub risk_full: f64,
    /// Directional error acting only on your most-confident half.
    pub risk_half: f64,
    /// Area under the risk–coverage curve (lower ⇒ confidence ranks reliably).
    pub aurcc: f64,
}

/// What failed most often in the runs that settled claims as FALSE. The names are safe to print
/// ([`untrusted::line`]): this data also reaches a model through the MCP `calibration` tool.
#[derive(Serialize, Clone, Debug)]
pub struct FailedMost {
    /// How many such runs named what failed.
    pub runs: usize,
    /// Whether one of them named more than are kept of a run, so that a name may be missing here.
    pub cut: bool,
    /// The names in [`FAILED_OFTEN`] of them or more, the most frequent first, three at the most.
    pub tests: Vec<FailedOften>,
}

#[derive(Serialize, Clone, Debug)]
pub struct FailedOften {
    pub name: String,
    pub project: String,
    pub runs: usize,
}

/// In how many failed runs a name has to stand to be told. Twice is a failure and the first try at
/// mending it.
pub const FAILED_OFTEN: usize = 3;

fn failed_most(graded: &[&crate::model::Claim]) -> Option<FailedMost> {
    let (mut runs, mut cut) = (0, false);
    let mut in_runs = std::collections::BTreeMap::new();
    for c in graded {
        // Not one that was to fail: its claim is TRUE, and nothing went wrong.
        let missed = c.outcome().is_some_and(|o| !o.happened());
        let Some(failed) = c.failed_tests.as_ref().filter(|_| missed) else {
            continue;
        };
        runs += 1;
        cut |= failed.more > 0;
        let project = c.tags.iter().find_map(|t| t.strip_prefix("project:"));
        let project = untrusted::tag(project.unwrap_or_default());
        let names: std::collections::BTreeSet<_> = failed.names.iter().collect();
        for name in names {
            let name = untrusted::line(name, untrusted::MAX_LINE);
            *in_runs.entry((name, project.clone())).or_insert(0) += 1;
        }
    }
    let mut tests: Vec<FailedOften> = in_runs
        .into_iter()
        .filter(|(_, runs)| *runs >= FAILED_OFTEN)
        .map(|((name, project), runs)| FailedOften {
            name,
            project,
            runs,
        })
        .collect();
    tests.sort_by_key(|t| std::cmp::Reverse(t.runs));
    tests.truncate(3);
    (!tests.is_empty()).then_some(FailedMost { runs, cut, tests })
}

/// One graded call, listed while there are too few for a verdict: a new user's first
/// result. The id, never the statement: this data also reaches a model through the MCP
/// `calibration` tool, and ledger text goes out only through `untrusted::line`.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct GradedCall {
    pub id: String,
    pub prob: f64,
    pub came_true: bool,
    pub brier: f64,
}

/// How many graded calls the day-one list shows.
pub const SO_FAR_MAX: usize = 8;

/// The whole report as data — serialisable, and the single input to both views.
#[derive(Serialize, Clone, Debug)]
pub struct ReportData {
    pub tag: Option<String>,
    /// Resolved claims of **every** kind. Header arithmetic uses this, so that
    /// `resolved + open == total` actually holds: the header used to print a
    /// binary-only "resolved" beside an all-kinds "open", which is how the demo
    /// ledger came to announce `35 resolved · 6 open` for 50 claims.
    pub resolved: usize,
    /// Resolved binary claims — the `n` behind every probability metric.
    pub resolved_binary: usize,
    /// Resolved numeric (interval) claims — the `n` behind the interval metrics.
    pub resolved_numeric: usize,
    /// Open claims of every kind.
    pub open: usize,
    /// Every matching claim, resolved or not. Always `resolved + open`.
    pub total: usize,
    pub first_recorded: Option<String>,
    pub last_recorded: Option<String>,
    pub brier: Option<f64>,
    pub log_score: Option<f64>,
    pub brier_skill: Option<f64>,
    pub base_rate: Option<f64>,
    /// 95% Wilson interval on the base rate — how firmly this many resolutions
    /// pin the rate down (a wide interval means too few samples to trust).
    pub base_rate_ci: Option<(f64, f64)>,
    pub reliability: Option<f64>,
    pub resolution: Option<f64>,
    pub uncertainty: Option<f64>,
    pub auc: Option<f64>,
    pub confidence_gap: Option<f64>,
    pub mean_confidence: Option<f64>,
    pub accuracy: Option<f64>,
    pub directional_bias: Option<f64>,
    pub calibration: Vec<BinData>,
    pub by_tag: Vec<TagStat>,
    /// True when `by_tag` was emptied because the chosen breakdown induces the
    /// same partition of the record, so there is one table rather than the same
    /// rows twice under two headings.
    pub by_tag_merged_into_group: bool,
    /// Per-`kind:` breakdown — calibration by *type* of prediction
    /// (estimate / tests-pass / bug-hypothesis …): the agent-facing view.
    pub by_kind: Vec<TagStat>,
    /// Which tag namespace the breakdown is grouped by — `"kind"` when that covers
    /// the record, else the best-covered namespace, `"topic"` for bare tags.
    /// `None` when nothing reaches [`KIND_MIN_COVERAGE`] and the section collapses.
    pub group_by: Option<String>,
    /// Fraction of graded binary calls carrying a tag in the chosen namespace (or
    /// the best candidate's coverage when none qualified). The breakdown is
    /// suppressed below [`KIND_MIN_COVERAGE`] rather than describing a
    /// self-selected slice as if it were the record.
    pub group_coverage: f64,
    /// `K`, the number of groups. It sets the multiplicity-corrected alarm in
    /// [`Self::kind_alarm_threshold`], so it is reported rather than implied — a
    /// threshold nobody can see is a threshold nobody can check.
    pub group_k: usize,
    pub mind_changing: Option<MindChange>,
    pub numeric: Option<NumericData>,
    /// Anytime-valid calibration e-value — evidence that you are *mis*calibrated,
    /// valid no matter how often you check it. `≥ 20` ⇒ significant at α = 0.05.
    pub eprocess: Option<f64>,
    /// The e→p calibrated, optional-stopping-valid p-value (`1/eprocess`).
    pub eprocess_pvalue: Option<f64>,
    /// The learned correction to apply to your stated probabilities.
    pub recalibration: Option<RecalData>,
    /// Bootstrap percentile band on the Brier score — how far luck alone could
    /// move it. `None` for fewer than two resolutions.
    pub brier_ci: Option<(f64, f64)>,
    /// Recency-weighted (EWMA) Brier — "how am I doing *lately*", read against
    /// `brier`. Descriptive trend, not a significance test.
    pub recent_brier: Option<f64>,
    /// Distinct forecast probabilities used — a coarse vocabulary caps resolution.
    pub distinct_forecasts: usize,
    /// Selective-prediction summary — error among your surest calls vs all.
    pub selective: Option<SelectiveData>,
    /// Stake-weighted Brier — present only when stakes vary; compare with `brier`
    /// to see whether you are worse on the calls that actually matter.
    pub weighted_brier: Option<f64>,
    /// Resolution-discipline / selection-bias check — whether the metrics above rest
    /// on a fair sample of your calls or a self-selected one.
    pub resolution_discipline: Option<ResolutionDiscipline>,

    // ── P0-2: which forecast the headline score is computed on ──────────────
    /// Always `"first"`. The graded forecast is the one made *before* the answer
    /// was known; see [`crate::model::Claim::sample_final`] for why.
    pub score_basis: &'static str,
    /// The headline Brier, on first forecasts. Equal to `brier`.
    pub brier_first: Option<f64>,
    /// Brier on the final forecast — shown for comparison, never graded.
    pub brier_final: Option<f64>,
    /// Brier weighted by how long each forecast stood. Secondary metric.
    pub brier_time_avg: Option<f64>,
    /// Resolved claims carrying a forecast made too close to the answer to grade.
    pub late_updates: usize,

    // ── P0-4: the CORP decomposition ────────────────────────────────────────
    /// Miscalibration (CORP). Replaces `reliability` as the calibration number.
    pub mcb: Option<f64>,
    /// Discrimination (CORP). `0` ⇒ your confidence says nothing about which
    /// calls come true.
    pub dsc: Option<f64>,
    /// Uncertainty (CORP) — identical in meaning to `uncertainty`.
    pub unc: Option<f64>,
    /// The 95th percentile of `mcb` for a *calibrated* forecaster making exactly
    /// these calls: the noise floor below which `mcb` means nothing.
    pub mcb_null_q95: Option<f64>,

    // ── P0-3: what the evidence test actually consumed ──────────────────────
    /// Claims in the evidence sequence (due, graded, in deadline order).
    pub evidence_n: usize,
    /// Id of the first overdue, ungraded claim — the evidence pauses there.
    pub evidence_oldest_gap: Option<String>,
    /// Id of the first claim whose due date has passed and which is still
    /// How much wealth the ungraded backlog is costing, as a natural-log factor
    /// on the e-value. Gaps only ever shrink it, so this is a price, not a risk.
    pub evidence_gap_cost_log: Option<f64>,
    /// Whether the blocking claim has no `--by` date, in which case adding one is
    /// the other way to unblock the sequence.
    pub evidence_gap_without_deadline: bool,
    /// How many due claims are ungraded in total, not just the first. Reported
    /// beside `evidence_n` so "22 of 301" reads as a backlog with an exit rather
    /// than as a broken metric.
    pub evidence_ungraded_due: usize,
    /// Resolved claims not yet due, so not yet in the test: (count, first, last due date).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence_pending: Option<(usize, NaiveDate, NaiveDate)>,
    /// Claims voided *after* they had already resolved — outcomes deleted from
    /// the record after being seen. They stay in the evidence sequence; this
    /// count exists so the edit is never silent.
    pub voided_after_resolution: usize,
    /// Every void in scope, and how many came after the claim was due or had
    /// resolved. Past one late void in ten, the verdict is withheld.
    pub voids: crate::evidence::VoidAccount,
    /// `ln` of the e-value, for comparing magnitudes past the display cap.
    pub eprocess_log: Option<f64>,
    /// The e-value a single per-kind subgroup must clear, after the union-bound
    /// correction for having searched `K` subgroups.
    pub kind_alarm_threshold: Option<f64>,

    // ── P0-5: the one verdict every surface must agree with ─────────────────
    /// The single calibration verdict. Every surface — text, cat, badge, card,
    /// JSON, hooks, `decide` — derives its wording from this and nothing else.
    pub verdict: Verdict,
    /// Under "no miscalibration found" only: the share of simulated forecasters with
    /// these forecasts, but [`SENSITIVITY_SHRINK`] too extreme, that the test would flag.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitivity: Option<f64>,
    /// Graded calls said at [`EASY_P`] or more (or its mirror), and the Brier of the rest
    /// when at least [`CONTESTED_MIN_N`] remain. A record padded with sure things scores
    /// well and says little: 40 trivially true calls at 0.97 drew "100/100".
    pub easy_calls: usize,
    /// The latest graded binary calls, newest first, while there are fewer than
    /// `VERDICT_MIN_N`; empty after that, when the verdict speaks for them.
    pub so_far: Vec<GradedCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brier_contested: Option<f64>,
    /// What failed most often, where anything failed often.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_most: Option<FailedMost>,
}

/// A forecast this sure is close to a free point: [`ReportData::easy_calls`].
pub const EASY_P: f64 = 0.95;
/// Fewest contested calls worth scoring on their own.
pub const CONTESTED_MIN_N: usize = 5;
/// From this share of easy calls up, the report says so.
pub const EASY_SHARE_NOTE: f64 = 0.3;

/// The error the sensitivity line is about: numbers 30% further from 50/50 than the truth.
pub const SENSITIVITY_SHRINK: f64 = 0.3;

/// The friendliest cat needs a test that would have caught an error of
/// [`SENSITIVITY_SHRINK`] at least this often.
pub const DIALED_MIN_SENSITIVITY: f64 = 0.8;

impl ReportData {
    /// Compute every metric once, for the binary and numeric claims that match
    /// the optional tag filter. `today` anchors the overdue check (real wall-clock
    /// in the CLI; a fixed date in tests).
    pub fn compute(
        ledger: &Ledger,
        tag_filter: Option<&str>,
        bins: usize,
        today: NaiveDate,
    ) -> ReportData {
        let tag_filter = tag_filter.map(|t| t.to_lowercase());
        let matches_tag = |c: &&crate::model::Claim| match &tag_filter {
            Some(t) => c.tags.iter().any(|x| x == t),
            None => true,
        };

        // Voided claims are excluded everywhere: from the scores, from the counts,
        // and from the resolution-discipline check. They stay in the ledger.
        let resolved_claims: Vec<&crate::model::Claim> = ledger
            .claims
            .iter()
            .filter(|c| c.is_resolved() && !c.is_void())
            .filter(matches_tag)
            .collect();
        let samples: Vec<Sample> = resolved_claims.iter().filter_map(|c| c.sample()).collect();
        let so_far: Vec<GradedCall> = if samples.len() < VERDICT_MIN_N {
            let mut graded: Vec<(&crate::model::Claim, Sample)> = resolved_claims
                .iter()
                .filter_map(|c| c.sample().map(|s| (*c, s)))
                .collect();
            graded.sort_by_key(|(c, _)| std::cmp::Reverse(c.resolution.as_ref().map(|r| r.at)));
            graded
                .into_iter()
                .take(SO_FAR_MAX)
                .map(|(c, s)| GradedCall {
                    id: c.id.clone(),
                    prob: s.prob,
                    came_true: s.outcome > 0.5,
                    brier: (s.prob - s.outcome).powi(2),
                })
                .collect()
        } else {
            Vec::new()
        };
        let is_easy = |s: &Sample| s.prob >= EASY_P || s.prob <= 1.0 - EASY_P;
        let easy_calls = samples.iter().filter(|s| is_easy(s)).count();
        let contested: Vec<Sample> = samples.iter().filter(|s| !is_easy(s)).cloned().collect();
        let brier_contested = (contested.len() >= CONTESTED_MIN_N)
            .then(|| scoring::brier(&contested))
            .flatten();
        let numeric_samples: Vec<NumericSample> = resolved_claims
            .iter()
            .filter_map(|c| c.numeric_sample())
            .collect();
        let open_claims: Vec<&crate::model::Claim> = ledger
            .claims
            .iter()
            .filter(|c| c.is_open() && !c.is_void())
            .filter(matches_tag)
            .collect();
        let open = open_claims.len();

        let (first_recorded, last_recorded) = {
            let dates: Vec<_> = resolved_claims
                .iter()
                .map(|c| c.created_at.date_naive())
                .collect();
            (
                dates.iter().min().map(|d| d.to_string()),
                dates.iter().max().map(|d| d.to_string()),
            )
        };

        // The evidence sequence: ordered by resolve-by date, which is fixed when
        // the claim is created. Sorting by resolution time instead looks
        // chronological but is outcome-dependent — YES answers arrive early and
        // NO answers wait for the deadline — and that made a perfectly calibrated
        // forecaster raise a false alarm in 100% of simulated runs when the
        // report was re-read as claims resolved. See `crate::evidence`.
        let evidence =
            crate::evidence::binary_evidence(&ledger.claims, today, tag_filter.as_deref());
        let chrono_samples: Vec<Sample> = evidence.samples.clone();
        let voids = crate::evidence::void_account(&ledger.claims, today, tag_filter.as_deref());
        let evidence_pending =
            crate::evidence::pending_due(&ledger.claims, today, tag_filter.as_deref());

        // The descriptive "lately" trend is not a test and carries no validity
        // claim, so it may keep using the order outcomes were learned in.
        let mut chrono: Vec<&crate::model::Claim> = resolved_claims.clone();
        chrono.sort_by_key(|c| c.resolution.as_ref().map(|r| r.at));
        let recent_samples: Vec<Sample> = chrono.iter().filter_map(|c| c.sample()).collect();

        let decomp = scoring::decompose(&samples);
        let over = scoring::overconfidence(&samples);
        let overall_acc = over.map(|o| o.accuracy); // shrinkage prior for per-slice gaps

        let calibration = scoring::calibration_curve(&samples, bins)
            .into_iter()
            .map(|b| BinData {
                lo: b.lo,
                hi: b.hi,
                count: b.count,
                mean_pred: (b.count > 0).then_some(b.mean_pred),
                observed: finite(b.observed),
            })
            .collect();

        // By tag (only when not already filtered to a single tag).
        let by_tag = if tag_filter.is_some() {
            Vec::new()
        } else {
            let mut map: BTreeMap<&str, Vec<Sample>> = BTreeMap::new();
            for c in &chrono {
                if let Some(s) = c.sample() {
                    // Bare tags, by the same definition the breakdown uses.
                    for t in group_keys(c, TOPIC_NS) {
                        map.entry(t).or_default().push(s);
                    }
                }
            }
            let mut rows: Vec<TagStat> = map
                .into_iter()
                .map(|(tag, s)| {
                    let oc = scoring::overconfidence(&s);
                    let gap_shrunk = match (oc, overall_acc) {
                        (Some(o), Some(pa)) => Some(
                            o.mean_confidence
                                - scoring::shrink_toward(
                                    o.accuracy * s.len() as f64,
                                    s.len(),
                                    pa,
                                    4.0,
                                ),
                        ),
                        _ => oc.map(|o| o.gap),
                    };
                    TagStat {
                        tag: tag.to_string(),
                        n: s.len(),
                        brier: scoring::brier(&s),
                        confidence_gap: oc.map(|o| o.gap),
                        confidence_gap_shrunk: gap_shrunk,
                        eprocess: None, // surfaced only for the per-kind view
                    }
                })
                .collect();
            rows.sort_by(|a, b| b.n.cmp(&a.n).then(a.tag.cmp(&b.tag)));
            rows
        };

        // The per-group breakdown, keyed off whichever grouping this ledger
        // actually populates. ONE selector call decides the namespace, builds the
        // groups and fixes K; the table, the alarm threshold and the hook all read
        // that one result, so K and the rows cannot come from different groupings.
        let choice = pick_grouping(&ledger.claims, today, tag_filter.as_deref());
        let group_by = choice.chosen.as_ref().map(|g| g.ns.clone());
        let group_coverage = choice.coverage;
        // The descriptive by-domain table is the bare-tag partition. When the tested
        // breakdown already induces that same partition — under any name, `kind:`
        // included — it would print the same rows under a second heading. Decided
        // here, by comparing partitions over the graded evidence claims, and not in
        // a renderer by comparing names.
        let by_tag_merged_into_group = matches!(
            (&choice.chosen, &choice.topic_signature),
            (Some(g), Some(t)) if &g.signature == t
        );
        let by_tag = if by_tag_merged_into_group {
            Vec::new()
        } else {
            by_tag
        };
        let by_kind = {
            let map: BTreeMap<&str, Vec<Sample>> = choice
                .chosen
                .as_ref()
                .map(|g| {
                    g.groups
                        .iter()
                        .map(|(k, s)| (k.as_str(), s.clone()))
                        .collect()
                })
                .unwrap_or_default();
            let mut rows: Vec<TagStat> = map
                .into_iter()
                .map(|(tag, s)| {
                    let oc = scoring::overconfidence(&s);
                    let gap_shrunk = match (oc, overall_acc) {
                        (Some(o), Some(pa)) => Some(
                            o.mean_confidence
                                - scoring::shrink_toward(
                                    o.accuracy * s.len() as f64,
                                    s.len(),
                                    pa,
                                    4.0,
                                ),
                        ),
                        _ => oc.map(|o| o.gap),
                    };
                    TagStat {
                        tag: tag.to_string(),
                        n: s.len(),
                        brier: scoring::brier(&s),
                        confidence_gap: oc.map(|o| o.gap),
                        confidence_gap_shrunk: gap_shrunk,
                        // Per-kind anytime-valid evidence, on the evidence
                        // sequence. Because K subgroups are searched at once,
                        // a single row must clear `EVIDENCE_ALARM × K` — a
                        // union bound on top of Ville — before it counts as a
                        // finding rather than a description.
                        eprocess: scoring::calibration_eprocess_v2(&s),
                    }
                })
                .collect();
            rows.sort_by(|a, b| b.n.cmp(&a.n).then(a.tag.cmp(&b.tag)));
            rows
        };

        // 95% Wilson interval on the base rate — surfaces small-n uncertainty.
        let base_rate_ci = {
            let k: f64 = samples.iter().map(|s| s.outcome).sum();
            scoring::wilson_interval(k, samples.len(), 1.96)
        };

        // Mind-changing (revised, resolved binary claims).
        let revised: Vec<&crate::model::Claim> = resolved_claims
            .iter()
            .copied()
            .filter(|c| c.was_revised() && c.sample().is_some())
            .collect();
        let mind_changing = if revised.is_empty() {
            None
        } else {
            let mut first = Vec::new();
            let mut last = Vec::new();
            for c in &revised {
                let happened = c.outcome().unwrap().happened();
                first.push(Sample::new(c.first_prob().unwrap(), happened));
                last.push(Sample::new(c.current_prob().unwrap(), happened));
            }
            let bf = scoring::brier(&first).unwrap();
            let bl = scoring::brier(&last).unwrap();
            Some(MindChange {
                revised: revised.len(),
                brier_first: bf,
                brier_last: bl,
                improvement: bf - bl,
            })
        };

        // Numeric / interval forecasts.
        let numeric = if numeric_samples.is_empty() {
            None
        } else {
            let n = numeric_samples.len() as f64;
            let mean_winkler = numeric_samples.iter().map(scoring::winkler).sum::<f64>() / n;
            // Unitless, skipping zero-width intervals where it is undefined.
            let mut ratios: Vec<f64> = numeric_samples
                .iter()
                .filter_map(scoring::winkler_ratio)
                .collect();
            ratios.sort_by(f64::total_cmp);
            let mean_winkler_ratio =
                (!ratios.is_empty()).then(|| ratios.iter().sum::<f64>() / ratios.len() as f64);
            let median_winkler_ratio = (!ratios.is_empty()).then(|| {
                let m = ratios.len() / 2;
                if ratios.len().is_multiple_of(2) {
                    (ratios[m - 1] + ratios[m]) / 2.0
                } else {
                    ratios[m]
                }
            });
            let nominal = numeric_samples.iter().map(|s| s.level).sum::<f64>() / n;
            let cov = scoring::coverage(&numeric_samples).unwrap_or(f64::NAN);
            let width = numeric_samples.iter().map(|s| s.width()).sum::<f64>() / n;
            // Jeffreys-shrunk coverage point: (k+½)/(n+1), de-noising tiny records.
            let contained = numeric_samples.iter().filter(|s| s.contains()).count() as f64;
            let coverage_shrunk =
                scoring::shrink_toward(contained, numeric_samples.len(), 0.5, 1.0);
            // Coverage is itself a calibration question: did each interval, at its
            // stated level, contain the truth? Reuse the binary e-process on
            // (prob = level, outcome = contained) for an anytime-valid coverage test.
            let coverage_samples: Vec<Sample> = numeric_samples
                .iter()
                .map(|s| Sample::new(s.level, s.contains()))
                .collect();
            Some(NumericData {
                count: numeric_samples.len(),
                mean_winkler,
                mean_winkler_ratio,
                median_winkler_ratio,
                nominal_coverage: nominal,
                empirical_coverage: cov,
                coverage_gap: cov - nominal,
                mean_width: width,
                coverage_shrunk,
                coverage_eprocess: scoring::calibration_eprocess_v2(&coverage_samples),
                width_factor: scoring::conformal_width_factor(&numeric_samples),
            })
        };

        // Anytime-valid calibration test, over the outcome-independent evidence
        // sequence, mixing betting strategies so that symmetric overconfidence
        // (too sure at 0.9 AND too sure at 0.1) cannot cancel itself out.
        // Gaps are priced at their worst case rather than halting the sequence:
        // stopping gave a 35%-ungraded ledger ~2 usable claims however much it
        // held. `gap_cost_log` is what that backlog is costing, in log e.
        let eprocess = scoring::calibration_eprocess_seq(&evidence.steps);
        let eprocess_log = scoring::calibration_log_eprocess_seq(&evidence.steps);
        let gap_cost_log = match (
            eprocess_log,
            scoring::calibration_log_eprocess(&chrono_samples),
        ) {
            (Some(with_gaps), Some(graded_only)) => Some(graded_only - with_gaps),
            _ => None,
        };
        let eprocess_pvalue = eprocess.map(scoring::eprocess_pvalue);

        // CORP decomposition and the noise floor its value has to clear.
        let corp = scoring::corp_brier(&samples);
        let mcb_null_q95 =
            scoring::mcb_null_quantile(&samples, MCB_NULL_DRAWS, 0.95, MCB_NULL_SEED);

        // P0-2: the headline is the FIRST forecast; these are the comparisons.
        let final_samples: Vec<Sample> = resolved_claims
            .iter()
            .filter_map(|c| c.sample_final())
            .collect();
        let brier_final = scoring::brier(&final_samples);
        let time_avg: Vec<f64> = resolved_claims
            .iter()
            .filter_map(|c| c.brier_time_averaged())
            .collect();
        let brier_time_avg =
            (!time_avg.is_empty()).then(|| time_avg.iter().sum::<f64>() / time_avg.len() as f64);
        let late_updates = resolved_claims
            .iter()
            .filter(|c| c.has_late_update())
            .count();

        // Learned recalibration map (ridge-shrunk toward identity for small n).
        let recalibration = scoring::fit_recalibration(&samples, RECAL_RIDGE).map(|r| RecalData {
            a: r.a,
            b: r.b,
            n: r.n,
            examples: [0.5, 0.6, 0.7, 0.8, 0.9]
                .iter()
                .map(|&p| (p, r.apply(p)))
                .collect(),
        });

        // Small-sample / over-time bands (chrono order reused from the e-process).
        let brier_ci =
            scoring::brier_ci_bootstrap(&samples, 0.95, BRIER_CI_RESAMPLES, BRIER_CI_SEED);
        let recent_brier = scoring::ewma_brier(&recent_samples, EWMA_HALF_LIFE);
        let distinct_forecasts = scoring::distinct_forecasts(&samples);
        let selective = scoring::risk_coverage(&samples).map(|rc| SelectiveData {
            risk_full: rc.risk_at_full,
            risk_half: rc.risk_at(0.5),
            aurcc: rc.aurcc,
        });

        // Stake-weighted Brier — only meaningful (and only shown) when stakes vary.
        let stakes: Vec<f64> = resolved_claims
            .iter()
            .filter_map(|c| c.sample().map(|_| c.stake))
            .collect();
        let weighted_brier = if stakes.iter().any(|&w| (w - 1.0).abs() > 1e-9) {
            scoring::brier_weighted(&samples, &stakes)
        } else {
            None
        };

        // Resolution discipline: is the calibration above a fair sample, or only the
        // calls I bothered to grade? Compares the confidence profile of resolved vs.
        // still-open binary forecasts (outcome-free, so the open side is usable).
        let resolution_discipline = {
            let total = resolved_claims.len() + open_claims.len();
            (total > 0).then(|| {
                let overdue = open_claims
                    .iter()
                    .filter(|c| crate::evidence::came_due(c, today))
                    .count();
                // Of the first forecast, the one that is scored: a claim revised to 0.99 just before
                // its answer is no bolder a call.
                let boldness = |claims: &[&crate::model::Claim]| -> Vec<f64> {
                    let first = claims.iter().filter_map(|c| c.first_prob());
                    first.map(|p| p.max(1.0 - p)).collect()
                };
                let (graded, ungraded) = (boldness(&resolved_claims), boldness(&open_claims));
                let boldness_asmd = scoring::asmd(&graded, &ungraded);
                let chance = 2.0 * (1.0 / graded.len() as f64 + 1.0 / ungraded.len() as f64).sqrt();
                ResolutionDiscipline {
                    resolution_rate: resolved_claims.len() as f64 / total as f64,
                    resolved: resolved_claims.len(),
                    open: open_claims.len(),
                    overdue,
                    auto_graded: resolved_claims
                        .iter()
                        .filter(|c| {
                            c.resolution.as_ref().and_then(|r| r.resolved_by)
                                == Some(crate::model::ResolvedBy::Auto)
                        })
                        .count(),
                    auto_pinned: resolved_claims
                        .iter()
                        .filter(|c| {
                            c.pinned().is_some()
                                && c.resolution.as_ref().and_then(|r| r.resolved_by)
                                    == Some(crate::model::ResolvedBy::Auto)
                        })
                        .count(),
                    resolved_boldness: scoring::mean_boldness(&graded),
                    open_boldness: scoring::mean_boldness(&ungraded),
                    boldness_asmd,
                    boldness_differs: boldness_asmd
                        .is_some_and(|x| x > SELECTION_ASMD_FLAG.max(chance)),
                }
            })
        };

        let by_kind_len = by_kind.len();
        // K, defined once: the number of groups the chosen grouping produced or,
        // when none was chosen, the group count of the best rejected candidate.
        let group_k = if choice.chosen.is_some() {
            by_kind_len
        } else {
            choice.k
        };
        let by_kind_len_zero = by_kind_len == 0;

        // Calls that sort nothing are a finding only where some order would have shown. Not where all
        // came out the same way, and not where one record in twenty of a forecaster whose numbers
        // are right has none either. A single level said again and again has none to show, and that
        // is the finding.
        let auc = scoring::auc(&samples);
        let order_would_show = || {
            auc.is_some()
                && (distinct_forecasts < 2
                    || scoring::no_order_rate(&samples, MCB_NULL_DRAWS, MCB_NULL_SEED)
                        .is_some_and(|r| r <= 0.05))
        };
        let dsc = corp
            .as_ref()
            .map(|c| c.dsc)
            .filter(|d| d.abs() >= DSC_UNINFORMATIVE || order_would_show());
        let verdict = verdict_from(
            chrono_samples.len(),
            corp.as_ref().map(|c| c.mcb),
            mcb_null_q95,
            dsc,
            eprocess,
            over.map(|o| o.gap),
            scoring::directional_bias(&samples),
            distinct_forecasts,
            voids.withholds_verdict(),
        );
        // How loud a real error would have been, said beside the one verdict that is a
        // silence. Only computed there, and kept cheap: about 400,000 simulated steps.
        let sensitivity = (verdict == Verdict::NoEvidenceOfMiscalibration)
            .then(|| {
                let n = evidence.steps.len().max(1);
                let sims = (400_000 / n).min(200);
                (sims >= 40)
                    .then(|| {
                        scoring::detection_rate(
                            &evidence.steps,
                            SENSITIVITY_SHRINK,
                            EVIDENCE_ALARM,
                            sims,
                            0x5EED_0A4A,
                        )
                    })
                    .flatten()
            })
            .flatten();
        ReportData {
            tag: tag_filter,
            resolved: resolved_claims.len(),
            resolved_binary: samples.len(),
            resolved_numeric: numeric_samples.len(),
            open,
            total: resolved_claims.len() + open,
            first_recorded,
            last_recorded,
            brier: scoring::brier(&samples),
            log_score: scoring::log_score(&samples, 1e-6),
            brier_skill: scoring::skill_score(&samples),
            base_rate: scoring::base_rate(&samples),
            base_rate_ci,
            reliability: decomp.map(|d| d.reliability),
            resolution: decomp.map(|d| d.resolution),
            uncertainty: decomp.map(|d| d.uncertainty),
            auc,
            confidence_gap: over.map(|o| o.gap),
            mean_confidence: over.map(|o| o.mean_confidence),
            accuracy: over.map(|o| o.accuracy),
            directional_bias: scoring::directional_bias(&samples),
            calibration,
            by_tag,
            by_tag_merged_into_group,
            by_kind,
            group_by,
            group_coverage,
            group_k,
            mind_changing,
            numeric,
            eprocess,
            eprocess_pvalue,
            recalibration,
            brier_ci,
            recent_brier,
            distinct_forecasts,
            selective,
            weighted_brier,
            resolution_discipline,

            score_basis: "first",
            brier_first: scoring::brier(&samples),
            brier_final,
            brier_time_avg,
            late_updates,

            mcb: corp.as_ref().map(|c| c.mcb),
            dsc: corp.as_ref().map(|c| c.dsc),
            unc: corp.as_ref().map(|c| c.unc),
            mcb_null_q95,

            evidence_n: evidence.samples.len(),
            evidence_oldest_gap: evidence.oldest_gap.clone(),
            evidence_gap_cost_log: gap_cost_log,
            evidence_gap_without_deadline: evidence.oldest_gap_without_deadline,
            evidence_ungraded_due: evidence.ungraded_due,
            evidence_pending,
            voided_after_resolution: evidence.voided_after_resolution,
            voids,
            eprocess_log,
            kind_alarm_threshold: (!by_kind_len_zero)
                .then_some(EVIDENCE_ALARM * by_kind_len as f64),

            verdict,
            sensitivity,
            easy_calls,
            so_far,
            brier_contested,
            failed_most: failed_most(&resolved_claims),
        }
    }

    /// True when there is nothing resolved (binary or numeric) to reflect.
    fn is_empty(&self) -> bool {
        self.resolved_binary == 0 && self.numeric.is_none()
    }
}

// ─────────────────────────── machine view ───────────────────────────────────

/// Pretty-printed JSON of the full [`ReportData`]. The agent-facing surface.
pub fn render_json(
    ledger: &Ledger,
    tag_filter: Option<&str>,
    bins: usize,
    today: NaiveDate,
) -> String {
    let data = ReportData::compute(ledger, tag_filter, bins, today);
    serde_json::to_string_pretty(&data).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"))
}

// ─────────────────────────── human view ─────────────────────────────────────

/// Place a predicted marker `P` and an observed marker `O` on a `[0,1]` lane;
/// `X` when they coincide. The visual gap between them *is* the calibration
/// error for that bin.
fn lane(pred: f64, obs: Option<f64>) -> String {
    let pos = |v: f64| -> usize { (v.clamp(0.0, 1.0) * (LANE_W as f64 - 1.0)).round() as usize };
    let mut cells = vec![b'-'; LANE_W];
    let pp = pos(pred);
    match obs {
        None => cells[pp] = b'P',
        Some(o) => {
            let op = pos(o);
            if pp == op {
                cells[pp] = b'X';
            } else {
                cells[pp] = b'P';
                cells[op] = b'O';
            }
        }
    }
    String::from_utf8(cells).unwrap()
}

/// Gloss for the confidence-gap line only.
///
/// The gap is an *aggregate* of bold-versus-right, and aggregates cancel, so this
/// describes the number on that one line and is never allowed to become a
/// verdict. It also has to agree with the verdict: naming a direction in capitals
/// while the verdict above says nothing has been demonstrated leaves the reader
/// to pick which of the two to believe.
/// Below this many graded calls the rich report prints the scores but not the band,
/// the decomposition, the gap or the diagram: at two calls they read as findings
/// ("Brier skill −3.000", a band of [1.000, 1.000]) and are noise.
pub const DETAIL_MIN_N: usize = 10;

/// A signed reading that prints no sign for what rounds to zero, so "+0.000 (toward NO)"
/// cannot happen.
fn signed(x: f64) -> String {
    if x.abs() < 0.0005 {
        "0.000".to_string()
    } else {
        format!("{x:+.3}")
    }
}

fn gap_gloss(gap: f64, v: Verdict, proven: bool) -> String {
    let direction = if gap > AVERAGE_NEAR {
        "bolder than you are right"
    } else if gap < -AVERAGE_NEAR {
        "less sure than you turn out to be"
    } else {
        "boldness and accuracy match on average"
    };
    if v.is_miscalibrated() {
        match () {
            _ if gap > AVERAGE_NEAR => format!("OVERCONFIDENT — {direction}"),
            _ if gap < -AVERAGE_NEAR => format!("UNDERCONFIDENT — {direction}"),
            _ => format!("{direction} (the errors cancel here — see the verdict above)"),
        }
    } else if v == Verdict::InsufficientData && gap.abs() > AVERAGE_NEAR {
        format!(
            "{direction}; whether that is more than luck is not tested yet — see the verdict above"
        )
    } else if gap.abs() > AVERAGE_NEAR && proven {
        format!("{direction}, by more than luck — see \"Is it real?\" below")
    } else if gap.abs() > AVERAGE_NEAR {
        format!("{direction}, which is not shown to be more than luck — see the verdict above")
    } else {
        format!("{direction} (an average: errors in opposite directions cancel here)")
    }
}

/// Render the full human-readable report.
pub fn render(ledger: &Ledger, tag_filter: Option<&str>, bins: usize, today: NaiveDate) -> String {
    render_data(&ReportData::compute(ledger, tag_filter, bins, today))
}

/// The same from data that is computed already. Over MCP the text and the JSON go out together, and
/// computing is nearly all the work.
pub fn render_data(d: &ReportData) -> String {
    let mut out = String::new();

    let title = match &d.tag {
        Some(t) => format!("ANAMNESIS — the shape of your judgement  [tag: {t}]"),
        None => "ANAMNESIS — the shape of your judgement".to_string(),
    };
    let _ = writeln!(out, "\n{title}");
    let _ = writeln!(out, "{}", "=".repeat(title.len()));

    if d.is_empty() {
        let scope = d
            .tag
            .as_ref()
            .map(|t| format!(" tagged '{t}'"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "\nNo resolved claims yet{scope}. {} still open.\n\nRecord beliefs with `ana add`, and `ana resolve` them once reality speaks.\nThe mirror needs something to reflect.",
            d.open
        );
        return out;
    }

    let split = if d.resolved_numeric > 0 && d.resolved_binary > 0 {
        format!(
            " ({} yes/no · {} numeric)",
            d.resolved_binary, d.resolved_numeric
        )
    } else {
        String::new()
    };
    let _ = writeln!(
        out,
        "\n{} of {} resolved{split}  ·  {} open  ·  first recorded {}  ·  latest {}",
        d.resolved,
        d.total,
        d.open,
        d.first_recorded.as_deref().unwrap_or("—"),
        d.last_recorded.as_deref().unwrap_or("—"),
    );

    // Resolution discipline — the honesty caveat, up top because it qualifies
    // everything below: do these numbers rest on a fair sample of your calls, or
    // only the ones you bothered to grade?
    if let Some(rd) = &d.resolution_discipline {
        let overdue_tail = if rd.overdue > 0 {
            format!("  ·  {} overdue", rd.overdue)
        } else {
            String::new()
        };
        let _ = writeln!(
            out,
            "\n  Resolution discipline   {:.0}% graded ({} of {}){overdue_tail}",
            rd.resolution_rate * 100.0,
            rd.resolved,
            rd.resolved + rd.open,
        );
        if rd.overdue > 0 {
            let _ = writeln!(
                out,
                "    ⚠ {} claim(s) past due and ungraded — resolve them; until you do, the numbers below rest on a self-selected sample.",
                rd.overdue
            );
        }
        if d.voids.total > 0 {
            let _ = writeln!(
                out,
                "    Voided: {} of {} settled claim(s) ({}), {} of them after they came due or had resolved. A void can hide a miss whenever it was made; past one in ten, no verdict is read.",
                d.voids.total, d.voids.settled, pct(d.voids.void_rate().unwrap_or(0.0)), d.voids.late
            );
        }
        if d.voids.reworded > 0 {
            let _ = writeln!(
                out,
                "    Reworded: {} settled claim(s) had their statement changed after they were logged (`ana show <id>` lists each change). A reword can turn a miss into a hit; it counts toward the same one-in-ten line as a void.",
                d.voids.reworded
            );
        }
        if d.voided_after_resolution > 0 {
            let _ = writeln!(
                out,
                "    ⚠ {} claim(s) were voided AFTER they had already resolved — an outcome removed from the record after it was seen. They are still counted in the evidence test below; voiding a claim you did not like is how this instrument would be defeated.",
                d.voided_after_resolution
            );
        }
        if rd.auto_graded > 0 {
            let _ = writeln!(
                out,
                "    {} of them ({:.0}%) were graded from a test run's exit status: {} by the command pinned when they were logged, {} by the next plain test run the hook saw. The grade is not yours, though the choice of command was.",
                rd.auto_graded,
                100.0 * rd.auto_graded as f64 / rd.resolved.max(1) as f64,
                rd.auto_pinned,
                rd.auto_graded - rd.auto_pinned
            );
        }
        // Missing-not-at-random check: are the calls you left open a different breed
        // from the ones you graded? If so, the calibration sample is skewed.
        if let (Some(rb), Some(ob), Some(asmd)) =
            (rd.resolved_boldness, rd.open_boldness, rd.boldness_asmd)
        {
            if rd.boldness_differs {
                let (dir, caveat) = if ob > rb {
                    (
                        "BOLDER",
                        "the confident end, where overconfidence hides, is under-graded — the gap above may understate it",
                    )
                } else {
                    (
                        "more CAUTIOUS",
                        "your graded sample leans bold relative to what you actually predicted",
                    )
                };
                let _ = writeln!(
                    out,
                    "    Your ungraded calls are {dir} than your graded ones (boldness {ob:.2} vs {rb:.2}, ASMD {asmd:.2}) — {caveat}.",
                );
            }
        }
    }

    // Binary section -------------------------------------------------------
    if d.resolved_binary > 0 || d.verdict == Verdict::Withheld {
        // The verdict, first, before any number it is derived from — one line, the
        // same line every other surface prints.
        let _ = writeln!(
            out,
            "\n  VERDICT          {}",
            d.verdict.label().to_uppercase()
        );
        if let Some(note) = sensitivity_note(d) {
            let _ = writeln!(out, "                   {note}.");
        }
        if d.verdict == Verdict::NoEvidenceOfMiscalibration {
            if let Some((row, e, way)) = worst_group(d) {
                let _ = writeln!(
                    out,
                    "                   But one group is off: '{}' is really {way} (e={e:.0}, see the table below).",
                    untrusted::tag(&row.tag)
                );
            }
        }
        if let Some(ranges) = ranges_proven_off(d) {
            let link = if d.verdict == Verdict::NoEvidenceOfMiscalibration {
                "But"
            } else {
                "And"
            };
            let _ = writeln!(out, "                   {link} {ranges}");
        }
        if d.verdict == Verdict::InsufficientData {
            if let Some(note) = pending_due_note(d) {
                let _ = writeln!(out, "                   {note}.");
            }
        }
        if d.verdict == Verdict::Withheld {
            let _ = writeln!(
                out,
                "                   {} of the {} settled claims {}. Every score here leaves voided claims out and scores a reworded one as reworded, and the misses are the ones that get edited, so none of them is read.",
                d.voids.edited().0, d.voids.settled, d.voids.edited().1
            );
        }
        // Under a withheld verdict no reading is printed (invariant 9): every one of them
        // leaves voided claims out, and a flattering Brier under "no verdict" is still read.
        if d.verdict != Verdict::Withheld {
            let detail = d.resolved_binary >= DETAIL_MIN_N;
            if let (Some(brier), Some(logs), Some(base)) = (d.brier, d.log_score, d.base_rate) {
                let _ = writeln!(out, "\n  Brier score      {brier:.3}   (0 = perfect · 0.25 = always 50/50 · lower better)");
                let _ = writeln!(
                out,
                "                   scored on your FIRST forecast — the belief you recorded before the answer was known"
            );
                if let Some(bf) = d.brier_final {
                    if (bf - brier).abs() > 0.0005 {
                        let _ = writeln!(
                        out,
                        "                   on your final forecast it would be {bf:.3} (shown, not graded)"
                    );
                    }
                }
                if let (Some((lo, hi)), true) = (d.brier_ci, detail) {
                    let _ = writeln!(
                    out,
                    "                   95% bootstrap band [{lo:.3}, {hi:.3}] — how far luck alone could move it"
                );
                }
                if let Some(wb) = d.weighted_brier {
                    let cmp = if wb > brier + 0.01 {
                        "WORSE on the calls that matter"
                    } else if wb < brier - 0.01 {
                        "better on the calls that matter"
                    } else {
                        "about the same across stakes"
                    };
                    let _ = writeln!(
                        out,
                        "  Stake-weighted   {wb:.3}   vs {brier:.3} flat → {cmp}"
                    );
                }
                let _ = writeln!(
                    out,
                    "  Log score        {logs:.3}   (lower better; punishes confident misses)"
                );
                if let (Some(bss), true) = (d.brier_skill, detail) {
                    let tail = if bss > 0.0 {
                        "you beat always-guess-the-base-rate"
                    } else if bss < 0.0 {
                        "you did WORSE than always guessing the base rate"
                    } else {
                        "no better than guessing the base rate"
                    };
                    let _ = writeln!(out, "  Brier skill      {bss:+.3}   ({tail})");
                }
                // Recency trend — descriptive only (small-n control charts false-alarm).
                if let Some(recent) = d.recent_brier {
                    if d.resolved_binary >= TREND_MIN_N {
                        let delta = brier - recent; // > 0 ⇒ recent lower ⇒ improving
                        let lean = if delta > 0.02 {
                            "improving"
                        } else if delta < -0.02 {
                            "slipping"
                        } else {
                            "steady"
                        };
                        let _ = writeln!(
                        out,
                        "  Lately           {recent:.3}   recent Brier vs {brier:.3} lifetime → {lean}  (last ~5 weighted; directional, not significant)"
                    );
                    }
                }
                let ci = d
                    .base_rate_ci
                    .map(|(lo, hi)| format!("   95% CI {lo:.2}–{hi:.2}"))
                    .unwrap_or_default();
                let _ = writeln!(
                    out,
                    "  Base rate        {base:.3}   (fraction of your claims that came true){ci}"
                );
                if let Some(note) = easy_note(d) {
                    let _ = writeln!(out, "  Easy calls       {note}");
                }
            }

            if !detail {
                let _ = writeln!(
                out,
                "\n  ({} graded call(s). Below {DETAIL_MIN_N}, the band, the decomposition, the confidence gap and the diagram would describe noise, so they are left out.)",
                d.resolved_binary
            );
            }
            if !d.so_far.is_empty() && d.verdict != Verdict::Withheld {
                let _ = writeln!(
                    out,
                    "\n  Graded so far    (newest first; `ana show <id>` for the claim)"
                );
                for g in &d.so_far {
                    let _ = writeln!(
                        out,
                        "    [{}]  said {:>4}  →  {:<16} Brier {:.3}{}",
                        g.id,
                        chance(g.prob),
                        if g.came_true {
                            "came true"
                        } else {
                            "did not happen"
                        },
                        g.brier,
                        if g.brier >= 0.64 {
                            "   ← a sure call that missed costs the most"
                        } else {
                            ""
                        }
                    );
                }
            }
            if let (Some(mcb), Some(dsc), Some(unc), true) = (d.mcb, d.dsc, d.unc, detail) {
                let _ = writeln!(
                    out,
                    "\n  Decomposition  (Brier = Miscalibration − Discrimination + Uncertainty)"
                );
                // The floor is what makes the calibration error readable. MCB is fitted
                // on the same data it scores, so it is never zero even for a perfect
                // forecaster; this says how large it would be for one.
                match d.mcb_null_q95 {
                    // One number, always in the same shape: the size, the floor it is
                    // measured against, and their ratio. No threshold to cross, because
                    // the floor is a 95th percentile and crossing it is what a
                    // calibrated forecaster does one look in twenty.
                    Some(floor) if floor > 0.0 => {
                        let _ = writeln!(
                        out,
                        "    miscalibration {mcb:.3}   calibration error      ↓ lower is better\n                   {:.2}x the {floor:.3} that only 1 calibrated forecaster in 20 exceeds on these same calls",
                        mcb / floor
                    );
                    }
                    // A zero floor means every calibrated resample scored zero
                    // miscalibration — too few calls for the comparison to mean
                    // anything, so no ratio is offered.
                    Some(_) => {
                        let _ = writeln!(
                        out,
                        "    miscalibration {mcb:.3}   calibration error      ↓ lower is better\n                   too few graded calls for a meaningful noise floor yet"
                    );
                    }
                    None => {
                        let _ = writeln!(
                        out,
                        "    miscalibration {mcb:.3}   calibration error      ↓ lower is better"
                    );
                    }
                }
                let dsc_note = if unc.abs() < 1e-12 {
                    "   — n/a: every call resolved the same way, so there is nothing to sort"
                } else if dsc.abs() >= DSC_UNINFORMATIVE {
                    ""
                } else if d.verdict == Verdict::CalibratedButUninformative
                    || d.distinct_forecasts < 2
                {
                    "   — your confidence carries NO information about which calls come true"
                } else {
                    "   — no order here, but calls like these often show none by chance"
                };
                let _ = writeln!(
                out,
                "    discrimination {dsc:.3}   sorting power          ↑ higher is better{dsc_note}"
            );
                let _ = writeln!(
                    out,
                    "    uncertainty    {unc:.3}   irreducible difficulty of your questions"
                );
                let _ = writeln!(out, "    check          {mcb:.3} − {dsc:.3} + {unc:.3} = {:.3}  (= Brier, exactly — no bins, no tuning)", mcb - dsc + unc);
            }

            match d.auc {
                Some(a) => {
                    let scale = if d.resolved_binary < VERDICT_MIN_N {
                        "too few calls to read anything from it"
                    } else {
                        "0.5 = can't tell true from false · 1.0 = perfect"
                    };
                    let _ = writeln!(out, "\n  Discrimination   AUC {a:.3}   ({scale})");
                }
                None => {
                    let _ = writeln!(
                        out,
                        "\n  Discrimination   n/a   (every claim resolved the same way)"
                    );
                }
            }

            if let (Some(gap), Some(conf), Some(acc), true) =
                (d.confidence_gap, d.mean_confidence, d.accuracy, detail)
            {
                // The gloss is subordinate to the verdict. This line used to shout
                // "OVERCONFIDENT" from a gap of +0.12 while the verdict above said no
                // miscalibration had been demonstrated — the reader is left to guess
                // which of the two to believe, which is the whole defect P0-5 fixed.
                let _ = writeln!(
                    out,
                    "\n  Confidence gap   {}   {}",
                    signed(gap),
                    gap_gloss(
                        gap,
                        d.verdict,
                        d.eprocess.is_some_and(|e| e >= EVIDENCE_ALARM)
                    )
                );
                let _ = writeln!(
                    out,
                    "                   mean boldness {conf:.3}  vs  accuracy {acc:.3}"
                );
                if let Some(bias) = d.directional_bias {
                    let dir = if bias >= 0.0005 {
                        " (toward YES)"
                    } else if bias <= -0.0005 {
                        " (toward NO)"
                    } else {
                        ""
                    };
                    let _ = writeln!(
                        out,
                        "                   directional bias {}{dir}",
                        signed(bias)
                    );
                }
            }

            // Confidence vocabulary — a handful of distinct values caps your resolution.
            if d.distinct_forecasts > 0 && detail {
                let _ = writeln!(
                    out,
                    "\n  Confidence vocab {:>4} distinct level(s) across {} call(s){}",
                    d.distinct_forecasts,
                    d.resolved_binary,
                    if d.distinct_forecasts <= 3 && d.resolved_binary >= 6 {
                        " — coarse; more gradations would sharpen you"
                    } else {
                        ""
                    }
                );
            }

            // Selective prediction — error among your surest calls vs all (when to act).
            if let Some(sel) = &d.selective {
                if d.resolved_binary >= 6 {
                    let verdict = if d.resolved_binary < VERDICT_MIN_N {
                        "too few calls to read anything from that"
                    } else if sel.risk_full < 0.005 {
                        "no misses to separate"
                    } else if sel.risk_half < sel.risk_full - 0.05 {
                        "your surer calls go wrong less often"
                    } else if sel.risk_half > sel.risk_full + 0.05 {
                        "INVERTED — your most-confident calls are your worst"
                    } else {
                        "your surer calls go wrong about as often as the rest"
                    };
                    let _ = writeln!(
                    out,
                    "\n  Selective        act on all {:.0}% error · surest half {:.0}% → {verdict}",
                    sel.risk_full * 100.0,
                    sel.risk_half * 100.0
                );
                }
            }

            // Anytime-valid significance: is the miscalibration above real, or noise?
            // Three states, each said plainly. "Too few resolutions to tell" printed
            // at n = 1000 read as a bug, because it was one.
            if let Some(e) = d.eprocess {
                let p = d.eprocess_pvalue.unwrap_or(1.0);
                let n = d.evidence_n;
                let shown = if d
                    .eprocess_log
                    .is_some_and(|l| l >= scoring::EPROCESS_LOG_CAP)
                {
                    "> 10^12".to_string()
                } else if e < 0.1 {
                    // A well-priced backlog drives the e-value well below 1, where
                    // one decimal place prints "0.0" and reads as a broken metric.
                    format!("{e:.3}")
                } else {
                    format!("{e:.1}")
                };
                let line = if e >= EVIDENCE_ALARM {
                    "miscalibration is REAL — significant even though you peek every session (α=.05)"
                    .to_string()
                } else if n < VERDICT_MIN_N {
                    format!(
                    "not enough graded calls yet — {n} in the test, about {} more to reach a usable {VERDICT_MIN_N}",
                    VERDICT_MIN_N.saturating_sub(n)
                )
                } else if e >= RECAL_MIN_E {
                    "suggestive, not yet conclusive — keep logging".to_string()
                } else {
                    "no evidence of miscalibration in {n} graded calls — the test can still miss patterns; read the calibration error above for the SIZE of any error"
                    .replace("{n}", &n.to_string())
                };
                let _ = writeln!(
                    out,
                    "\n  Is it real?      e-value {shown:>8}   (anytime-valid p ≤ {p:.3})"
                );
                let _ = writeln!(out, "                   {line}");
            } else if d.resolved_binary > 0 {
                let _ = writeln!(out, "\n  Is it real?      no evidence sequence yet");
            }

            // The two instruments have opposite blind spots, and saying so is the
            // honest answer to "why are there two numbers". The e-process is strong on
            // sharp patterns and weak on gentle shrinkage toward 0.5; MCB against its
            // floor measures the SIZE of an error but, being a single-look comparison,
            // cannot establish that it is real. When they disagree, say which is which
            // rather than letting the quiet one speak for both.
            if d.resolved_binary > 0 && d.verdict == Verdict::NoEvidenceOfMiscalibration {
                let notable = mcb_ratio(d).is_some_and(|r| r >= MCB_RATIO_NOTABLE);
                if notable {
                    let _ = writeln!(
                    out,
                    "                   but your calibration error is {:.2}x its noise floor. the two checks disagree, and they fail in opposite directions:",
                    mcb_ratio(d).unwrap_or(1.0)
                );
                    let _ = writeln!(
                    out,
                    "                   the e-process is strong on sharp patterns and weak on a gentle drift toward 50/50; the error above measures SIZE but one reading of it is a single look, not an anytime-valid test"
                );
                    let _ = writeln!(
                    out,
                    "                   treat this as worth watching, not as settled either way — keep logging"
                );
                }
            }

            // What the backlog is costing. It no longer halts the test, so this is a
            // price to be read, not a wall to be cleared.
            if d.resolved_binary > 0 && d.evidence_ungraded_due > 0 {
                let _ = writeln!(
                out,
                "                   {} of {} graded calls counted, {} ungraded priced in at their worst case (`ana list --due`)",
                d.evidence_n, d.resolved_binary, d.evidence_ungraded_due
            );
                if let Some(cost) = d.evidence_gap_cost_log {
                    if cost > 0.0 {
                        let _ = writeln!(
                        out,
                        "                   that backlog is costing you a factor of {:.3} on the evidence — grading it is how you get it back",
                        cost.min(scoring::EPROCESS_LOG_CAP).exp()
                    );
                    }
                }
                if let Some(id) = &d.evidence_oldest_gap {
                    let fix = if d.evidence_gap_without_deadline {
                        "resolve it, or give it a --by date"
                    } else {
                        "resolve it, or void it if it was never answerable"
                    };
                    let _ = writeln!(
                    out,
                    "                   oldest is [{id}] — {fix}. an ungraded bold call costs more than a cautious one",
                );
                }
            }

            // The learned correction — only once it is both trustworthy (n) and worth
            // mentioning (meaningfully off the identity).
            if let Some(r) = &d.recalibration {
                // Only offer a correction once the e-process finds at least suggestive
                // evidence — never invite acting on a map fit to noise.
                let has_evidence = d.eprocess.is_some_and(|e| e >= RECAL_MIN_E);
                if has_evidence
                    && r.n >= RECAL_MIN_N
                    && ((r.b - 1.0).abs() > 0.10 || r.a.abs() > 0.10)
                {
                    // The Cox calibration slope (b) and intercept (a), read aloud:
                    // b<1 ⇒ forecasts too extreme; the intercept is a level-independent
                    // bias — a>0 means your stated numbers should be higher (you
                    // under-state), a<0 lower (you over-state).
                    let shape = if r.b < 1.0 {
                        "you run too extreme"
                    } else {
                        "you are too timid"
                    };
                    let bias = if r.a > 0.10 {
                        "; under-stating on average"
                    } else if r.a < -0.10 {
                        "; over-stating on average"
                    } else {
                        ""
                    };
                    let _ = writeln!(
                    out,
                    "\n  Recalibration    stated → what it should be   (Cox slope b={:.2}: {shape}{bias})",
                    r.b
                );
                    let cells: Vec<String> = r
                        .examples
                        .iter()
                        .map(|(p, q)| format!("{p:.2}→{q:.2}"))
                        .collect();
                    let _ = writeln!(out, "    {}", cells.join("    "));
                }
            }

            if detail {
                let _ = writeln!(
                    out,
                    "\n  Reliability diagram   P = your avg forecast · O = what actually happened"
                );
                let _ = writeln!(
                    out,
                    "    range        n    0{}1",
                    " ".repeat(LANE_W.saturating_sub(2))
                );
                for b in &d.calibration {
                    if b.count == 0 {
                        continue;
                    }
                    let mean_pred = b.mean_pred.unwrap_or((b.lo + b.hi) / 2.0);
                    let tail = match b.observed {
                        None => String::new(),
                        Some(obs) => {
                            let gap = mean_pred - obs;
                            let mark = if gap.abs() < 0.05 {
                                "ok"
                            } else if gap > 0.0 {
                                "over"
                            } else {
                                "under"
                            };
                            format!("  pred {mean_pred:.2} → obs {obs:.2}  {mark}")
                        }
                    };
                    let _ = writeln!(
                        out,
                        "    {:.2}-{:.2}  {:>4}   |{}|{}",
                        b.lo,
                        b.hi,
                        b.count,
                        lane(mean_pred, b.observed),
                        tail
                    );
                }
            } // detail

            // Emptied at compute time when the breakdown below induces the same
            // partition, so the two can never print the same rows twice.
            if !d.by_tag.is_empty() {
                let _ = writeln!(out, "\n  By domain");
                let _ = writeln!(
                    out,
                    "    {:<14} {:>4}  {:>7}  {:>9}",
                    "tag", "n", "brier", "conf-gap"
                );
                for t in &d.by_tag {
                    let br = t
                        .brier
                        .map(|x| format!("{x:.3}"))
                        .unwrap_or_else(|| "  —".into());
                    let g = t
                        .confidence_gap
                        .map(|x| format!("{x:+.3}"))
                        .unwrap_or_else(|| "   —".into());
                    let _ = writeln!(
                        out,
                        "    {:<14} {:>4}  {:>7}  {:>9}",
                        untrusted::tag(&t.tag),
                        t.n,
                        br,
                        g
                    );
                }
            }

            // A breakdown over a self-selected slice is the same defect as a score
            // over a self-selected sample, so it stays collapsed until the tag
            // actually covers the record.
            if d.group_by.is_none() && d.resolved_binary > 0 {
                if d.group_coverage < KIND_MIN_COVERAGE {
                    let _ = writeln!(
                    out,
                    "\n  By group             hidden: your best-covered tag reaches only {:.0}% of your graded",
                    d.group_coverage * 100.0
                );
                    let _ = writeln!(
                    out,
                    "                       calls, so a breakdown would describe a self-selected slice."
                );
                    let _ = writeln!(
                    out,
                    "                       tag as you log — `--tags kind:<type>` (tests-pass, estimate,"
                );
                    let _ = writeln!(
                    out,
                    "                       bug-hypothesis, approach, compat) or any topic tag — and this"
                );
                    let _ = writeln!(
                        out,
                        "                       fills in at {:.0}% coverage.",
                        KIND_MIN_COVERAGE * 100.0
                    );
                } else {
                    let _ = writeln!(
                    out,
                    "\n  By group             hidden: your tags cover the record but split it into {} group{}.",
                    d.group_k,
                    if d.group_k == 1 { "" } else { "s" }
                );
                    let _ = writeln!(
                    out,
                    "                       every group pays a factor of K in its alarm, so {}-{} is the usable",
                    GROUP_MIN_K, GROUP_MAX_K
                );
                    let _ = writeln!(
                    out,
                    "                       range — a per-session or per-user tag is bookkeeping, not a grouping."
                );
                    let _ = writeln!(
                    out,
                    "                       add a `kind:` tag (tests-pass, estimate, bug-hypothesis, approach,"
                );
                    let _ = writeln!(
                        out,
                        "                       compat) and the breakdown keys off that instead."
                    );
                }
            } else if !d.by_kind.is_empty() {
                let _ = writeln!(
                out,
                "\n  By {:<17}(K={} groups · {:.0}% covered · gap~ shrunk toward your overall rate)",
                untrusted::tag(d.group_by.as_deref().unwrap_or("group")),
                d.group_k,
                d.group_coverage * 100.0
            );
                let _ = writeln!(
                    out,
                    "    {:<16} {:>4}  {:>7}  {:>8}  {:>8}",
                    untrusted::tag(d.group_by.as_deref().unwrap_or("group")),
                    "n",
                    "brier",
                    "gap",
                    "gap~"
                );
                for t in &d.by_kind {
                    let br = t
                        .brier
                        .map(|x| format!("{x:.3}"))
                        .unwrap_or_else(|| "  —".into());
                    let g = t
                        .confidence_gap
                        .map(|x| format!("{x:+.3}"))
                        .unwrap_or_else(|| "   —".into());
                    let gs = t
                        .confidence_gap_shrunk
                        .map(|x| format!("{x:+.3}"))
                        .unwrap_or_else(|| "   —".into());
                    let _ = writeln!(
                        out,
                        "    {:<16} {:>4}  {:>7}  {:>8}  {:>8}",
                        untrusted::tag(&t.tag),
                        t.n,
                        br,
                        g,
                        gs
                    );
                }
                // Multicalibration verdict. The per-kind e-process is anytime-valid, so
                // the worst kind that clears the evidence bar is *genuinely* miscalibrated
                // — not the small-subgroup fluke that derails a raw worst-group gap. Stay
                // silent otherwise; the overall "Is it real?" line already covers that.
                if let Some((t, e, dir)) = worst_group(d) {
                    let _ = writeln!(
                        out,
                        "    → '{}' is really {dir} (e={:.0}) — trust your '{}' calls least.",
                        untrusted::tag(&t.tag),
                        e,
                        untrusted::tag(&t.tag)
                    );
                }
            }

            if let Some(mc) = &d.mind_changing {
                let _ = writeln!(
                    out,
                    "\n  Mind-changing    {} claim(s) you revised",
                    mc.revised
                );
                let _ = writeln!(
                out,
                "    Brier of first guess {:.3}  (GRADED)  →  Brier of final guess {:.3}  (not graded)   ({:+.3})",
                mc.brier_first, mc.brier_last, mc.improvement
            );
                // Deliberately neutral. Praising a movement toward the truth rewards
                // the one thing this tool exists to catch: ten claims logged at 0.5,
                // updated to 0.99 and then resolved YES used to score a Brier of
                // 0.000 and be congratulated for changing their mind well. Moving
                // toward the answer is only a virtue if you did not already know it,
                // and the ledger cannot tell the difference — so it does not judge.
                let _ = writeln!(
                out,
                "    Only the first figure is scored. A revision may be genuine learning or may be hindsight; the ledger cannot tell, so it grades the belief you recorded before the answer was known."
            );
                if d.late_updates > 0 {
                    let _ = writeln!(
                    out,
                    "    {} claim(s) were revised after their due date or within a day of the answer — those revisions carry no weight anywhere.",
                    d.late_updates
                );
                }
                if let Some(ta) = d.brier_time_avg {
                    let _ = writeln!(
                    out,
                    "    Time-averaged Brier {ta:.3} — each forecast weighted by how long it stood, the way Metaculus rewards updating early (secondary: it can still be farmed by updating the moment you know)."
                );
                }
            }
        } // readings
    }

    if let Some(most) = &d.failed_most {
        let _ = writeln!(
            out,
            "\n  Failed most      by name, of {} failed runs whose output named what failed{}",
            most.runs,
            if most.cut {
                " (three names a run are kept)"
            } else {
                ""
            }
        );
        for t in &most.tests {
            let of = match t.project.as_str() {
                "" => String::new(),
                project => format!("  ({project})"),
            };
            let _ = writeln!(out, "    {:>4}  {}{of}", t.runs, t.name);
        }
    }

    // Numeric section ------------------------------------------------------
    if let Some(num) = d
        .numeric
        .as_ref()
        .filter(|_| d.verdict != Verdict::Withheld)
    {
        let _ = writeln!(
            out,
            "\n  Numeric forecasts   {} resolved interval(s)",
            num.count
        );
        let _ = writeln!(
            out,
            "    interval score       {}\n                         (1.00 = the value landed inside; above that is the miss penalty, in multiples of your own stated width)",
            match (num.mean_winkler_ratio, num.median_winkler_ratio) {
                (Some(mean), Some(med)) => format!("mean {mean:.2} · median {med:.2}"),
                _ => format!("{:.3} raw Winkler (units vary)", num.mean_winkler),
            }
        );
        let _ = writeln!(out, "    mean interval width  {:.3}", num.mean_width);
        let _ = writeln!(
            out,
            "    coverage             {} actual  vs  {} intended   ({:+.0} pts)",
            pct(num.empirical_coverage),
            pct(num.nominal_coverage),
            num.coverage_gap * 100.0
        );
        let _ = writeln!(out, "    Your intervals {}", ranges_reading(num));
        // The conformal width correction — gated on the coverage e-process finding
        // real evidence (mirrors the binary recalibration gate), so the agent is
        // never told to resize intervals on the strength of a couple of misses.
        if let (Some(m), Some(e)) = (ranges_factor(num), num.coverage_eprocess) {
            let verb = if m > 1.0 { "WIDEN" } else { "SHARPEN" };
            let _ = writeln!(
                out,
                "    Recalibration: {verb} — multiply your interval half-widths by {m:.2} (coverage e={e:.0})."
            );
        }
    }

    let _ = writeln!(
        out,
        "\n  \"The first principle is that you must not fool yourself —\n   and you are the easiest person to fool.\"  — R. Feynman\n"
    );
    out
}

// ──────────────────── plain-English view (text + HTML card) ──────────────────
//
// Two more renderings of the same `ReportData`: the numbers translated into what
// they *mean* for a person who shouldn't need to know what a Brier score is. The
// prose is built once in `plain_summary`, so the text view (`render_plain`) and
// the offline HTML card (`render_html`) can never drift apart — the same
// compute-once-render-many discipline as the rest of this file.

/// One probability that somebody gave, in percent. Whole, unless that would claim more than was said:
/// 0.996 is `99.6%` and not `100%`, which is another forecast altogether.
pub fn chance(p: f64) -> String {
    let percent = p * 100.0;
    let certain = |x: f64| x == 0.0 || x == 100.0;
    // As many places as it takes until rounding does not make a certainty of it.
    let places = (0..9).find(|places| {
        let shown = format!("{percent:.places$}");
        !certain(shown.parse::<f64>().unwrap_or(percent))
    });
    match places {
        Some(places) => format!("{percent:.places$}%"),
        None => format!("{percent}%"),
    }
}

/// Whole-percent string: `0.833 → "83%"`.
fn pct(x: f64) -> String {
    format!("{:.0}%", (x * 100.0).round())
}

/// Word-wrap `text` to `width` columns, prefixing every line with `indent`.
fn wrap(text: &str, width: usize, indent: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        if !cur.is_empty() && cur.chars().count() + 1 + word.chars().count() > width {
            lines.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(word);
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
        .into_iter()
        .map(|l| format!("{indent}{l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Escape the HTML-significant characters (the report's prose is ours, but a tag
/// name could in principle reach the card, so be safe).
fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// One plain-language insight: a plain question, a plain answer, and the technical
/// term it maps to — named, not hidden, so the plain view is a *bridge* to the
/// rich report rather than a dumbing-down.
struct Insight {
    label: &'static str,
    answer: String,
    jargon: &'static str,
}

/// The whole report distilled to plain language — the single source of prose for
/// both the text view and the HTML card.
struct PlainSummary {
    headline: String,
    verdict_word: String,
    /// Severity/colour hint: `"good" | "over" | "under" | "unknown"`.
    verdict_class: &'static str,
    insights: Vec<Insight>,
    actions: Vec<String>,
    footer: String,
}

/// Why resolved calls may be missing from the sequential test, when some are.
///
/// The test reads claims in due-date order, which is what keeps it valid however often
/// you look, so a call joins it once its due date has passed, however early you
/// resolved it. A person who logs 30 calls and resolves them the same week saw "not
/// enough data" with 30 resolved, and no way to know why.
/// Whether at least [`EASY_SHARE_NOTE`] of the graded calls were near-certain.
fn easy_heavy(d: &ReportData) -> bool {
    d.resolved_binary > 0 && d.easy_calls as f64 >= EASY_SHARE_NOTE * d.resolved_binary as f64
}

/// Whether the record leans on near-certain calls, in one sentence.
fn easy_note(d: &ReportData) -> Option<String> {
    let n = d.resolved_binary;
    if !easy_heavy(d) {
        return None;
    }
    let rest = match d.brier_contested {
        Some(b) => format!("; on the other {} it is {b:.3}", n - d.easy_calls),
        None => format!("; too few others ({}) to score apart", n - d.easy_calls),
    };
    Some(format!(
        "{} of your {n} graded calls ({:.0}%) were said at {:.0}% or more either way. Sure things lower a Brier score without showing much judgement{rest}",
        d.easy_calls,
        100.0 * d.easy_calls as f64 / n as f64,
        EASY_P * 100.0
    ))
}

/// How much a quiet test is worth at this record, in one sentence.
fn sensitivity_note(d: &ReportData) -> Option<String> {
    let r = d.sensitivity?;
    let (only, weight) = if r < 0.5 {
        ("only ", "so this silence says little")
    } else if r < 0.8 {
        ("only ", "so this silence is moderate evidence at best")
    } else {
        ("", "so an error that size would probably have shown")
    };
    Some(format!(
        "At your {} calls, this test catches a forecaster {:.0}% too extreme {only}{:.0}% of the time, {weight}",
        d.evidence_n,
        SENSITIVITY_SHRINK * 100.0,
        r * 100.0
    ))
}

fn pending_due_note(d: &ReportData) -> Option<String> {
    let (k, first, last) = d.evidence_pending?;
    let when = if first == last {
        format!("on {first}")
    } else {
        format!("between {first} and {last}")
    };
    Some(format!(
        "{k} resolved call(s) join the test {when}. It reads claims in due-date order, which is what keeps it valid however often you look, so a call counts once its due date has passed, however early it was resolved. Until then the numbers below describe your calls; they do not decide anything"
    ))
}

/// What the page rests on: the answered calls, and the number ranges where there are any.
fn graded_words(d: &ReportData) -> String {
    match (d.resolved_binary, d.resolved_numeric) {
        (n, 0) => format!("{n} resolved prediction(s)"),
        (0, m) => format!("{m} resolved number range(s)"),
        (n, m) => format!("{n} resolved prediction(s) and {m} number range(s)"),
    }
}

fn plain_summary(d: &ReportData) -> PlainSummary {
    let n = d.resolved_binary;
    // The one group that is proven off, and the number ranges, said wherever the calls taken together
    // prove nothing.
    let group = worst_group(d).map(|(row, e, way)| (untrusted::tag(&row.tag), e, way));
    let ranges = ranges_proven_off(d).is_some();
    let mut insights: Vec<Insight> = Vec::new();

    // — Honest sample? (resolution discipline) —
    if let Some(rd) = &d.resolution_discipline {
        let mut a = if d.verdict == Verdict::Withheld {
            format!(
                "No. {} of your {} settled call(s) {}, and every number leaves a voided call out and scores a reworded one as reworded, so what remains may be the calls that went your way.",
                d.voids.edited().0, d.voids.settled, d.voids.edited().1
            )
        } else if rd.open == 0 && d.voids.total == 0 {
            format!("Yes — you've graded every one of your {} call(s). This isn't a picture cherry-picked from only the predictions that went your way.", rd.resolved)
        } else if rd.open == 0 {
            format!(
                "You've graded every one of the {} call(s) still on the record.",
                rd.resolved
            )
        } else {
            format!(
                "You've graded {} of {} call(s) ({}). The {} still open aren't in the numbers below.",
                rd.resolved,
                rd.resolved + rd.open,
                pct(rd.resolution_rate),
                rd.open
            )
        };
        if d.voids.total > 0 && d.verdict != Verdict::Withheld {
            a.push_str(&format!(" You voided {} call(s)", d.voids.total));
            if d.voids.late > 0 {
                a.push_str(&format!(
                    ", {} of them after they came due, when you may already have known how they went.",
                    d.voids.late
                ));
            } else {
                a.push_str(". A void hides a miss whenever it is made, so past one in ten no verdict is read.");
            }
        }
        if let Some(note) = easy_note(d) {
            a.push_str(&format!(
                " Also, {}{}.",
                note[..1].to_lowercase(),
                &note[1..]
            ));
        }
        if rd.overdue > 0 {
            a.push_str(&format!(" Watch out: {} of those are past their due date — resolve them, or these scores quietly flatter you.", rd.overdue));
        }
        if let (Some(rb), Some(ob)) = (rd.resolved_boldness, rd.open_boldness) {
            if rd.boldness_differs {
                let dir = if ob > rb { "bolder" } else { "more cautious" };
                a.push_str(&format!(
                    " And the calls you left open are {dir} than the ones you graded, by more than chance, so the numbers below may not speak for all your calls."
                ));
            }
        }
        insights.push(Insight {
            label: "Is this an honest sample of your calls?",
            answer: a,
            jargon: "resolution discipline / selection bias",
        });
    }

    // — Sure vs right? (calibration) —
    //
    // Word and class come from `d.verdict` and nowhere else. They used to be read
    // off the confidence gap, in which over- and under-confidence cancel: a
    // ledger of 50 calls at 0.9 on coin flips plus 50 at 0.6 on sure things has a
    // gap of roughly −1e-15, and was therefore called "Well calibrated" while its
    // Brier skill was −0.520.
    let (verdict_word, verdict_class): (String, &'static str) = match d.verdict {
        Verdict::InsufficientData if ranges => ("Number ranges off".into(), "unknown"),
        Verdict::InsufficientData => ("Not enough data".into(), "unknown"),
        Verdict::Withheld => ("Withheld".into(), "unknown"),
        Verdict::Overconfident => ("Overconfident".into(), "over"),
        Verdict::Underconfident => ("Underconfident".into(), "under"),
        Verdict::BiasedYes => ("Leans yes".into(), "over"),
        Verdict::BiasedNo => ("Leans no".into(), "under"),
        Verdict::CalibratedButUninformative => ("Uninformative".into(), "uninformative"),
        Verdict::MiscalibratedBothWays => ("Miscalibrated".into(), "both"),
        Verdict::NoEvidenceOfMiscalibration if group.is_some() => {
            ("Off in one group".into(), "unknown")
        }
        Verdict::NoEvidenceOfMiscalibration if ranges => ("Number ranges off".into(), "unknown"),
        Verdict::NoEvidenceOfMiscalibration if signs_short_of_proof(d) => {
            ("Nothing proven yet".into(), "unknown")
        }
        // A quiet test that would miss most 30% errors is not a green light: the badge
        // and card showed "No miscalibration found" in green at a sensitivity of 4%.
        Verdict::NoEvidenceOfMiscalibration
            if d.sensitivity.is_some_and(|r| r < DIALED_MIN_SENSITIVITY) =>
        {
            ("Nothing found yet".into(), "unknown")
        }
        Verdict::NoEvidenceOfMiscalibration => ("No miscalibration found".into(), "good"),
    };
    if let (Some(conf), Some(acc)) = (d.mean_confidence, d.accuracy) {
        let core = format!(
            "On the calls you felt about {} sure of, you turned out right about {} of the time.",
            pct(conf),
            pct(acc)
        );
        let lesson = match d.verdict {
            Verdict::Overconfident => "You OVERSELL yourself — you sound more certain than you turn out to be, so shade your confidence down.",
            Verdict::Underconfident => "You UNDERSELL yourself — reality rewards you more than you claim, so when you feel fairly sure you can trust it more.",
            Verdict::BiasedYes => "You lean toward YES — you say things will happen more often than they do.",
            Verdict::BiasedNo => "You lean toward NO — you say things won't happen more often than turns out to be true.",
            Verdict::CalibratedButUninformative if right_on_average(d) => "Your confidence does not separate the calls that come true from the ones that don't — after correcting for level, every forecast you make carries the same information. That is the thing to fix first; how high or low you pitch the numbers barely matters until the ranking works.",
            Verdict::CalibratedButUninformative => "Your confidence does not separate the calls that come true from the ones that don't — after correcting for level, every forecast you make carries the same information. That is the thing to fix first.",
            Verdict::InsufficientData => "Too few graded calls to say whether that's luck or judgement.",
            Verdict::Withheld => "No reading is given. More than one in ten of the settled calls were voided, and the ones that get voided are the ones that went badly, so these numbers describe a record that has been tidied. Resolve a call when it answers, even when it went against you; a void is for a question that stopped making sense.",
            Verdict::MiscalibratedBothWays => "Your errors run BOTH ways — too sure at one end of your range and not sure enough at the other. They cancel in the average, so there is no single direction to shade: look at the reliability diagram to see where each half goes wrong.",
            Verdict::NoEvidenceOfMiscalibration if group.is_some() => "Over all of them together no error is proven, but one group is off: see below.",
            Verdict::NoEvidenceOfMiscalibration if signs_short_of_proof(d) => "There are signs that your confidence is off, and no proof yet: see below whether this is real.",
            Verdict::NoEvidenceOfMiscalibration if ranges => "Nothing in these calls shows your confidence is off. That is not the same as proof it's right, and your number ranges are another matter: see below.",
            Verdict::NoEvidenceOfMiscalibration => "Nothing in the record shows your confidence is off. That is not the same as proof it's right — the test can miss patterns, and a small record hides a lot.",
        };
        // A withheld verdict gives no reading, so it does not quote the accuracy
        // either: the figure is computed from a record that has been tidied.
        let answer = if d.verdict == Verdict::Withheld {
            lesson.to_string()
        } else {
            format!("{core} {lesson}")
        };
        insights.push(Insight {
            label: "When you say you're sure, should you be?",
            answer,
            jargon: "calibration verdict (CORP miscalibration + sequential evidence test)",
        });
    }

    // — Discrimination —
    let disc = match d.auc {
        None => "Everything you've logged so far turned out the same way, so there's nothing to sort yet.".to_string(),
        Some(_) if n < VERDICT_MIN_N => format!("Can't tell from {n} call(s) yet — sorting your good calls from your bad ones needs more answers before it means anything."),
        Some(a) if a >= 0.70 => "Yes — what you call likely comes true noticeably more often than what you call unlikely.".to_string(),
        Some(a) if a >= 0.55 => "Somewhat — your confidence points the right way, but not sharply.".to_string(),
        Some(_) => "Not really — your confidence isn't tracking which calls actually come true. Of everything here, that's the one most worth fixing.".to_string(),
    };
    if n > 0 {
        insights.push(Insight {
            label: "Can you tell your right calls from your wrong ones?",
            answer: disc,
            jargon: "discrimination (AUC)",
        });
    }

    // — Evidence (is the pattern real?) —
    if let Some(e) = d.eprocess {
        let en = d.evidence_n;
        let ev = if e >= EVIDENCE_ALARM {
            "Yes, it's real. Even though you check this every session, the pattern above is statistically solid — you can act on it.".to_string()
        } else if let Some((tag, e, way)) = &group {
            format!("For one group, yes: your '{tag}' calls are {way} (e-value {e:.0}, counted against the number of groups searched). For all your calls together it is not proven.")
        } else if en < VERDICT_MIN_N {
            format!(
                "Not yet answerable. Only {en} of your calls are in the test, and about {} more are needed before it can say anything either way.{}",
                VERDICT_MIN_N.saturating_sub(en),
                pending_due_note(d).map(|s| format!(" Note: {s}.")).unwrap_or_default()
            )
        } else if e >= RECAL_MIN_E {
            "Maybe — the signs are suggestive but not yet conclusive. Keep logging.".to_string()
        } else {
            let here = if ranges {
                "in your yes/no calls"
            } else {
                "here"
            };
            format!("No. Across {en} graded calls the test found no miscalibration. That is not proof you are calibrated — the test can miss patterns it isn't looking for — but nothing {here} is demonstrably off.")
        };
        insights.push(Insight {
            label: "Is any of this real, or a small-sample fluke?",
            answer: ev,
            jargon: "anytime-valid e-value",
        });
    }

    // — Headline score (Brier) —
    if let Some(b) = d.brier {
        let band = d
            .brier_ci
            .map(|(lo, hi)| {
                format!(
                    " Luck alone could place the true figure anywhere between {lo:.2} and {hi:.2}."
                )
            })
            .unwrap_or_default();
        let quality = if n < VERDICT_MIN_N {
            "Too few calls to judge it by."
        } else if b < 0.10 {
            "That's sharp."
        } else if b < 0.25 {
            "Better than a coin flip."
        } else if b <= 0.30 {
            "That's around coin-flip territory."
        } else {
            "Worse than a coin flip."
        };
        insights.push(Insight {
            label: "How good are your predictions overall?",
            answer: format!(
                "{b:.2} on the forecasting \"golf score\": 0 is a perfect prophet, 0.25 is a coin flip, lower is better. {quality}{band}"
            ),
            jargon: "Brier score",
        });
    }

    // — Numeric ranges (only if you've made any) —
    if let Some(num) = &d.numeric {
        let a = format!(
            "Meant to contain the true value {} of the time, they did {} of the time. Your number ranges {}",
            pct(num.nominal_coverage),
            pct(num.empirical_coverage),
            ranges_reading(num)
        );
        insights.push(Insight {
            label: "And your number ranges?",
            answer: a,
            jargon: "interval coverage",
        });
    }

    // A withheld verdict leaves only the two paragraphs that say why. Everything else
    // here (discrimination, the evidence test, the Brier score, interval coverage) is
    // a reading of the same tidied record, and printing it under "no verdict" would
    // hand back the verdict by another route.
    if d.verdict == Verdict::Withheld {
        insights.retain(|i| {
            i.jargon.starts_with("resolution discipline")
                || i.jargon.starts_with("calibration verdict")
        });
    }

    // — What to do — tailored to the verdict, then the earned correction, then n. —
    let mut actions: Vec<String> = Vec::new();
    if d.verdict == Verdict::Withheld {
        actions.push("Resolve the calls that have come due instead of voiding them. A void is for a question that stopped making sense before you knew the answer.".into());
    }
    match verdict_class {
        "under" => actions
            .push("Lean in a little when you feel sure — you tend to undersell yourself.".into()),
        "over" => {
            actions.push("Add slack and shade your confidence down — you tend to oversell.".into())
        }
        "both" => actions.push(
            "Your errors cancel: shading everything one way will not help. Compare your high-confidence and low-confidence calls separately — the reliability diagram shows which end is wrong.".into(),
        ),
        "uninformative" if right_on_average(d) => actions.push(
            "Spread your probabilities out — right now they don't distinguish the calls that come true from the ones that don't.".into(),
        ),
        "uninformative" => actions.push(
            "Give a high number only where something sets the call apart — right now your surer calls come true no more often than the rest.".into(),
        ),
        "good" if n >= VERDICT_CONFIDENT_N => actions
            .push("Nothing here needs correcting — keep logging so it stays that way.".into()),
        "good" => actions.push(
            "Nothing is demonstrably off yet. Keep logging: absence of evidence at this sample size is not evidence of calibration.".into(),
        ),
        _ => {}
    }
    if let Some((tag, _, way)) = &group {
        actions.push(format!(
            "Trust your '{tag}' calls least: there you are {way}, and that is proven."
        ));
    }
    let factor = d.numeric.as_ref().and_then(ranges_factor);
    if let Some(m) = factor.filter(|_| d.verdict != Verdict::Withheld) {
        actions.push(format!(
            "Make your number ranges about {m:.2} times as wide as you would."
        ));
    }
    let earned = d.eprocess.is_some_and(|e| e >= RECAL_MIN_E)
        && d.recalibration
            .as_ref()
            .is_some_and(|r| r.n >= RECAL_MIN_N && ((r.b - 1.0).abs() > 0.10 || r.a.abs() > 0.10));
    if earned {
        if let Some((p, q)) = d
            .recalibration
            .as_ref()
            .and_then(|r| r.examples.iter().find(|(p, _)| (*p - 0.7).abs() < 1e-9))
        {
            actions.push(format!(
                "A correction has earned its place: when you'd say {}, log about {} instead.",
                pct(*p),
                pct(*q)
            ));
        }
    }
    let judged = if n > 0 { n } else { d.resolved_numeric };
    if judged < VERDICT_MIN_N {
        let what = if n > 0 {
            "prediction(s)"
        } else {
            "number range(s)"
        };
        actions.push(format!(
            "Don't over-read {judged} {what} — keep logging and the picture sharpens."
        ));
    }
    actions.push("Before a costly or irreversible call, run `ana decide` to turn your confidence into a clear proceed / verify / abstain.".into());

    let headline = match d.verdict {
        Verdict::Withheld => format!(
            "No verdict: {} of your {} settled calls {}.",
            d.voids.edited().0, d.voids.settled, d.voids.edited().1
        ),
        Verdict::Underconfident => {
            "You undersell yourself — trust your sure calls more.".to_string()
        }
        Verdict::Overconfident => "You oversell yourself — add slack and shade down.".to_string(),
        Verdict::BiasedYes => {
            "You lean toward yes — you predict things happen more than they do.".to_string()
        }
        Verdict::BiasedNo => {
            "You lean toward no — you predict things don't happen more than holds up.".to_string()
        }
        Verdict::CalibratedButUninformative if right_on_average(d) => {
            "Right on average, but your confidence doesn't separate the good calls from the bad."
                .to_string()
        }
        Verdict::CalibratedButUninformative => {
            "Your confidence doesn't separate the good calls from the bad.".to_string()
        }
        Verdict::MiscalibratedBothWays => {
            "Miscalibrated in both directions at once — the errors cancel in the average."
                .to_string()
        }
        Verdict::NoEvidenceOfMiscalibration if group.is_some() => format!(
            "Your '{}' calls are really off. Over all your calls together nothing is proven.",
            group.as_ref().map_or("", |g| g.0.as_str())
        ),
        Verdict::NoEvidenceOfMiscalibration
            if n >= VERDICT_CONFIDENT_N
                && mcb_ratio(d).is_some_and(|r| r >= MCB_RATIO_NOTABLE) =>
        {
            format!(
                "The 'is it real' test is quiet, but the SIZE of your calibration error is {:.1}x its noise floor. The two checks disagree — worth watching, not settled.",
                mcb_ratio(d).unwrap_or(1.0)
            )
        }
        Verdict::NoEvidenceOfMiscalibration if signs_short_of_proof(d) => {
            "There are signs that your confidence is off, but no proof yet.".to_string()
        }
        Verdict::NoEvidenceOfMiscalibration if n >= VERDICT_CONFIDENT_N => format!(
            "Neither check finds your confidence off — which is not the same as proof that it is right.{}",
            sensitivity_note(d).map(|s| format!(" {s}.")).unwrap_or_default()
        ),
        Verdict::NoEvidenceOfMiscalibration => format!(
            "Nothing shows your confidence is off — but this is still a small record.{}",
            sensitivity_note(d).map(|s| format!(" {s}.")).unwrap_or_default()
        ),
        Verdict::InsufficientData if n == 0 && d.resolved_numeric > 0 => {
            "No yes/no call is graded yet, so your confidence cannot be read. Your number ranges can: see below.".to_string()
        }
        Verdict::InsufficientData => format!(
            "Too few resolved calls to read your calibration yet.{}",
            pending_due_note(d).map(|s| format!(" {s}.")).unwrap_or_default()
        ),
    };
    let headline = match d.verdict {
        Verdict::NoEvidenceOfMiscalibration if ranges => {
            format!("{headline} Your number ranges are off, though: see below.")
        }
        _ => headline,
    };
    let evidence_tag = match d.eprocess {
        _ if d.verdict == Verdict::Withheld => "verdict withheld",
        _ if n == 0 && d.resolved_numeric > 0 => "number ranges only",
        Some(e) if e >= EVIDENCE_ALARM => "evidence: solid",
        Some(e) if e >= RECAL_MIN_E => "evidence: suggestive",
        _ if d.evidence_n < VERDICT_MIN_N => "evidence: too few to tell",
        _ => "evidence: no miscalibration found",
    };
    let footer = format!(
        "{} resolved · {} · offline & local — nothing left your machine",
        d.resolved, evidence_tag
    );

    PlainSummary {
        headline,
        verdict_word,
        verdict_class,
        insights,
        actions,
        footer,
    }
}

// A calibration cat whose face is the state of your judgement. Its mood is chosen
// by a 0–100 calibration score — the calibration error over its noise floor, folded into
// four 25-point bands — so the agent's standing reads at a glance before a single number
// is parsed.
// Pure ASCII faces, no emoji: emoji width is font-dependent and misaligns or boxes
// in many terminals (and looks broken inside a Markdown code block). The mood NAME
// and gloss carry the meaning; the emoji legend lives only in prose docs.
const CAT_DIALED: &str = "   /\\_/\\\n  ( ^.^ ) <3\n   > ^ <";
const CAT_CLOSE: &str = "   /\\_/\\\n  ( o.o )\n   > . <";
const CAT_DRIFT: &str = "   /\\_/\\\n  ( ;_; )\n   > _ <";
const CAT_OFF: &str = "   /\\_/\\\n  ( @_@ )\n   >< ><";
const CAT_SLEEPY: &str = "   /\\_/\\\n  ( -.- )  zzz\n   > ~ <";

struct Mood {
    art: &'static str,
    name: &'static str,
    gloss: String,
}

/// A calibration error this far above its own noise floor scores 0/100. Roughly
/// the miscalibration of saying 90% to coin flips.
const MOOD_WORST_EXCESS: f64 = 0.10;

/// Pick the cat's mood from the **size of the calibration error**, measured
/// against the noise floor for a record of this size and shape, and from
/// [`ReportData::verdict`] for the wording.
///
/// It used to key off `|confidence gap|`, which is why a ledger with a 0.160
/// calibration error and a −0.520 skill score displayed `[DIALED IN] calibration
/// 100/100 · well calibrated`: its overconfident half and its underconfident half
/// cancelled to a gap of −1e-15. A cat is the most screenshot-able thing this
/// program produces, so it is the last place a cancelling statistic belongs.
fn mood(d: &ReportData) -> Mood {
    // Only DIALED IN asks "is it over the floor", and it may drop to NOTHING OFF YET one
    // look in twenty for a calibrated forecaster. That costs a friendlier name, never a
    // false reassurance; the other names follow the size of the error.
    let excess = match (d.mcb, d.mcb_null_q95) {
        (Some(m), Some(f)) => Some((m - f).max(0.0)),
        (Some(m), None) => Some(m.max(0.0)),
        _ => None,
    };
    // Whether something is off, for sure or by the signs. An error can be proven and still so small
    // that it rounds to nothing: 3 points at 2,400 calls were "NOTHING OFF YET, calibration
    // 100/100, miscalibrated both ways".
    let group_off = worst_group(d).is_some();
    let ranges_miss = ranges_proven_off(d).is_some();
    let off = signs_short_of_proof(d)
        || group_off
        || ranges_miss
        || !matches!(
            d.verdict,
            Verdict::NoEvidenceOfMiscalibration | Verdict::CalibratedButUninformative
        );
    let score = if matches!(d.verdict, Verdict::InsufficientData | Verdict::Withheld) {
        None
    } else {
        let best = if off { 99.0_f64 } else { 100.0 };
        excess.map(|e| best.min((100.0 * (1.0 - (e / MOOD_WORST_EXCESS).min(1.0))).round()) as u32)
    };
    let dir = match d.verdict {
        Verdict::InsufficientData if d.resolved_binary == 0 && d.resolved_numeric > 0 => {
            "no yes/no call graded yet"
        }
        Verdict::InsufficientData => "not enough graded calls to judge yet",
        Verdict::Withheld => "verdict withheld — more than one in ten settled calls were voided",
        Verdict::Overconfident => "overconfident — you oversell",
        Verdict::Underconfident => "underconfident — you undersell",
        Verdict::BiasedYes => "leans yes — you over-predict that things happen",
        Verdict::BiasedNo => "leans no — you over-predict that things don't",
        Verdict::CalibratedButUninformative => "your confidence sorts nothing — fix that first",
        Verdict::NoEvidenceOfMiscalibration if group_off => "one group of calls is off for sure",
        Verdict::NoEvidenceOfMiscalibration if ranges_miss => {
            "no miscalibration found in your yes/no calls, but your number ranges are off"
        }
        Verdict::NoEvidenceOfMiscalibration => "no miscalibration found",
        Verdict::MiscalibratedBothWays => {
            "miscalibrated both ways — the errors cancel in the average"
        }
    };
    // The face always follows the size of the calibration error; only the NAME
    // changes when the forecasts sort nothing. An inverted forecaster — 0.95s
    // that never happen, 0.05s that always do — is uninformative AND badly
    // miscalibrated, and should not get a gentle face just because the headline
    // finding is about ranking.
    let (art, band) = match score {
        None => (CAT_SLEEPY, "WARMING UP"),
        // "DIALED IN" is the same claim the words "well calibrated" used to make,
        // so it answers to the same bar: absence of evidence at 24 graded calls is
        // not evidence of calibration, and neither is a quiet e-process while the
        // calibration error sits above its own noise floor. Measured: 11 points
        // overconfident at n = 160 scored 90/100 and drew the happiest face in the
        // program while MCB was twice the floor. The friendliest cat answers to
        // BOTH instruments.
        // And, measured again on 0.5.0: 10 points overconfident at n = 120, MCB 1.13x
        // the floor, a test with a 15% chance of seeing it, drew "DIALED IN 99/100".
        // The bar the comment above states is "not above its floor", so that is the
        // test, and the test must have been able to see an error: past 80% for one
        // 30% too extreme.
        Some(s)
            if s >= 75
                && !off
                && d.evidence_n >= VERDICT_CONFIDENT_N
                && mcb_ratio(d).is_none_or(|r| r <= 1.0)
                && d.sensitivity.is_none_or(|r| r >= DIALED_MIN_SENSITIVITY)
                && !easy_heavy(d) =>
        {
            (CAT_DIALED, "DIALED IN")
        }
        Some(s) if s >= 75 && !off => (CAT_CLOSE, "NOTHING OFF YET"),
        Some(s) if s >= 50 => (CAT_CLOSE, "CLOSE"),
        Some(s) if s >= 25 => (CAT_DRIFT, "DRIFTING"),
        Some(_) => (CAT_OFF, "WAY OFF"),
    };
    let (art, name) = match d.verdict {
        Verdict::InsufficientData => (CAT_SLEEPY, "WARMING UP"),
        Verdict::Withheld => (CAT_SLEEPY, "WITHHELD"),
        Verdict::CalibratedButUninformative => (art, "UNINFORMATIVE"),
        _ => (art, band),
    };
    // A score out of 100 beside a test that could not have seen the error reads as a
    // grade it has not earned, so below even odds of catching one it is not printed.
    let blind = d.sensitivity.is_some_and(|r| r < 0.5);
    let gloss = match score {
        Some(_) if blind && group_off => dir.to_string(),
        Some(_) if blind => {
            format!("{dir}, but at this record the test would miss most errors of 30%")
        }
        Some(s) if easy_heavy(d) => format!(
            "calibration {s}/100 · {dir} · {:.0}% of it near-certain calls",
            100.0 * d.easy_calls as f64 / d.resolved_binary.max(1) as f64
        ),
        Some(s) => format!("calibration {s}/100 · {dir}"),
        None => dir.to_string(),
    };
    Mood { art, name, gloss }
}

/// The report in plain English — for a developer skimming, or a newcomer who has
/// never heard of a Brier score. A rendering of the same `ReportData`; it computes
/// nothing.
pub fn render_plain(
    ledger: &Ledger,
    tag_filter: Option<&str>,
    bins: usize,
    today: NaiveDate,
) -> String {
    let d = ReportData::compute(ledger, tag_filter, bins, today);
    let mut out = String::new();
    let scope = d
        .tag
        .as_deref()
        .map(|t| format!("  [tag: {t}]"))
        .unwrap_or_default();
    let title = format!("ANAMNESIS — your judgement, in plain English{scope}");
    let _ = writeln!(out, "\n{title}");
    let _ = writeln!(out, "{}", "=".repeat(title.chars().count()));

    if d.is_empty() {
        let scope = d
            .tag
            .as_ref()
            .map(|t| format!(" tagged '{t}'"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "\nNothing to reflect yet{scope}. You have {} open prediction(s) but none resolved.\nLog a belief with `ana add`, then `ana resolve` it once you find out — the\nmirror needs something to reflect.\n",
            d.open
        );
        return out;
    }

    let m = mood(&d);
    let _ = writeln!(out, "\n{}", m.art);
    let _ = writeln!(out, "  [{}]  {}", m.name, m.gloss);

    let s = plain_summary(&d);
    let _ = writeln!(out, "\n{}", s.headline);
    let _ = writeln!(out, "Based on {}.", graded_words(&d));
    if !d.so_far.is_empty() && d.verdict != Verdict::Withheld {
        let calls: Vec<String> = d
            .so_far
            .iter()
            .map(|g| {
                format!(
                    "[{}] {}, {}",
                    g.id,
                    chance(g.prob),
                    if g.came_true { "came true" } else { "didn't" }
                )
            })
            .collect();
        let _ = writeln!(
            out,
            "Your graded calls so far, newest first: {}.",
            calls.join("; ")
        );
    }
    for ins in &s.insights {
        let _ = writeln!(out, "\n{}", ins.label);
        let _ = writeln!(out, "{}", wrap(&ins.answer, 74, "  "));
        let _ = writeln!(out, "  ↳ technical name: {}", ins.jargon);
    }
    let _ = writeln!(out, "\nSo what should you do?");
    for act in &s.actions {
        let _ = writeln!(out, "{}", wrap(act, 72, "    ").replacen("    ", "  • ", 1));
    }
    let _ = writeln!(out, "\n{}\n", s.footer);
    out
}

/// The editorial CSS for the calibration card — verbatim from the Claude Design
/// handoff (`Calibration Card.template.html`), with the single severity-driven
/// `--accent-seed` left as `__ACCENT__` for substitution. Inline only: no fonts,
/// scripts, or network; light + dark via `prefers-color-scheme`.
const CARD_CSS: &str = r#"  /* ============================================================
     ANAMNESIS · CALIBRATION CARD
     One file. Inline CSS only. No fonts, no scripts, no network.
     Opens offline by double-click. A mirror, not a dashboard.
     ============================================================ */

  :root {
    color-scheme: light dark;

    /* --- the one value driven by the verdict's severity --- */
    --accent-seed: __ACCENT__;         /* e.g. #1565c0 */
    --accent: var(--accent-seed);

    /* --- light palette (paper & ink) --- */
    --paper:    #efece4;   /* page behind the card */
    --card:     #fbfaf6;   /* the card surface     */
    --ink:      #1d1b16;   /* primary text         */
    --ink-soft: #3f3c34;   /* answers, body        */
    --muted:    #75716a;   /* captions, labels     */
    --faint:    #a39e93;   /* technical terms      */
    --hairline: #e2ddd2;   /* rules & ticks        */
    --shadow:   0 1px 2px rgba(40,34,20,.05), 0 18px 50px -28px rgba(40,34,20,.30);

    /* --- type --- */
    --serif: "Iowan Old Style", "Palatino Linotype", Palatino, "Book Antiqua", Georgia, "Times New Roman", serif;
    --sans: system-ui, -apple-system, "Segoe UI", Roboto, Helvetica, Arial, sans-serif;
    --mono: ui-monospace, "SF Mono", "JetBrains Mono", Menlo, Consolas, "Liberation Mono", monospace;
  }

  @media (prefers-color-scheme: dark) {
    :root {
      --paper:    #0f1012;
      --card:     #16181b;
      --ink:      #eae6dd;
      --ink-soft: #c4c0b6;
      --muted:    #8f8b81;
      --faint:    #6a665e;
      --hairline: #2a2c30;
      --shadow:   0 1px 2px rgba(0,0,0,.4), 0 24px 60px -30px rgba(0,0,0,.7);
      /* lift the accent off the dark ground so it reads as light */
      --accent: color-mix(in oklab, var(--accent-seed), white 30%);
    }
  }

  * { box-sizing: border-box; }

  html, body { margin: 0; }

  body {
    background: var(--paper);
    color: var(--ink);
    font-family: var(--sans);
    font-size: 16px;
    line-height: 1.5;
    -webkit-font-smoothing: antialiased;
    text-rendering: optimizeLegibility;
    min-height: 100vh;
    display: flex;
    align-items: flex-start;
    justify-content: center;
    padding: clamp(16px, 5vw, 64px);
  }

  .card {
    width: 100%;
    max-width: 660px;
    background: var(--card);
    border: 1px solid var(--hairline);
    border-radius: 7px;
    box-shadow: var(--shadow);
    overflow: hidden;
    position: relative;
  }

  /* the severity colour as a quiet spine across the top edge */
  .card::before {
    content: "";
    position: absolute;
    inset: 0 0 auto 0;
    height: 3px;
    background: var(--accent);
    opacity: .9;
  }

  .inner {
    padding: clamp(30px, 6.5vw, 60px) clamp(26px, 6vw, 60px) clamp(28px, 5vw, 48px);
  }

  /* ---------- masthead ---------- */
  .masthead {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 16px;
    margin-bottom: clamp(30px, 6vw, 52px);
  }
  .wordmark {
    font-family: var(--serif);
    font-size: 16px;
    letter-spacing: .02em;
    color: var(--ink);
  }
  .wordmark .dot { color: var(--accent); }
  .kicker {
    font-family: var(--sans);
    font-size: 11px;
    font-weight: 600;
    letter-spacing: .22em;
    text-transform: uppercase;
    color: var(--muted);
  }

  /* ---------- verdict + headline ---------- */
  .verdict {
    font-family: var(--serif);
    font-weight: 600;
    color: var(--accent);
    font-size: clamp(40px, 9.5vw, 66px);
    line-height: .98;
    letter-spacing: -.018em;
    margin: 0;
  }
  .headline {
    font-family: var(--serif);
    font-weight: 400;
    color: var(--ink);
    font-size: clamp(20px, 4.1vw, 27px);
    line-height: 1.34;
    letter-spacing: -.005em;
    max-width: 30ch;
    text-wrap: balance;
    margin: clamp(18px, 3.5vw, 26px) 0 0;
  }

  /* ---------- a hairline rule ---------- */
  .rule {
    height: 1px;
    background: var(--hairline);
    border: 0;
    margin: clamp(30px, 6vw, 46px) 0;
  }

  /* ---------- brier stat ---------- */
  .stat-label {
    font-size: 11px;
    font-weight: 600;
    letter-spacing: .2em;
    text-transform: uppercase;
    color: var(--muted);
    margin-bottom: 10px;
  }
  .brier {
    display: flex;
    align-items: baseline;
    gap: 18px;
    flex-wrap: wrap;
  }
  .brier-num {
    font-family: var(--sans);
    font-weight: 600;
    font-size: clamp(46px, 11vw, 64px);
    line-height: 1;
    letter-spacing: -.03em;
    color: var(--ink);
    font-variant-numeric: tabular-nums lining-nums;
  }
  .brier-caption {
    font-size: 13.5px;
    line-height: 1.45;
    color: var(--muted);
    max-width: 30ch;
  }

  /* ---------- confidence gauge ---------- */
  .gauge {
    margin-top: clamp(26px, 5vw, 38px);
    --pos: 50%;
  }
  .gauge-track {
    position: relative;
    height: 30px;
  }
  /* the baseline */
  .gauge-track::before {
    content: "";
    position: absolute;
    left: 0; right: 0; top: 50%;
    height: 2px;
    transform: translateY(-50%);
    background: var(--hairline);
    border-radius: 2px;
  }
  /* the "calibrated" reference at centre */
  .gauge-center {
    position: absolute;
    left: 50%; top: 50%;
    width: 1px; height: 22px;
    transform: translate(-50%, -50%);
    background: var(--faint);
  }
  /* the marker: a plumb line + dot, in the accent */
  .gauge-marker {
    position: absolute;
    left: var(--pos); top: 50%;
    transform: translate(-50%, -50%);
    width: 2px; height: 26px;
    background: var(--accent);
    border-radius: 2px;
  }
  .gauge-marker::after {
    content: "";
    position: absolute;
    left: 50%; top: 50%;
    width: 13px; height: 13px;
    transform: translate(-50%, -50%);
    background: var(--accent);
    border-radius: 50%;
    box-shadow: 0 0 0 4px var(--card);
  }
  .gauge-labels {
    display: grid;
    grid-template-columns: 1fr auto 1fr;
    margin-top: 12px;
    font-size: 11px;
    font-weight: 600;
    letter-spacing: .14em;
    text-transform: uppercase;
    color: var(--muted);
  }
  .gauge-labels span:nth-child(1) { text-align: left; }
  .gauge-labels span:nth-child(2) { text-align: center; color: var(--faint); }
  .gauge-labels span:nth-child(3) { text-align: right; }

  /* ---------- insight list ---------- */
  .insights {
    display: flex;
    flex-direction: column;
  }
  .insight {
    padding: clamp(22px, 4vw, 30px) 0;
    border-top: 1px solid var(--hairline);
  }
  .insight:first-child { border-top: 0; padding-top: 0; }
  .insight:last-child  { padding-bottom: 0; }
  .insight-q {
    font-family: var(--serif);
    font-size: clamp(18px, 3.4vw, 21px);
    font-weight: 600;
    line-height: 1.3;
    letter-spacing: -.005em;
    color: var(--ink);
    margin: 0;
    text-wrap: pretty;
  }
  .insight-a {
    font-family: var(--sans);
    font-size: 15.5px;
    line-height: 1.6;
    color: var(--ink-soft);
    margin: 10px 0 0;
    max-width: 56ch;
    text-wrap: pretty;
  }
  .insight-term {
    font-family: var(--mono);
    font-size: 11.5px;
    letter-spacing: .01em;
    color: var(--faint);
    margin: 12px 0 0;
  }

  /* ---------- what to do ---------- */
  .todo-label {
    font-size: 11px;
    font-weight: 600;
    letter-spacing: .2em;
    text-transform: uppercase;
    color: var(--muted);
    margin-bottom: clamp(16px, 3vw, 22px);
  }
  .actions {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .actions li {
    position: relative;
    padding-left: 26px;
    font-size: 16.5px;
    line-height: 1.5;
    color: var(--ink);
    max-width: 54ch;
    text-wrap: pretty;
  }
  .actions li::before {
    content: "";
    position: absolute;
    left: 4px; top: .62em;
    width: 6px; height: 6px;
    border-radius: 50%;
    background: var(--accent);
  }

  /* ---------- footer ---------- */
  .footer {
    margin-top: clamp(30px, 6vw, 46px);
    padding-top: clamp(20px, 4vw, 26px);
    border-top: 1px solid var(--hairline);
    font-size: 12.5px;
    line-height: 1.6;
    color: var(--muted);
    letter-spacing: .005em;
  }

  @media (max-width: 480px) {
    .masthead { flex-direction: column; gap: 6px; }
  }
"#;

/// A self-contained, offline HTML calibration card — the Claude Design "mirror"
/// rendered for real from this report. One file, inline CSS only, zero
/// JS/fonts/network; opens by double-click; light **and** dark. Your ledger never
/// leaves your machine. Built from the same `plain_summary` prose as the text view
/// so the two can't drift — Brier is the headline stat here, so it is dropped from
/// the insight list, exactly as the design lays it out.
pub fn render_html(
    ledger: &Ledger,
    tag_filter: Option<&str>,
    bins: usize,
    today: NaiveDate,
) -> String {
    let d = ReportData::compute(ledger, tag_filter, bins, today);
    let summary = (!d.is_empty()).then(|| plain_summary(&d));

    // Verdict + accent are defined even for an empty ledger.
    let (verdict_word, verdict_class): (String, &str) = match &summary {
        Some(s) => (s.verdict_word.clone(), s.verdict_class),
        None => ("Not enough data".to_string(), "unknown"),
    };
    let accent = match verdict_class {
        "under" => "#1565c0",
        "over" => "#c62828",
        "uninformative" => "#ef6c00",
        "both" => "#c62828",
        "good" => "#2e7d32",
        _ => "#757575",
    };
    let severity_class = match verdict_class {
        "under" => "underconfident",
        "over" => "overconfident",
        "uninformative" => "uninformative",
        "both" => "miscalibrated",
        // Not "well-calibrated": this token names a verdict of *no evidence found*,
        // and nothing downstream should be able to read calibration into it. No
        // stylesheet keys off this value.
        "good" => "no-miscalibration-found",
        _ => "not-enough-data",
    };

    let mut b = String::new();
    b.push_str(&format!(
        "<main class=\"card\" data-severity=\"{severity_class}\">\n    <div class=\"inner\">\n\
      <header class=\"masthead\">\n        <span class=\"wordmark\">Anamnesis<span class=\"dot\">.</span></span>\n        <span class=\"kicker\">Calibration</span>\n      </header>\n\
      <h1 class=\"verdict\">{}</h1>\n",
        esc(&verdict_word)
    ));

    match &summary {
        None => {
            b.push_str("      <p class=\"headline\">Log a belief and resolve it once you know — the mirror needs something to reflect.</p>\n");
            b.push_str(&format!(
                "      <p class=\"footer\">{} open · 0 resolved · offline &amp; local — nothing left your machine</p>\n",
                d.open
            ));
        }
        Some(s) => {
            b.push_str(&format!(
                "      <p class=\"headline\">{}</p>\n      <hr class=\"rule\" />\n",
                esc(&s.headline)
            ));
            // Brier headline stat + gauge. The design's scale: gauge_pos = 50 + gap·100
            // (so a −0.17 gap sits at 33, left of the calibrated centre).
            // Under a withheld verdict no score is shown, and no gauge.
            if let Some(brier) = d.brier.filter(|_| d.verdict != Verdict::Withheld) {
                b.push_str(&format!(
                    "      <div>\n        <div class=\"stat-label\">Brier score</div>\n        <div class=\"brier\">\n          <span class=\"brier-num\">{brier:.2}</span>\n          <span class=\"brier-caption\">forecasting golf score — 0 perfect, 0.25 coin-flip, lower better</span>\n        </div>\n"
                ));
                if let Some(gap) = d.confidence_gap {
                    let pos = (50.0 + gap * 100.0).clamp(3.0, 97.0);
                    b.push_str(&format!(
                        "        <div class=\"gauge\" style=\"--pos: {pos:.0}%\">\n          <div class=\"gauge-track\">\n            <span class=\"gauge-center\"></span>\n            <span class=\"gauge-marker\"></span>\n          </div>\n          <div class=\"gauge-labels\">\n            <span>Undersell</span>\n            <span>Calibrated</span>\n            <span>Oversell</span>\n          </div>\n        </div>\n"
                    ));
                }
                b.push_str("      </div>\n      <hr class=\"rule\" />\n");
            }
            // Insights — Brier is the headline stat above, so leave it out of the list.
            let items: Vec<&Insight> = s
                .insights
                .iter()
                .filter(|i| i.jargon != "Brier score")
                .collect();
            if !items.is_empty() {
                b.push_str("      <section class=\"insights\">\n");
                for i in &items {
                    b.push_str(&format!(
                        "        <article class=\"insight\">\n          <p class=\"insight-q\">{}</p>\n          <p class=\"insight-a\">{}</p>\n          <p class=\"insight-term\">{}</p>\n        </article>\n",
                        esc(i.label),
                        esc(&i.answer),
                        esc(i.jargon)
                    ));
                }
                b.push_str("      </section>\n      <hr class=\"rule\" />\n");
            }
            // What to do.
            if !s.actions.is_empty() {
                b.push_str(
                    "      <div class=\"todo-label\">What to do</div>\n      <ul class=\"actions\">\n",
                );
                for a in &s.actions {
                    b.push_str(&format!("        <li>{}</li>\n", esc(a)));
                }
                b.push_str("      </ul>\n");
            }
            b.push_str(&format!(
                "      <p class=\"footer\">{}</p>\n",
                esc(&s.footer)
            ));
        }
    }

    b.push_str("    </div>\n  </main>");

    let css = CARD_CSS.replace("__ACCENT__", accent);
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\" />\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\" />\n<title>Anamnesis — Calibration Card</title>\n<style>\n{css}</style>\n</head>\n<body>\n  {b}\n</body>\n</html>\n"
    )
}

/// An embeddable 400×100 README badge — the SVG cousin of the card: verdict word,
/// Brier, and the same undersell↔oversell gauge. Verbatim from the Claude Design
/// `badge.template.svg`; every colour is a presentation attribute (not CSS) so it
/// survives GitHub's SVG sanitizer. Gauge marker at `gauge_x = 28 + 344·pos/100`,
/// the same `pos = 50 + gap·100` scale as the card.
pub fn render_badge_svg(
    ledger: &Ledger,
    tag_filter: Option<&str>,
    bins: usize,
    today: NaiveDate,
) -> String {
    let d = ReportData::compute(ledger, tag_filter, bins, today);
    let summary = (!d.is_empty()).then(|| plain_summary(&d));
    let (verdict_word, verdict_class): (String, &str) = match &summary {
        Some(s) => (s.verdict_word.clone(), s.verdict_class),
        None => ("Not enough data".to_string(), "unknown"),
    };
    let accent = match verdict_class {
        "under" => "#1565c0",
        "over" => "#c62828",
        "good" => "#2e7d32",
        _ => "#757575",
    };
    // A badge is shown to others: under a withheld verdict it gives no score and sets no gauge.
    let read = d.verdict != Verdict::Withheld;
    let brier = d
        .brier
        .filter(|_| read)
        .map(|b| format!("{b:.2}"))
        .unwrap_or_else(|| "—".into());
    let pos = (50.0 + d.confidence_gap.unwrap_or(0.0) * 100.0).clamp(3.0, 97.0);
    let gauge_x = 28.0 + 344.0 * pos / 100.0;
    let marker = if read {
        format!(
            r##"
  <line class="mark" x1="{gauge_x:.1}" y1="57" x2="{gauge_x:.1}" y2="75" stroke="{accent}" stroke-width="2" stroke-linecap="round"></line>
  <circle class="dot" cx="{gauge_x:.1}" cy="66" r="5" fill="{accent}" stroke="#fbfaf6" stroke-width="3"></circle>"##
        )
    } else {
        String::new()
    };
    let v = esc(&verdict_word);
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="100" viewBox="0 0 400 100" role="img" aria-label="Anamnesis calibration: {v}, Brier {brier}">
  <title>Anamnesis calibration — {v} · Brier {brier}</title>

  <clipPath id="r"><rect x="1" y="1" width="398" height="98" rx="11"></rect></clipPath>
  <rect class="card" x="1" y="1" width="398" height="98" rx="11" fill="#fbfaf6" stroke="#e2ddd2"></rect>
  <g clip-path="url(#r)"><rect class="spine" x="0" y="0" width="5" height="100" fill="{accent}"></rect></g>

  <text class="verdict" x="28" y="40" fill="{accent}" font-family="&#39;Iowan Old Style&#39;,Palatino,Georgia,&#39;Times New Roman&#39;,serif" font-size="25" font-weight="600">{v}</text>
  <text class="lab" x="372" y="24" text-anchor="end" fill="#75716a" font-family="system-ui,-apple-system,&#39;Segoe UI&#39;,Roboto,sans-serif" font-size="9.5" font-weight="600" letter-spacing="2">BRIER</text>
  <text class="brier" x="372" y="45" text-anchor="end" fill="#1d1b16" font-family="system-ui,-apple-system,&#39;Segoe UI&#39;,Roboto,sans-serif" font-size="26" font-weight="600" letter-spacing="-1">{brier}</text>

  <line class="track" x1="28" y1="66" x2="372" y2="66" stroke="#e2ddd2" stroke-width="2" stroke-linecap="round"></line>
  <line class="center" x1="200" y1="59" x2="200" y2="73" stroke="#a39e93" stroke-width="1"></line>{marker}

  <text class="foot" x="28" y="90" fill="#75716a" font-family="system-ui,-apple-system,&#39;Segoe UI&#39;,Roboto,sans-serif" font-size="11" letter-spacing="0.3">anamnesis · calibration · offline &amp; local</text>
</svg>
"##
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Claim, Forecast, NumericForecast, Outcome, Resolution};
    use chrono::{TimeZone, Utc};

    fn now() -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2025, 1, 1, 12, 0, 0).unwrap()
    }

    /// Fixed "today" for deterministic reports (overdue is relative to this).
    fn td() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()
    }

    fn binary(id: &str, prob: f64, happened: bool, tags: &[&str]) -> Claim {
        Claim {
            id: id.into(),
            statement: format!("claim {id}"),
            created_at: now(),
            // A past due date, so the claim enters the evidence sequence. The
            // sequential test orders by resolve-by precisely because that date is
            // chosen before the outcome is known.
            horizon_days: None,
            resolve_by: Some(NaiveDate::from_ymd_opt(2025, 6, 1).unwrap()),
            tags: tags.iter().map(|s| s.to_string()).collect(),
            kind: crate::model::ClaimKind::Binary,
            stake: 1.0,
            forecasts: vec![Forecast {
                at: now(),
                prob: Some(prob),
                interval: None,
                because: None,
            }],
            resolution: Some(Resolution {
                at: now(),
                outcome: Some(if happened {
                    Outcome::True
                } else {
                    Outcome::False
                }),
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
        }
    }

    fn numeric(id: &str, low: f64, high: f64, level: f64, value: f64) -> Claim {
        Claim {
            id: id.into(),
            statement: format!("num {id}"),
            created_at: now(),
            horizon_days: None,
            resolve_by: None,
            tags: vec![],
            kind: crate::model::ClaimKind::Numeric,
            stake: 1.0,
            forecasts: vec![Forecast {
                at: now(),
                prob: None,
                interval: Some(NumericForecast { low, high, level }),
                because: None,
            }],
            resolution: Some(Resolution {
                at: now(),
                outcome: None,
                value: Some(value),
                note: None,
                resolved_by: None,
            }),
            void: None,
            check: None,
            check_fails: None,
            failed_tests: None,
            extra: Default::default(),
            amendments: Vec::new(),
        }
    }

    /// A fourth name that failed in every run is not in the record, and the list may not read as if it
    /// were all there is.
    #[test]
    fn what_is_not_kept_of_a_run_is_not_passed_over() {
        let failed = |id: &str, more: usize| {
            let mut c = binary(id, 0.8, false, &["kind:tests-pass", "project:shop"]);
            let names = ["a", "b", "c"].map(String::from).to_vec();
            c.failed_tests = Some(crate::model::FailedTests { names, more });
            c
        };
        let page = |more: [usize; 3]| {
            let claims = ["x", "y", "z"]
                .iter()
                .zip(more)
                .map(|(id, more)| failed(id, more));
            let ledger = Ledger {
                claims: claims.collect(),
                ..Ledger::default()
            };
            render(&ledger, None, 10, td())
        };
        let head = "\n  Failed most      by name, of 3 failed runs whose output named what failed";
        let text = page([0, 0, 0]);
        assert!(text.contains(&format!("{head}\n")), "{text}");
        let text = page([0, 1, 0]);
        assert!(
            text.contains(&format!("{head} (three names a run are kept)\n")),
            "{text}"
        );
    }

    /// One chore that fails again and again is another lesson than a dozen mistakes, and the score
    /// cannot tell them apart.
    #[test]
    fn what_fails_again_and_again_is_named() {
        let failed = |id: &str, project: &str, happened: bool, names: &[&str]| {
            let mut c = binary(id, 0.8, happened, &["kind:tests-pass", project]);
            c.failed_tests = (!names.is_empty()).then(|| crate::model::FailedTests {
                names: names.iter().map(|n| n.to_string()).collect(),
                more: 0,
            });
            c
        };
        let mut claims = vec![
            failed("a", "project:shop", false, &["docs <counts>", "adds"]),
            failed("b", "project:shop", false, &["docs <counts>"]),
            // The same name in one run three times, as only a forged ledger has it, is one run.
            failed("c", "project:shop", false, &["rounds", "rounds", "rounds"]),
            // Another project's test of the same name is another test.
            failed("d", "project:till", false, &["docs <counts>"]),
            // A failure that was wanted, and a run whose output named nothing.
            failed("e", "project:shop", true, &["docs <counts>"]),
            failed("f", "project:shop", false, &[]),
        ];
        let page = |claims: &[Claim]| {
            let ledger = Ledger {
                claims: claims.to_vec(),
                ..Ledger::default()
            };
            (
                render(&ledger, None, 10, td()),
                ReportData::compute(&ledger, None, 10, td()).failed_most,
            )
        };
        let (text, most) = page(&claims);
        assert!(!text.contains("Failed most") && most.is_none(), "{text}");

        claims.push(failed(
            "g",
            "project:shop",
            false,
            &["adds", "docs <counts>"],
        ));
        let (text, most) = page(&claims);
        let told = "\n  Failed most      by name, of 5 failed runs whose output named what failed\n       3  docs ‹counts›  (shop)\n";
        assert!(text.contains(told), "{text}");
        assert!(!text.contains("adds"), "twice is not often:\n{text}");
        let most = serde_json::to_value(most).unwrap();
        assert_eq!(
            most,
            serde_json::json!({"runs": 5, "cut": false, "tests": [{"name": "docs ‹counts›", "project": "shop", "runs": 3}]})
        );
    }

    #[test]
    fn empty_ledger_renders_guidance() {
        let r = render(&Ledger::default(), None, 10, td());
        assert!(r.contains("No resolved claims yet"));
        // JSON of an empty ledger is still well-formed with null metrics.
        let j = render_json(&Ledger::default(), None, 10, td());
        let v: serde_json::Value = serde_json::from_str(&j).unwrap();
        assert_eq!(v["resolved"], 0);
        assert!(v["brier"].is_null());
    }

    /// Rows of (chance given, calls, how many came true), the hits spread evenly and the rows taken
    /// in turn, so that the evidence test meets no run of luck.
    fn rows(rows: &[(f64, usize, usize)]) -> Ledger {
        let mut claims = Vec::new();
        for i in 0..rows.iter().map(|r| r.1).max().unwrap() {
            for (k, &(prob, n, hits)) in rows.iter().enumerate() {
                if i < n {
                    let came_true = i * hits / n != (i + 1) * hits / n;
                    claims.push(binary(&format!("{i:05}{k}"), prob, came_true, &[]));
                }
            }
        }
        Ledger {
            claims,
            ..Default::default()
        }
    }

    /// The plain report on one line, so that a sentence can be looked for whatever the wrapping.
    fn plain_line(ledger: &Ledger) -> String {
        let page = render_plain(ledger, None, 10, td());
        page.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// The rich report judged the order of six calls, and the plain one said of the same six that it
    /// could not tell.
    #[test]
    fn no_view_judges_the_order_of_fewer_than_twenty_calls() {
        for (n, judged) in [(6, false), (12, false), (19, false), (20, true)] {
            let sure = usize::div_ceil(n, 2);
            let ledger = rows(&[(0.9, sure, sure), (0.6, n - sure, 0)]);
            let rich = render(&ledger, None, 10, td());
            assert!(rich.contains("surest half 0%"), "{n}: {rich}");
            assert_eq!(rich.contains("go wrong less often"), judged, "{n}: {rich}");
            let plain = plain_line(&ledger);
            assert_eq!(plain.contains("Can't tell from"), !judged, "{n}: {plain}");
            assert_eq!(plain.contains("Don't over-read"), !judged, "{n}: {plain}");
        }
    }

    /// Between "nothing found" and "found" lie signs that prove nothing yet. The plain report said
    /// over them that nothing needs correcting, and in the next line gave a correction.
    #[test]
    fn signs_short_of_proof_are_not_called_nothing() {
        const NOTHING: [&str; 7] = [
            "Nothing found yet",
            "Nothing here needs correcting",
            "Nothing in the record shows",
            "Neither check finds",
            "NOTHING OFF YET",
            "DIALED IN",
            "No miscalibration found",
        ];
        for (ledger, by_the_test, by_the_size) in [
            // So few that the test would miss most errors, which is no reason to pass over the signs.
            (rows(&[(0.75, 20, 9)]), true, true),
            (rows(&[(0.9, 60, 48)]), true, true),
            (five_points_high(60), true, false),
            (
                rows(&[(0.3, 100, 18), (0.5, 100, 62), (0.7, 100, 58)]),
                false,
                true,
            ),
        ] {
            let d = ReportData::compute(&ledger, None, 10, td());
            assert_eq!(d.verdict, Verdict::NoEvidenceOfMiscalibration);
            assert_eq!(d.eprocess.unwrap() >= RECAL_MIN_E, by_the_test);
            assert_eq!(mcb_ratio(&d).unwrap() >= MCB_RATIO_NOTABLE, by_the_size);
            let page = plain_line(&ledger) + &render_badge_svg(&ledger, None, 10, td());
            for said in NOTHING {
                assert!(!page.contains(said), "{said}: {page}");
            }
            assert!(page.contains("There are signs"), "{page}");
            let corrected = page.contains("A correction has earned its place");
            assert_eq!(corrected, by_the_test, "{page}");
        }
        // Where there are none, it is said as before.
        let quiet = plain_line(&rows(&[(0.9, 100, 90), (0.1, 100, 10), (0.5, 100, 50)]));
        for said in ["Nothing here needs correcting", "Neither check finds"] {
            assert!(quiet.contains(said), "{said}: {quiet}");
        }
        assert!(quiet.contains("[DIALED IN] calibration 100/100"), "{quiet}");
    }

    /// Where everything came true there was nothing to tell apart, and the discrimination is zero
    /// whatever was said. An agent whose first twenty test runs all passed was told that its
    /// confidence sorts nothing, and to spread its numbers out.
    #[test]
    fn a_record_in_which_all_came_true_is_not_said_to_lack_order() {
        for ledger in [
            rows(&[(0.9, 15, 15), (0.95, 15, 15)]),
            rows(&[(0.6, 25, 25), (0.8, 25, 25), (0.95, 25, 25)]),
            rows(&[(0.9, 25, 25)]),
            rows(&[(0.1, 15, 0), (0.05, 15, 0)]),
        ] {
            let d = ReportData::compute(&ledger, None, 10, td());
            assert_ne!(d.verdict, Verdict::CalibratedButUninformative);
            let page = plain_line(&ledger);
            assert!(!page.contains("doesn't separate"), "{page}");
            assert!(!page.contains("Spread your probabilities"), "{page}");
        }
    }

    /// Calls at 0.9 and at 0.95 come out the wrong way round in one honest record of 50 out of five.
    /// That is no finding. It is one where the same calls would have shown an order.
    #[test]
    fn a_missing_order_is_a_finding_only_where_one_would_have_shown() {
        let of = |r: &[(f64, usize, usize)]| ReportData::compute(&rows(r), None, 10, td()).verdict;
        let by_chance = of(&[(0.9, 25, 23), (0.95, 25, 22)]);
        assert_eq!(by_chance, Verdict::NoEvidenceOfMiscalibration);
        for shown in [
            [(0.6, 100, 90), (0.9, 100, 70)],
            [(0.9, 50, 25), (0.6, 50, 50)],
        ] {
            assert_eq!(of(&shown), Verdict::CalibratedButUninformative);
        }
    }

    /// Calls at 90% and 70% that came true half the time, whichever they were: "right on average",
    /// it said, and "not by more than luck could manage", over an e-value of 10^9.
    #[test]
    fn the_average_is_called_right_only_where_it_is() {
        let off = rows(&[(0.7, 100, 52), (0.9, 100, 50)]);
        let even = rows(&[(0.9, 50, 25), (0.6, 50, 50)]);
        // As many true as said, and every call wrong.
        let upside_down = rows(&[(0.8, 50, 0), (0.2, 50, 50)]);
        for (ledger, right) in [(&off, false), (&even, true), (&upside_down, false)] {
            let d = ReportData::compute(ledger, None, 10, td());
            assert_eq!(d.verdict, Verdict::CalibratedButUninformative);
            assert!(d.eprocess.unwrap() >= EVIDENCE_ALARM);
            assert_eq!(right_on_average(&d), right);
            let (rich, page) = (render(ledger, None, 10, td()), plain_line(ledger));
            assert_eq!(page.contains("Right on average"), right, "{page}");
            assert_eq!(page.contains("Spread your probabilities"), right, "{page}");
            assert_eq!(page.contains("barely matters"), right, "{page}");
            assert_eq!(rich.contains("by more than luck"), !right, "{rich}");
        }
    }

    /// A quiet test does not show that luck did it.
    #[test]
    fn a_gap_that_is_not_proven_is_not_put_down_to_luck() {
        let ledger = rows(&[(0.9, 60, 48)]);
        let d = ReportData::compute(&ledger, None, 10, td());
        assert_eq!(d.verdict, Verdict::NoEvidenceOfMiscalibration);
        let rich = render(&ledger, None, 10, td());
        assert!(!rich.contains("luck could manage"), "{rich}");
        assert!(rich.contains("not shown to be more than luck"), "{rich}");
    }

    /// The gauge of order is one thing (does a high number come true more often than a low one) and
    /// the surer half another (is a bold call right more often than a careful one). One page said
    /// "barely separates winners from losers" and the other "noticeably more often" of one record.
    #[test]
    fn the_surer_half_is_described_and_not_recommended() {
        let sorted = rows(&[
            (0.95, 100, 75),
            (0.6, 100, 50),
            (0.4, 100, 50),
            (0.05, 100, 25),
        ]);
        let flat = rows(&[
            (0.9, 100, 80),
            (0.8, 100, 80),
            (0.2, 100, 20),
            (0.1, 100, 20),
        ]);
        for (ledger, said) in [
            (sorted, "your surer calls go wrong less often"),
            (flat, "your surer calls go wrong about as often as the rest"),
        ] {
            let rich = render(&ledger, None, 10, td());
            assert!(rich.contains(said), "{rich}");
            assert!(!rich.contains("trust the bold ones"), "{rich}");
            assert!(!rich.contains("barely separates"), "{rich}");
        }
    }

    /// Two kinds of call right as often as said, and a third far too sure: proven for that one, not
    /// for all together. Only the rich report and the session line named it.
    #[test]
    fn the_plain_page_names_a_group_that_is_proven_off() {
        let record = |hits: usize| {
            let mut ledger = rows(&[(0.8, 100, 82), (0.2, 100, 18), (0.8, 40, hits)]);
            for c in &mut ledger.claims {
                let kind = ["estimate", "compat", "launch"][c.id[5..].parse::<usize>().unwrap()];
                c.tags = vec![format!("kind:{kind}")];
            }
            ledger
        };
        let ledger = record(20);
        let d = ReportData::compute(&ledger, None, 10, td());
        assert_eq!(d.verdict, Verdict::NoEvidenceOfMiscalibration);
        assert_eq!(worst_group(&d).unwrap().0.tag, "launch");
        let page = plain_line(&ledger);
        assert!(
            page.contains("Your 'launch' calls are really off."),
            "{page}"
        );
        assert!(page.contains("'launch' calls are overconfident"), "{page}");
        assert!(page.contains("Trust your 'launch' calls least"), "{page}");
        for denied in [
            "nothing here is demonstrably off",
            "no proof yet",
            "DIALED IN",
        ] {
            assert!(!page.contains(denied), "{denied}: {page}");
        }
        let badge = render_badge_svg(&ledger, None, 10, td());
        assert!(badge.contains("Off in one group"), "{badge}");
        assert_eq!(mood(&d).name, "CLOSE");
        let rich = render(&ledger, None, 10, td());
        assert!(rich.contains("But one group is off: 'launch'"), "{rich}");

        // The worst of three groups is looked for, so an e-value of 20 proves nothing yet: it takes 60.
        let d = ReportData::compute(&record(21), None, 10, td());
        let row = d.by_kind.iter().find(|t| t.tag == "launch").unwrap();
        let e = row.eprocess.unwrap();
        assert!((20.0..60.0).contains(&e), "{e}");
        assert!(worst_group(&d).is_none());
    }

    /// `n` ranges meant to catch the value four times in five, of which `caught` do, spread evenly.
    fn ranges(n: usize, caught: usize) -> Vec<Claim> {
        (0..n)
            .map(|i| {
                let inside = i * caught / n != (i + 1) * caught / n;
                let value = if inside { 0.5 } else { 1.2 };
                numeric(&format!("n{i}"), 0.0, 1.0, 0.8, value)
            })
            .collect()
    }

    /// Of honest records of 5 to 20 ranges six in ten miss by more than five points, and each was told
    /// "TOO NARROW" or "too WIDE", the rest "Well judged".
    #[test]
    fn number_ranges_are_judged_only_where_it_shows() {
        for (n, caught, narrow, shown) in [
            (5, 3, true, false),
            (5, 5, false, false),
            (30, 21, true, false),
            (80, 44, true, true),
            (120, 119, false, true),
        ] {
            let ledger = Ledger {
                claims: ranges(n, caught),
                ..Default::default()
            };
            let e = ReportData::compute(&ledger, None, 10, td()).numeric;
            let e = e.unwrap().coverage_eprocess.unwrap();
            assert_eq!(e >= EVIDENCE_ALARM, shown, "{caught} of {n}: e = {e}");
            let way = if narrow { "TOO NARROW" } else { "too WIDE" };
            for page in [render(&ledger, None, 10, td()), plain_line(&ledger)] {
                assert_eq!(page.contains(&format!("are {way}")), shown, "{page}");
                assert_eq!(page.contains(&format!("look {way}")), !shown, "{page}");
                assert_eq!(page.contains("not shown to be more"), !shown, "{page}");
                let resized = page.contains("as wide") || page.contains("Recalibration");
                assert_eq!(resized, shown, "{page}");
                assert!(!page.contains("like probabilities"), "{page}");
            }
        }
        let good = Ledger {
            claims: ranges(10, 8),
            ..Default::default()
        };
        for page in [render(&good, None, 10, td()), plain_line(&good)] {
            assert!(!page.to_lowercase().contains("well judged"), "{page}");
            assert!(!page.contains("NARROW") && !page.contains("WIDE"), "{page}");
        }
        // Points miss, and have no width to correct. The few ranges beside them were too wide, so what
        // would narrow those is no advice under "TOO NARROW".
        let points = (0..40).map(|i| numeric(&format!("p{i}"), 1.0, 1.0, 0.8, 2.0));
        let wide = (0..10).map(|i| numeric(&format!("w{i}"), 0.0, 1.0, 0.8, 0.6));
        let mixed = Ledger {
            claims: points.chain(wide).collect(),
            ..Default::default()
        };
        for page in [render(&mixed, None, 10, td()), plain_line(&mixed)] {
            assert!(page.contains("are TOO NARROW"), "{page}");
            assert!(
                !page.contains("as wide") && !page.contains("SHARPEN"),
                "{page}"
            );
        }
    }

    /// Ranges that were proven too narrow stood at the foot of a page that said DIALED IN, that nothing
    /// was demonstrably off, and that nothing needed correcting.
    #[test]
    fn a_page_over_ranges_that_are_proven_off_does_not_say_that_all_is_well() {
        let mut ledger = rows(&[(0.9, 300, 270), (0.2, 300, 60)]);
        let all_is_well = [
            "DIALED IN",
            "nothing here is demonstrably off",
            "Nothing here needs correcting",
            "Nothing in the record shows",
        ];
        let page = plain_line(&ledger);
        for said in all_is_well {
            assert!(page.contains(said), "without ranges {said}: {page}");
        }
        ledger.claims.extend(ranges(80, 44));
        let d = ReportData::compute(&ledger, None, 10, td());
        assert_eq!(d.verdict, Verdict::NoEvidenceOfMiscalibration);
        let page = plain_line(&ledger);
        for said in all_is_well {
            assert!(!page.contains(said), "{said}: {page}");
        }
        assert!(
            page.contains("Your number ranges are off, though"),
            "{page}"
        );
        assert!(page.contains("Your number ranges are TOO NARROW"), "{page}");
        assert!(page.contains("times as wide"), "{page}");
        assert_eq!(mood(&d).name, "CLOSE");
        // Also where the yes/no calls are too few for a verdict, or none.
        for yes_no in [600, 10, 0] {
            let mut ledger = ledger.clone();
            ledger.claims.drain(yes_no..600);
            let badge = render_badge_svg(&ledger, None, 10, td());
            assert!(badge.contains("Number ranges off"), "{yes_no}: {badge}");
        }
        let mut as_said = Ledger::default();
        as_said.claims.extend(ranges(80, 64));
        let badge = render_badge_svg(&as_said, None, 10, td());
        assert!(badge.contains("Not enough data"), "{badge}");
        let rich = render(&ledger, None, 10, td());
        assert!(
            rich.contains("But your number ranges are TOO NARROW"),
            "{rich}"
        );
    }

    /// `ana report --plain --tag kind:estimate`: sixty ranges, and the page said that it was based on
    /// nothing, that everything had turned out the same way, and not to over-read nothing.
    #[test]
    fn a_record_of_number_ranges_is_not_called_empty() {
        let ranges = |n: usize| {
            (0..n).map(|i| numeric(&format!("n{i}"), 0.0, 1.0, 0.8, (i % 2) as f64 * 5.0))
        };
        let page = |claims: Vec<Claim>| {
            plain_line(&Ledger {
                claims,
                ..Default::default()
            })
        };
        let alone = page(ranges(60).collect());
        for said in [
            "No yes/no call is graded yet",
            "Based on 60 resolved number range(s).",
            "60 resolved ·",
        ] {
            assert!(alone.contains(said), "{said}: {alone}");
        }
        for wrong in [
            "Based on 0",
            " 0 resolved",
            "turned out the same way",
            "over-read",
            "too few",
        ] {
            assert!(!alone.contains(wrong), "{wrong}: {alone}");
        }
        let few = page(ranges(3).collect());
        assert!(few.contains("Don't over-read 3 number range(s)"), "{few}");
        let both = page(
            rows(&[(0.9, 30, 27)])
                .claims
                .into_iter()
                .chain(ranges(40))
                .collect(),
        );
        let said = "Based on 30 resolved prediction(s) and 40 number range(s).";
        assert!(
            both.contains(said) && both.contains("70 resolved ·"),
            "{both}"
        );
    }

    /// One call at 5% that did not happen was "That's sharp.", and a Brier score of 0.81 "around
    /// coin-flip territory".
    #[test]
    fn a_brier_score_is_judged_for_what_it_is() {
        for (r, said) in [
            (vec![(0.05, 1, 0)], "Too few calls to judge it by."),
            (vec![(0.95, 19, 19)], "Too few calls to judge it by."),
            (vec![(0.95, 20, 20)], "That's sharp."),
            (vec![(0.5, 20, 10)], "That's around coin-flip territory."),
            (vec![(0.9, 20, 0)], "Worse than a coin flip."),
        ] {
            let page = plain_line(&rows(&r));
            assert!(page.contains(said), "{said}: {page}");
        }
        let rich = render(&rows(&[(0.9, 3, 3), (0.2, 3, 0)]), None, 10, td());
        assert!(
            rich.contains("AUC 1.000   (too few calls to read"),
            "{rich}"
        );
    }

    /// "Your ungraded calls are BOLDER than your graded ones (boldness 0.75 vs 0.73, ASMD 1.89)": the
    /// difference was taken between the chances and not between the boldness, and any above 0.1 was
    /// told, which two open calls beside twenty graded ones pass by chance nine times in ten.
    #[test]
    fn bolder_or_more_cautious_is_said_of_boldness_and_past_chance() {
        let of = |graded: &[f64], n: usize, open: &[f64], m: usize, revised: Option<f64>| {
            let claim = |id: String, prob: f64, answered: bool| {
                let mut c = binary(&id, prob, true, &[]);
                if !answered {
                    c.resolution = None;
                } else if let Some(later) = revised {
                    c.forecasts.push(Forecast {
                        prob: Some(later),
                        ..c.forecasts[0].clone()
                    });
                }
                c
            };
            let claims = (0..n)
                .map(|i| claim(format!("g{i}"), graded[i % graded.len()], true))
                .chain((0..m).map(|i| claim(format!("o{i}"), open[i % open.len()], false)))
                .collect();
            let ledger = Ledger {
                claims,
                ..Default::default()
            };
            let rich = render(&ledger, None, 10, td());
            let page = plain_line(&ledger);
            let told = rich.contains("than your graded ones");
            assert_eq!(page.contains("than the ones you graded"), told, "{page}");
            let careful = rich.contains("more CAUTIOUS than your graded ones");
            assert_eq!(page.contains("are more cautious than the ones"), careful);
            (told, careful)
        };
        let same_boldness = of(&[0.9, 0.8], 30, &[0.1, 0.2], 20, None);
        assert_eq!(same_boldness, (false, false));
        let by_chance = of(&[0.9, 0.8, 0.7, 0.6], 20, &[0.9, 0.7], 2, None);
        assert_eq!(by_chance, (false, false));
        // What is scored is the first forecast, so what is compared is that one too.
        let made_bold_later = of(&[0.6, 0.65], 30, &[0.6, 0.65], 20, Some(0.99));
        assert_eq!(made_bold_later, (false, false));
        let left_open = of(&[0.9, 0.95], 40, &[0.55, 0.4], 20, None);
        assert_eq!(left_open, (true, true));
        let bold_left_open = of(&[0.55, 0.4], 40, &[0.9, 0.05], 20, None);
        assert_eq!(bold_left_open, (true, false));
    }

    /// `n` calls at each of eleven levels, all five points too high. Over so many levels that makes
    /// a calibration error under its noise floor.
    fn five_points_high(n: usize) -> Ledger {
        rows(
            &[0.05, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 0.95]
                .map(|p: f64| (p, n, ((p - 0.05) * n as f64).round() as usize)),
        )
    }

    /// "Is it real?" is answered by the evidence test alone, and the verdict is that answer. It also
    /// asked for a calibration error over its floor, so one page could say "DIALED IN, no
    /// miscalibration found" and "miscalibration is REAL".
    #[test]
    fn what_the_test_calls_real_is_in_the_verdict_however_small() {
        let ledger = five_points_high(80);
        let d = ReportData::compute(&ledger, None, 10, td());
        assert!(d.eprocess.unwrap() >= EVIDENCE_ALARM);
        assert!(mcb_ratio(&d).unwrap() < 1.0);
        assert_eq!(d.verdict, Verdict::MiscalibratedBothWays);
        let rich = render(&ledger, None, 10, td());
        assert!(rich.contains("miscalibration is REAL"), "{rich}");
        assert!(!rich.contains("NO MISCALIBRATION FOUND"), "{rich}");
        assert_eq!(mood(&d).name, "CLOSE");
    }

    /// Off by three points at every level, over 2,400 calls: a small error, and a proven one. The
    /// cat said "NOTHING OFF YET, calibration 100/100, miscalibrated both ways".
    #[test]
    fn a_proven_error_gets_no_friendly_name_and_no_full_score() {
        let ledger = rows(&[(0.9, 800, 696), (0.1, 800, 56), (0.5, 800, 376)]);
        let d = ReportData::compute(&ledger, None, 10, td());
        assert_eq!(d.verdict, Verdict::MiscalibratedBothWays);
        let cat = mood(&d);
        assert_eq!(cat.name, "CLOSE");
        assert!(cat.gloss.starts_with("calibration 99/100"), "{}", cat.gloss);
    }

    /// Where every call says yes, or every one no, the lean and the confidence gap are one number
    /// reached by two sums. The last bit of them chose the word, and nearly half of such records read
    /// "leans yes".
    #[test]
    fn calls_that_all_go_one_way_do_not_lean_they_are_too_sure() {
        let verdict = |ledger| ReportData::compute(&ledger, None, 10, td()).verdict;
        for n in 30..90 {
            let hits = n / 2;
            let yes = rows(&[(0.9, n, hits), (0.95, n, hits)]);
            assert_eq!(verdict(yes), Verdict::Overconfident, "{n} of each");
            let no = rows(&[(0.1, n, n - hits), (0.05, n, n - hits)]);
            assert_eq!(verdict(no), Verdict::Overconfident, "{n} of each");
        }
        let leans = rows(&[(0.7, 40, 14), (0.3, 40, 1)]);
        assert_eq!(verdict(leans), Verdict::BiasedYes);
        let leans = rows(&[(0.7, 40, 39), (0.3, 40, 26)]);
        assert_eq!(verdict(leans), Verdict::BiasedNo);
    }

    /// `decide --tag` and `recalibrate` are asked about one kind of call, and answer from it alone.
    #[test]
    fn a_correction_for_one_tag_is_fitted_on_that_tag_alone() {
        let too_sure = |i: usize| binary(&format!("a{i}"), 0.9, i.is_multiple_of(2), &["kind:a"]);
        let right = |i: usize| binary(&format!("b{i}"), 0.9, !i.is_multiple_of(10), &["kind:b"]);
        let of = |claims: Vec<Claim>, tag: Option<&str>| {
            let ledger = Ledger {
                claims,
                ..Default::default()
            };
            let (map, earned, n, _) = earned_recalibration(&ledger, tag, td());
            let map = map.unwrap();
            (map.a, map.b, map.n, earned, n)
        };
        let alone: Vec<Claim> = (0..40).map(too_sure).collect();
        let mixed: Vec<Claim> = (0..40).map(too_sure).chain((0..40).map(right)).collect();
        assert_eq!(of(mixed.clone(), Some("kind:a")), of(alone.clone(), None));
        assert_ne!(of(mixed, None), of(alone, None));
    }

    /// "Past due" is said of a call whose day is over, and of one that gave no day once its
    /// horizon is. The report named the calls of the same day, and left out the second sort.
    #[test]
    fn a_call_due_today_is_not_reported_as_past_due() {
        let yesterday = td().pred_opt().unwrap();
        let open = |id: &str, by: Option<NaiveDate>| {
            let mut c = binary(id, 0.7, true, &[]);
            c.resolution = None;
            c.resolve_by = by;
            c
        };
        let overdue = |c: Claim| {
            let ledger = Ledger {
                claims: vec![c],
                ..Default::default()
            };
            let d = ReportData::compute(&ledger, None, 10, td());
            d.resolution_discipline.unwrap().overdue
        };
        assert_eq!(overdue(open("today", Some(td()))), 0);
        assert_eq!(overdue(open("yesterday", Some(yesterday))), 1);
        assert_eq!(overdue(open("no-date", None)), 1); // logged a year before
    }

    #[test]
    fn a_verdict_needs_twenty_graded_calls_and_no_more() {
        let of = |n| {
            verdict_from(
                n,
                Some(0.2),
                Some(0.05),
                Some(0.1),
                Some(100.0),
                Some(0.2),
                Some(0.0),
                5,
                false,
            )
        };
        assert_eq!(of(VERDICT_MIN_N - 1), Verdict::InsufficientData);
        assert_eq!(of(VERDICT_MIN_N), Verdict::Overconfident);
    }

    #[test]
    fn text_in_the_card_cannot_open_a_tag() {
        assert_eq!(
            esc("<img src=x> & </p>"),
            "&lt;img src=x&gt; &amp; &lt;/p&gt;"
        );
    }

    /// No score of any kind stands beside a withheld verdict, the cat's out of 100 included.
    #[test]
    fn a_withheld_verdict_comes_without_a_score() {
        let mut claims: Vec<Claim> = (0..30)
            .map(|i| binary(&format!("c{i}"), 0.8, i % 5 != 0, &[]))
            .collect();
        for i in 0..5 {
            let mut c = binary(&format!("v{i}"), 0.8, false, &[]);
            c.resolution = None;
            c.void = Some(crate::model::Void {
                at: now(),
                reason: "no longer asked".into(),
            });
            claims.push(c);
        }
        let ledger = Ledger {
            claims,
            ..Default::default()
        };
        let d = ReportData::compute(&ledger, None, 10, td());
        assert_eq!(d.verdict, Verdict::Withheld);
        let cat = mood(&d);
        assert_eq!(cat.name, "WITHHELD");
        assert!(!cat.gloss.contains("/100"), "{}", cat.gloss);
        let plain = render_plain(&ledger, None, 10, td());
        assert!(!plain.contains("/100"), "{plain}");
    }

    /// The badge is made to be shown to others. It read "Withheld · Brier 0.19", with the gauge set
    /// beside it, and the rich report still judged the intervals.
    #[test]
    fn a_withheld_verdict_leaves_no_reading_on_any_page() {
        let mut claims: Vec<Claim> = (0..40)
            .map(|i| binary(&format!("c{i}"), 0.9, i % 5 != 0, &[]))
            .chain((0..30).map(|i| numeric(&format!("n{i}"), 0.0, 1.0, 0.8, 5.0)))
            .collect();
        let of = |claims: &[Claim]| Ledger {
            claims: claims.to_vec(),
            ..Default::default()
        };
        let readings = |ledger: &Ledger| {
            let badge = render_badge_svg(ledger, None, 10, td());
            let card = render_html(ledger, None, 10, td());
            let rich = render(ledger, None, 10, td());
            [
                badge.contains("Brier 0."),
                badge.contains("class=\"mark\"") || badge.contains("class=\"dot\""),
                card.contains("class=\"brier\"") || card.contains("class=\"gauge\""),
                rich.contains("TOO NARROW") || rich.contains("interval score"),
                card.contains("times as wide"),
            ]
        };
        assert_eq!(readings(&of(&claims)), [true; 5]);
        let intervals_only = claims.split_off(40);
        for mut part in [[claims, intervals_only.clone()].concat(), intervals_only] {
            for i in 0..20 {
                let mut c = binary(&format!("v{i}"), 0.8, false, &[]);
                c.resolution = None;
                c.void = Some(crate::model::Void {
                    at: now(),
                    reason: "no longer asked".into(),
                });
                part.push(c);
            }
            let ledger = of(&part);
            let d = ReportData::compute(&ledger, None, 10, td());
            assert_eq!(d.verdict, Verdict::Withheld);
            assert_eq!(readings(&ledger), [false; 5]);
            let rich = render(&ledger, None, 10, td());
            assert!(rich.contains("VERDICT          WITHHELD"), "{rich}");
        }
    }

    #[test]
    fn json_has_no_nan_and_parses() {
        let ledger = Ledger {
            claims: vec![
                binary("a", 0.9, true, &["tech"]),
                binary("b", 0.9, false, &["tech"]),
                binary("c", 0.2, false, &["world"]),
                binary("d", 0.8, true, &["world"]),
            ],
            ..Default::default()
        };
        let j = render_json(&ledger, None, 10, td());
        // Must be valid JSON and contain no bare NaN/Infinity tokens.
        let v: serde_json::Value = serde_json::from_str(&j).unwrap();
        assert!(!j.contains("NaN") && !j.contains("Infinity"));
        assert_eq!(v["resolved"], 4);
        assert!(v["brier"].as_f64().unwrap() > 0.0);
        assert!(v["auc"].as_f64().is_some());
        // Empty calibration bins serialise observed as null, not NaN.
        let cal = v["calibration"].as_array().unwrap();
        assert!(cal.iter().any(|b| b["observed"].is_null()));
    }

    #[test]
    fn text_and_json_agree_on_brier() {
        let ledger = Ledger {
            claims: vec![binary("a", 0.7, true, &[]), binary("b", 0.3, false, &[])],
            ..Default::default()
        };
        let data = ReportData::compute(&ledger, None, 10, td());
        let v: serde_json::Value =
            serde_json::from_str(&render_json(&ledger, None, 10, td())).unwrap();
        assert_eq!(v["brier"].as_f64().unwrap(), data.brier.unwrap());
    }

    #[test]
    fn numeric_section_appears_and_scores() {
        // Two 80% intervals; one misses badly → coverage 50% < 80% (overconfident).
        let ledger = Ledger {
            claims: vec![
                numeric("n1", 10.0, 20.0, 0.8, 15.0), // inside
                numeric("n2", 10.0, 20.0, 0.8, 40.0), // outside
            ],
            ..Default::default()
        };
        let r = render(&ledger, None, 10, td());
        assert!(r.contains("Numeric forecasts"));
        assert!(r.contains("TOO NARROW"));
        let v: serde_json::Value =
            serde_json::from_str(&render_json(&ledger, None, 10, td())).unwrap();
        assert_eq!(v["numeric"]["count"], 2);
        assert_eq!(v["numeric"]["empirical_coverage"].as_f64().unwrap(), 0.5);
    }

    #[test]
    fn tag_filter_limits_and_titles() {
        let ledger = Ledger {
            claims: vec![
                binary("a", 0.9, true, &["tech"]),
                binary("b", 0.2, false, &["world"]),
            ],
            ..Default::default()
        };
        let r = render(&ledger, Some("tech"), 10, td());
        assert!(r.contains("[tag: tech]"));
        assert!(!r.contains("By domain")); // suppressed when filtered to one tag
    }

    #[test]
    fn plain_and_html_views_explain_and_render() {
        // Enough claims, and enough miscalibration, to reach a real verdict:
        // three claims is `insufficient_data`, which is its own test below.
        let ledger = Ledger {
            claims: (0..40)
                .map(|i| binary(&format!("c{i}"), 0.9, i % 3 == 0, &[]))
                .collect(),
            ..Default::default()
        };
        let p = render_plain(&ledger, None, 10, td());
        assert!(p.contains("plain English"));
        assert!(p.contains("golf score")); // Brier explained, never left bare
        assert!(p.contains("technical name:")); // jargon named, not hidden
        assert!(p.contains("what should you do")); // the action list
                                                   // The calibration cat shows one of its moods.
        assert!(["DIALED IN", "CLOSE", "DRIFTING", "WAY OFF", "WARMING UP"]
            .iter()
            .any(|m| p.contains(m)));

        let h = render_html(&ledger, None, 10, td());
        assert!(h.contains("<!DOCTYPE html"));
        assert!(h.contains("class=\"card\""));
        assert!(h.contains("class=\"verdict\""));
        assert!(h.contains("golf score")); // Brier caption
        assert!(!h.contains("__ACCENT__")); // the accent placeholder was filled
        assert!(h.contains("#c62828")); // this ledger is overconfident → red accent seed
                                        // Brier is the headline stat, so it must NOT also appear as an insight term.
        assert!(!h.contains(">Brier score</p>"));

        // Scenario 3: a handful of sure-and-right calls is not a verdict.
        let tiny = Ledger {
            claims: vec![
                binary("a", 1.0, true, &[]),
                binary("b", 1.0, true, &[]),
                binary("c", 1.0, true, &[]),
                binary("d", 0.0, false, &[]),
                binary("e", 0.0, false, &[]),
            ],
            ..Default::default()
        };
        let td5 = ReportData::compute(&tiny, None, 10, td());
        assert_eq!(td5.verdict, Verdict::InsufficientData);
        assert!(
            td5.log_score.unwrap().is_finite(),
            "log score must not be inf"
        );
        let tp = render_plain(&tiny, None, 10, td());
        // No verdict, no praise — five correct calls is five correct calls.
        assert!(
            tp.contains("Too few resolved calls") && tp.contains("WARMING UP"),
            "must say so plainly:\n{tp}"
        );
        for banned in ["DIALED IN", "Well calibrated", "confidence is honest"] {
            assert!(!tp.contains(banned), "{banned:?} at n=5:\n{tp}");
        }
        assert!(render_badge_svg(&tiny, None, 10, td()).contains("Not enough data"));

        // Both views survive an empty ledger without panicking.
        assert!(render_plain(&Ledger::default(), None, 10, td()).contains("Nothing to reflect"));
        assert!(render_html(&Ledger::default(), None, 10, td()).contains("<!DOCTYPE html"));

        // Badge: valid SVG, real verdict + accent, no leftover template placeholders.
        let svg = render_badge_svg(&ledger, None, 10, td());
        assert!(svg.contains("<svg") && svg.contains("</svg>"));
        assert!(svg.contains("Overconfident")); // this ledger is overconfident
        assert!(svg.contains("#c62828")); // → red accent
        assert!(!svg.contains("{{")); // every placeholder filled
        assert!(render_badge_svg(&Ledger::default(), None, 10, td()).contains("Not enough data"));
    }

    /// Before there is a verdict, a new user still sees their calls: ids, chances, what
    /// happened. Never the statements (the JSON reaches a model through MCP).
    #[test]
    fn a_new_ledger_lists_its_graded_calls_and_a_full_one_does_not() {
        let few = Ledger {
            claims: vec![
                binary("aa1", 0.9, false, &[]),
                binary("bb2", 0.6, true, &[]),
            ],
            ..Default::default()
        };
        let d = ReportData::compute(&few, None, 10, td());
        assert_eq!(d.so_far.len(), 2);
        let miss = d.so_far.iter().find(|g| g.id == "aa1").unwrap();
        assert!(!miss.came_true && (miss.brier - 0.81).abs() < 1e-12);
        let text = render(&few, None, 10, td());
        assert!(
            text.contains("Graded so far")
                && text.contains("[aa1]")
                && text.contains("costs the most"),
            "{text}"
        );
        assert!(render_plain(&few, None, 10, td()).contains("Your graded calls so far"));
        assert!(
            !render_json(&few, None, 10, td()).contains("claim aa1"),
            "a statement leaked"
        );

        let many = Ledger {
            claims: (0..30)
                .map(|i| binary(&format!("m{i}"), 0.7, i % 10 < 7, &[]))
                .collect(),
            ..Default::default()
        };
        assert!(ReportData::compute(&many, None, 10, td()).so_far.is_empty());
    }

    /// A quiet test that would miss most 30% errors does not get the green badge.
    #[test]
    fn a_weak_quiet_test_is_not_shown_in_green() {
        // Two confidence levels, each hit at its stated rate: nothing to find, and too
        // few calls for the test to find much if there were.
        let claims = (0..40)
            .map(|i| {
                let (p, hit) = if i < 20 {
                    (0.6, i % 10 < 6)
                } else {
                    (0.8, i % 10 < 8)
                };
                binary(&format!("w{i}"), p, hit, &[])
            })
            .collect();
        let ledger = Ledger {
            claims,
            ..Default::default()
        };
        let d = ReportData::compute(&ledger, None, 10, td());
        assert_eq!(d.verdict, Verdict::NoEvidenceOfMiscalibration);
        assert!(
            d.sensitivity.unwrap() < DIALED_MIN_SENSITIVITY,
            "{:?}",
            d.sensitivity
        );
        let svg = render_badge_svg(&ledger, None, 10, td());
        assert!(svg.contains("Nothing found yet"), "{svg}");
        assert!(!svg.contains("#2e7d32"), "green on a weak test:\n{svg}");
        assert!(!svg.contains("No miscalibration found"));
    }

    /// The old version of this test was called `mood_bands_track_the_confidence_gap`,
    /// and the name was the bug: the gap cancels over- against under-confidence,
    /// so the friendliest face in the program sat on top of the worst ledger in
    /// the test suite. The mood now tracks the SIZE of the calibration error
    /// against the noise floor for a record of that size.
    #[test]
    fn mood_tracks_the_size_of_the_calibration_error() {
        // Four sure-and-right calls is not calibration evidence, it is four calls.
        let tiny = Ledger {
            claims: vec![
                binary("a", 1.0, true, &[]),
                binary("b", 1.0, true, &[]),
                binary("c", 0.0, false, &[]),
                binary("d", 0.0, false, &[]),
            ],
            ..Default::default()
        };
        assert_eq!(
            mood(&ReportData::compute(&tiny, None, 10, td())).name,
            "WARMING UP",
            "a four-claim ledger must not earn the best face in the program"
        );

        // Wildly overconfident, and enough of it to be demonstrated.
        let bad = Ledger {
            claims: (0..40)
                .map(|i| {
                    binary(
                        &format!("c{i}"),
                        if i % 2 == 0 { 0.95 } else { 0.05 },
                        i % 2 != 0,
                        &[],
                    )
                })
                .collect(),
            ..Default::default()
        };
        // Its 0.95s never happen and its 0.05s always do: perfectly inverted, so
        // the isotonic fit pools everything and DSC is 0. The headline finding is
        // that the ranking carries no information — but the FACE still tracks the
        // size of the calibration error, which is enormous.
        let d = ReportData::compute(&bad, None, 10, td());
        assert_eq!(d.verdict, Verdict::CalibratedButUninformative);
        assert_eq!(mood(&d).name, "UNINFORMATIVE");
        assert_eq!(
            mood(&d).art,
            CAT_OFF,
            "an inverted forecaster must not look calm"
        );

        // Nothing to judge → the sleepy face.
        assert_eq!(
            mood(&ReportData::compute(&Ledger::default(), None, 10, td())).name,
            "WARMING UP"
        );
    }

    /// Finding B, as a unit test: the single ledger that most embarrassed the
    /// old code must never again be praised on any surface.
    #[test]
    fn cancelling_errors_are_never_called_well_calibrated() {
        let mut claims: Vec<Claim> = Vec::new();
        for i in 0..50 {
            claims.push(binary(&format!("f{i}"), 0.9, i % 2 == 0, &[]));
        }
        for i in 0..50 {
            claims.push(binary(&format!("s{i}"), 0.6, true, &[]));
        }
        let ledger = Ledger {
            claims,
            ..Default::default()
        };
        let d = ReportData::compute(&ledger, None, 10, td());

        // The gap that fooled the old code is still ~0 — that is the point.
        assert!(d.confidence_gap.unwrap().abs() < 1e-9);
        // DSC is exactly 0 here — higher stated confidence went with a LOWER hit
        // rate, so isotonic regression collapses both groups to one value. That
        // outranks anything about the level: telling this forecaster to shade
        // their numbers down would not help, because their numbers carry no
        // information about which calls come true in the first place.
        assert_eq!(d.verdict, Verdict::CalibratedButUninformative);
        assert!(d.mcb.unwrap() > d.mcb_null_q95.unwrap());
        assert_eq!(d.dsc.unwrap(), 0.0, "the forecasts order nothing");

        for view in [
            render(&ledger, None, 10, td()),
            render_plain(&ledger, None, 10, td()),
            render_html(&ledger, None, 10, td()),
            render_badge_svg(&ledger, None, 10, td()),
            render_json(&ledger, None, 10, td()),
        ] {
            for banned in [
                "DIALED IN",
                "Well calibrated",
                "well calibrated",
                "well-calibrated",
                "confidence is honest",
                "Keep doing what you're doing",
            ] {
                assert!(!view.contains(banned), "{banned:?} appeared in:\n{view}");
            }
        }
    }
}
