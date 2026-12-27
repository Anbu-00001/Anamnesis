# Anamnesis — the calibration plugin for coding agents

> claude-mem *remembers*. self-improving-agent *curates lessons*. **Anamnesis keeps score.**

Most agent-memory tools record what happened. None that I know of measure whether your *confidence*
matched reality. This plugin is the missing quantitative layer: log a falsifiable
prediction before you act, get scored by a no-LLM engine when reality answers, and
have your standing over/under-confidence injected into **every project** at session
start so you actually plan differently.

## What it does

- **`SessionStart` hook** — says, before the first prompt and in at most 500 bytes, the one thing
  that is most off in your record, if anything is, and which predictions are *due* in this repo,
  a few at a time and in turn. Where there is nothing to say it says nothing: that nothing was
  found is no proof of anything, and `/calibration` shows it to whoever asks. Your record
  follows you into every folder.
- **`UserPromptSubmit` hook** — a *self-introspection checkpoint* on about one user
  prompt in **7**, drawn at random and logged so its effect can be measured (override
  with `ANAMNESIS_INTROSPECT_EVERY`). It repeats in mid-session what `SessionStart` said,
  with the next of the calls due in this repo and the rule to log before acting. The one
  reading of that experiment found no effect ([MEASUREMENT.md](../docs/MEASUREMENT.md),
  addendum 3). Fail-open, and silent on the other prompts.
- **`/predict`** — log a prediction (probability or credible interval) with a
  `kind:` so you learn *per type of call* (estimates vs bug-hypotheses vs …).
- **`/resolve`** — score it the moment reality answers.
- **`/calibration`** — the full mirror on demand.
- **`Stop` hook** — a line to *you* (not the model): once per session when predictions are overdue, and once a week about a check that has never failed although by the agent's own numbers it should have. It never returns context: Claude Code reads context from a Stop hook as "keep going".

It is local-first, no-network, no-LLM. The ledger is a plain JSON file you own at
`~/.anamnesis/agent.json` (override with `ANAMNESIS_AGENT_DATA`).

## Install

Requires the `ana` engine on `PATH` (or vendored at `~/.anamnesis/bin/ana`). The hooks need
nothing else. Only `plugin/install.sh`, the manual installer for the `settings.json`
fallback below, also needs `jq`.

```
/plugin marketplace add Anbu-00001/Anamnesis
/plugin install anamnesis
```

Get `ana` from the [Anamnesis releases](https://github.com/Anbu-00001/Anamnesis/releases)
(prebuilt binaries, checksum-verified) or `cargo install --path . --locked` from the repo root.

## Optional: the pin-first reminder

`hooks/pre-tool.sh` is a `PreToolUse` hook that is **not** registered by this plugin. With
`ANAMNESIS_PIN_NUDGE=1` it refuses the first bare test run of a session once, with the line to type
instead: `ana try PROB "<what you expect>" -- <the test command>`. See `docs/AGENTS.md` and
`docs/MEASUREMENT.md`.

## Updating

Claude Code decides a plugin has an update by comparing its `version`, and third-party
marketplaces do not auto-update by default, so an install stays on its cached copy until
you ask. Run `/plugin marketplace update`, then update the plugin, and replace the `ana`
binary too: the plugin's hooks run whichever `ana` is newest, and check `ana --version`.

## Notes / known issues

- Claude Code has had bugs where **SessionStart hooks don't fire for marketplace
  plugins** ([#11509](https://github.com/anthropics/claude-code/issues/11509),
  [#10997](https://github.com/anthropics/claude-code/issues/10997)). If the
  calibration banner doesn't appear, register the hook directly in your
  `settings.json` (see `hooks/hooks.json`) as a fallback, or just run `/calibration`.
- The hooks are **fail-open**, and silent when the ledger is empty or the engine is
  missing: installed-but-unused is invisible. Below 20 graded yes/no predictions they give
  no verdict on your confidence, though they do name claims that are due and number ranges
  that are proven off.
