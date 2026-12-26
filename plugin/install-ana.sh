#!/usr/bin/env bash
# Fetch the prebuilt `ana` engine for this platform into ~/.anamnesis/bin, where
# the Anamnesis plugin's hooks look for it.
#
#   bash install-ana.sh [version]      # version defaults to "latest"
#
# The download is verified against the release's sha256.sum and FAILS CLOSED: if
# the checksum file is missing, or does not match, nothing is installed. From 0.6.0 on the
# build attestation is checked too when the GitHub CLI is signed in. A tool
# whose whole subject is not fooling yourself should not install an unverified
# binary because verification was inconvenient, nor say "installed" of one that
# does not start here.
set -euo pipefail

REPO="${ANAMNESIS_REPO:-Anbu-00001/Anamnesis}"
DEST="$HOME/.anamnesis/bin"

# The package is `anamnesis`; `ana` is only the binary's name, so naming `ana`
# here fails with "package ID specification `ana` did not match any packages".
BUILD_HINT="cargo install --git https://github.com/$REPO --locked"

# Linux has two builds. The first needs a glibc about as new as the one it was built on; the static
# one starts on any Linux, Alpine included, but takes up to twice as long over a large ledger.
bin=ana; ext=""; static=""
case "$(uname -s)-$(uname -m)" in
  # Git Bash, MSYS2 or Cygwin on Windows: Claude Code runs its hooks through Git Bash.
  MINGW*-x86_64|MSYS*-x86_64|CYGWIN*-x86_64)
                  target=x86_64-pc-windows-msvc; ext=".exe"; bin=ana.exe ;;
  Linux-x86_64)   target=x86_64-unknown-linux-gnu; static=x86_64-unknown-linux-musl ;;
  Linux-aarch64)  target=aarch64-unknown-linux-gnu; static=aarch64-unknown-linux-musl ;;
  Darwin-x86_64)  target=x86_64-apple-darwin ;;
  Darwin-arm64)   target=aarch64-apple-darwin ;;
  *) echo "No prebuilt binary for $(uname -s)-$(uname -m)." >&2
     echo "Build instead:  $BUILD_HINT" >&2
     exit 1 ;;
esac

for tool in curl sha256sum; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    if [ "$tool" = "sha256sum" ] && command -v shasum >/dev/null 2>&1; then
      continue   # macOS ships `shasum -a 256` instead
    fi
    echo "missing required tool: $tool" >&2
    echo "Build instead:  $BUILD_HINT" >&2
    exit 1
  fi
done

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

ver="${1:-latest}"
# ANAMNESIS_RELEASE_BASE lets the test suite point this at a local directory;
# unset, it is the real release URL.
if [ -n "${ANAMNESIS_RELEASE_BASE:-}" ]; then
  base="$ANAMNESIS_RELEASE_BASE"
elif [ "$ver" = "latest" ]; then
  base="https://github.com/$REPO/releases/latest/download"
else
  base="https://github.com/$REPO/releases/download/$ver"
fi

# Beside its later place, because a binary in a temporary folder may be forbidden to start.
mkdir -p "$DEST"
tmp="$(mktemp -d "$DEST/.new.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

# The checksum comes from the same release as the binary, so it proves the download is
# intact, not who built it. From 0.6.0 every release file carries a GitHub build attestation
# tying it to this repository's release workflow. With the GitHub CLI signed in, it is
# checked and a failure stops the install; without it, the command to check it by hand is
# printed.
ATTEST_FROM_MINOR=6   # 0.6.0, the first release built with the attestation step
older_than_attestations() {
  case "$ver" in latest) return 1 ;; esac
  v="${ver#v}"
  major="${v%%.*}"; rest="${v#*.}"; minor="${rest%%.*}"
  case "$major$minor" in *[!0-9]*|"") return 1 ;; esac
  [ "$major" -eq 0 ] && [ "$minor" -lt "$ATTEST_FROM_MINOR" ]
}

# Download the build for one target and check it. What cannot be checked ends the script here.
obtain() {
  asset="ana-$1$ext"
  echo "↓ $base/$asset"
  if ! curl -fsSL "$base/$asset" -o "$tmp/$bin"; then
    echo "Download failed. Build instead:  $BUILD_HINT" >&2
    exit 1
  fi

  echo "↓ $base/sha256.sum"
  if ! curl -fsSL "$base/sha256.sum" -o "$tmp/sha256.sum"; then
    echo "No sha256.sum in this release — refusing to install an unverified binary." >&2
    echo "Build instead:  $BUILD_HINT" >&2
    exit 1
  fi

  want="$(grep -E "[ *]$asset\$" "$tmp/sha256.sum" | head -n1 | cut -d' ' -f1 || true)"
  if [ -z "$want" ]; then
    echo "sha256.sum does not list $asset — refusing to install." >&2
    exit 1
  fi
  got="$(sha256_of "$tmp/$bin")"
  if [ "$want" != "$got" ]; then
    echo "CHECKSUM MISMATCH for $asset" >&2
    echo "  expected $want" >&2
    echo "  got      $got" >&2
    echo "Nothing was installed." >&2
    exit 1
  fi
  echo "✓ sha256 verified"

  if [ -n "${ANAMNESIS_RELEASE_BASE:-}" ] || [ "${ANAMNESIS_SKIP_ATTESTATION:-}" = 1 ]; then
    :
  elif older_than_attestations; then
    echo "  (releases before 0.6.0 carry no build attestation)"
  elif command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1 \
       && gh attestation verify --help >/dev/null 2>&1; then
    # The last test matters: an older gh (Ubuntu's own package is 2.45) has no `attestation`
    # command, and treating "unknown command" as a failed verification blocked the install.
    if gh attestation verify "$tmp/$bin" --repo "$REPO" >/dev/null 2>&1; then
      echo "✓ build provenance verified (GitHub attestation from $REPO)"
    else
      echo "BUILD ATTESTATION FAILED for $asset: it was not built by $REPO's release workflow." >&2
      echo "Nothing was installed. (ANAMNESIS_SKIP_ATTESTATION=1 skips this check.)" >&2
      exit 1
    fi
  else
    echo "  provenance not checked (needs a GitHub CLI with the attestation command, signed in)."
    echo "  To check it yourself, with a current gh:"
    echo "    gh attestation verify ~/.anamnesis/bin/$bin --repo $REPO"
  fi
  chmod +x "$tmp/$bin"
}

# Whether it answers with its version and nothing before that. Under an older glibc the loader
# refuses the program, or starts it and complains above every answer it ever gives.
starts() {
  case "$("$tmp/$bin" --version 2>&1)" in "ana "*) return 0 ;; *) return 1 ;; esac
}

obtain "$target"
if [ -n "$static" ] && ! starts; then
  echo "  that build needs a newer glibc than this system has; taking the static one"
  obtain "$static"
fi
if ! starts; then
  echo "The prebuilt binary does not start here:" >&2
  "$tmp/$bin" --version >&2 || true
  echo "Nothing was installed. Build instead:  $BUILD_HINT" >&2
  exit 1
fi

mv "$tmp/$bin" "$DEST/$bin"
echo "✓ installed $("$DEST/$bin" --version) → $DEST/$bin"
echo "  add to PATH if you like:  export PATH=\"\$HOME/.anamnesis/bin:\$PATH\""
