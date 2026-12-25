#!/usr/bin/env bash
# Shared launcher for every Anamnesis hook.
#
# All these scripts do now is find the engine and hand it the hook's JSON:
#     bash _run.sh <session-start|user-prompt|post-tool|stop>
#
# They used to each re-derive the calibration verdict with their own `jq`
# expression — three more copies of logic that has to agree with the report, and
# a hard dependency on `jq`. `ana hook` does the work; this file only locates it.
#
# Failure policy: a hook must never block a tool call, so a missing engine is not
# an error — but it is also no longer SILENT. Every script here used to `exit 0`
# without a word when `ana` or `jq` was absent, so a user whose hooks never fired
# had no way at all to find out why. Now it says so once per day, to the user
# only, and carries on.
set -uo pipefail

event="${1:?usage: _run.sh <event>}"

# Run the NEWEST engine available, not merely the first one on PATH.
#
# First-on-PATH is how every hook on the machine this was written on ran a 0.3.0
# engine for a whole release cycle: an old binary earlier on PATH shadowed the
# vendored copy, and nothing said so. A newer engine always reads an older
# ledger, so preferring the newest is safe, and every line a hook writes now
# names the engine version, so whichever one runs is visible.
version_of() { "$1" --version 2>/dev/null | awk 'NR==1{print $2}'; }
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
under() {   # is folder $2 the folder $1, or somewhere inside it?
  local at="$2"
  case "$at" in /*) ;; *) at="$PWD/$at" ;; esac
  while [ -n "$at" ]; do
    [ "$at" -ef "$1" ] && return 0
    at="${at%/*}"
  done
  return 1
}
in_project() {   # does the program $1 lie in the project this session is in?
  local root repo="$PWD"
  while [ -n "$repo" ] && [ ! -e "$repo/.git" ]; do repo="${repo%/*}"; done
  for root in "$PWD" "$repo" "${CLAUDE_PROJECT_DIR:-}"; do
    ! under "$root" "$HOME" && under "$root" "${1%/*}" && return 0
  done
  return 1
}
on_path=""
aside=""
while IFS= read -r cand; do
  if in_project "$cand"; then
    aside=" (the one inside the project is not used)"
  else
    on_path="$cand"
    break
  fi
done < <(type -aP ana 2>/dev/null)
ANA=""
best=""
for cand in "$HOME/.anamnesis/bin/ana" "$HOME/.anamnesis/bin/ana.exe" "$on_path"; do
  { [ -n "$cand" ] && [ -x "$cand" ]; } || continue
  v="$(version_of "$cand")"
  [ -n "$v" ] || continue
  if [ -z "$ANA" ] || newer "$v" "$best"; then
    ANA="$cand"
    best="$v"
  fi
done

if [ ! -x "${ANA:-}" ]; then
  stamp="$HOME/.anamnesis/.missing-engine-warned"
  today="$(date +%Y-%m-%d)"
  if [ "$(cat "$stamp" 2>/dev/null || true)" != "$today" ]; then
    mkdir -p "$(dirname "$stamp")" 2>/dev/null || true
    echo "$today" > "$stamp" 2>/dev/null || true
    printf '{"systemMessage":"anamnesis: no `ana` engine was found%s, so calibration hooks are doing nothing. Install it, or remove the plugin. See: https://github.com/Anbu-00001/Anamnesis#install"}\n' "$aside"
  fi
  exit 0
fi

exec "$ANA" hook "$event"
