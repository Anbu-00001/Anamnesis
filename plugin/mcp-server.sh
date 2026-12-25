#!/usr/bin/env bash
# Launch the Anamnesis MCP server for the plugin.
#
# Runs the NEWEST `ana` engine it can find — on PATH or the vendored install at
# ~/.anamnesis/bin — the same way hooks/_run.sh does, and execs it. A wrapper rather than a
# direct `command` entry in plugin.json, because the binary's location depends on
# how the user installed it.
#
# The ledger is deliberately NOT put under ${CLAUDE_PLUGIN_DATA}: the agent ledger
# is global on purpose, so calibration follows the agent into every project
# rather than restarting per install. ANAMNESIS_AGENT_DATA overrides it.
set -uo pipefail

# Newest, not first-on-PATH: an older `ana` earlier on PATH used to shadow the
# vendored engine, so the agent's tools ran it — without `update`, in wording the
# release had removed. Kept in step with hooks/_run.sh, which resolves the same way.
newer() {   # is dotted version $1 strictly newer than $2?
  awk -v a="$1" -v b="$2" 'BEGIN {
    n = split(a, x, "."); m = split(b, y, "."); k = (n > m) ? n : m
    for (i = 1; i <= k; i++) {
      if ((x[i] + 0) > (y[i] + 0)) exit 0
      if ((x[i] + 0) < (y[i] + 0)) exit 1
    }
    exit 1
  }'
}
# An `ana` that lies in the project may have come with it, in `.venv/bin` or `node_modules/.bin`,
# and this script runs at the opening of a session without being asked. That one is not started,
# not even for its version. A session in the home folder has the user's own programs inside it.
under() {   # is folder $2 the folder $1, or somewhere inside it, wherever links and `..` lead?
  local at="$2"
  # Everything lies in `/`, so that is nobody's project.
  while [ -d "$at" ] && ! [ "$at/.." -ef "$at" ]; do
    [ "$at" -ef "$1" ] && return 0
    at="$at/.."
  done
  return 1
}
in_project() {   # does the program $1 lie in the project: the session's folder, or its repository?
  local dir root
  for dir in "$PWD" "${CLAUDE_PROJECT_DIR:-}"; do
    root="$dir"
    while [ -d "$root" ] && [ ! -e "$root/.git" ] && ! [ "$root/.." -ef "$root" ]; do
      root="$root/.."
    done
    for root in "$dir" "$root"; do
      ! under "$root" "$HOME" && under "$root" "${1%/*}" && return 0
    done
  done
  return 1
}
ANA=""
best=""
aside=""
HOME="${HOME:-}"
consider() {   # take the program $1, if it is an engine and newer than the one taken so far
  local v=""
  [ -x "$1" ] || return 0
  # Another program called `ana` might never end. bash 3.2 cannot say which process that was.
  read -r -t 2 _ v _ < <(exec "$1" --version 2>/dev/null </dev/null)
  [ $? -le 128 ] || kill "${!:-}" 2>/dev/null
  case "$v" in [0-9]*) ;; *) return 0 ;; esac
  if [ -z "$ANA" ] || newer "$v" "$best"; then
    ANA="$1"
    best="$v"
  fi
}
consider "$HOME/.anamnesis/bin/ana"
consider "$HOME/.anamnesis/bin/ana.exe"
# One folder can be on PATH a dozen times, and this runs before every tool call.
while IFS= read -r cand; do
  if in_project "$cand"; then
    aside=" (the one inside the project is not used)"
  else
    consider "$cand"
  fi
done < <(type -aP ana 2>/dev/null | awk '!seen[$0]++')

if [ ! -x "${ANA:-}" ]; then
  # stderr only: stdout is the JSON-RPC channel and must carry nothing else.
  echo "anamnesis: no 'ana' engine was found$aside, so the MCP server cannot start." >&2
  echo "  install it:  bash \"\${CLAUDE_PLUGIN_ROOT}/install-ana.sh\"" >&2
  exit 1
fi

exec "$ANA" mcp
