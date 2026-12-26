# Security policy

## Reporting a vulnerability

Please report it privately, not in a public issue. On GitHub: **Security → Report a
vulnerability** on this repository
([direct link](https://github.com/Anbu-00001/Anamnesis/security/advisories/new)).

This is a one-person project run in spare hours, so these are intentions, not
guarantees: I aim to acknowledge a report within about a week, and to say what I can
reproduce and when a fix might land. Reports are credited unless you ask otherwise.

## Supported versions

Only the latest release gets fixes.

## What counts

- **Ledger text that steers an agent.** The hooks and the MCP server hand stored text
  (claim statements, tags, ids) to an agent. Anything that lets that text escape its
  quoting, forge the engine's header, or reach a model in volume is in scope. See
  "How ledger text is handled" below.
- **The installer and release binaries.** Bypassing the checksum check in
  `plugin/install-ana.sh`, or a release binary that is not what the workflow built.
- **Crashes and data loss.** A ledger file, a CSV import, a hook payload or an MCP
  request that makes `ana` panic, hang, or corrupt or truncate a ledger.

## What does not count

- **Someone editing your own ledger.** The threat model is hindsight bias, not
  tampering: nothing here stops a person with write access to the file from changing
  it. See [docs/DATA_FORMAT.md](docs/DATA_FORMAT.md).
- **A verdict you think is wrong.** That is a bug, but a public one: please use the
  "verdict looks wrong" issue template.

## What to know before you trust it

- **Hooks and the MCP server run with your privileges.** A Claude Code plugin's hooks
  run outside the sandbox. Read `plugin/hooks/` and `plugin/mcp-server.sh` before you
  install, as you would any plugin. They start the newest `ana` in `~/.anamnesis/bin` or on
  `PATH`, but never one that lies inside the project you are in: the repository, or where there is
  none, the folder of the session.
- **Stored text is shown to the agent as bounded, labelled data.** Each claim goes out
  as one line, of at most 120 characters from the hooks and 300 from the MCP server, with
  markup neutralised and the engine's header mark replaced, and lists stand under a label
  saying that they are data and not instructions. That
  removes the cheap attacks. It cannot stop a short, plain sentence from being
  persuasive, so do not import a ledger, or accept predictions from a client, you do
  not trust.
- **The checksum protects against corruption, not a compromised release.**
  `install-ana.sh` verifies the binary against `sha256.sum` from the same release. It
  fails closed if that file is missing or does not match. From 0.6.0 on, each released file
  also has a GitHub build attestation, which says that this repository's release workflow
  built it. The installer checks that too where a signed-in GitHub CLI has the
  `gh attestation` command, and otherwise prints the command to run. It does not vouch for
  what went into the workflow.
- **The ledger is private on Unix, not encrypted.** It is a plain JSON file holding your
  claims, your reasoning, the commands they were pinned to and the names of tests that failed,
  written readable by its owner alone (0600, in a 0700 directory when `ana` creates it; a
  directory that already exists is left as it was). On Windows
  it inherits its folder's access list. Do not keep it inside a repository you publish,
  and note that anyone who can read your files as you can read it.
- **`ana run` runs only what you give it.** The command pinned to a claim is stored text
  that is compared and never executed, so importing a ledger cannot run anything. The
  command that runs is the one typed after `--`, directly with no shell, and only if it
  matches the pin. Do not give it a command you would not run yourself.
- **No network, no `unsafe`.** The binary has no networking dependency (its
  dependencies are `clap`, `serde`, `serde_json` and `chrono`) and the source contains
  no `unsafe` code. There is no telemetry and no account.
