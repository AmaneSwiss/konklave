#!/usr/bin/env bash
#
# Konklave for macOS: install, update or uninstall. Has to run with the Bash 3.2 of macOS.
#
#   Install or update:
#     curl -fsSL https://raw.githubusercontent.com/AmaneSwiss/konklave/main/install/darwin.sh | bash
#
#   Uninstall:
#     curl -fsSL https://raw.githubusercontent.com/AmaneSwiss/konklave/main/install/darwin.sh | bash -s -- --uninstall

set -euo pipefail

# ---- Where things are -------------------------------------------------------

REPO="https://github.com/AmaneSwiss/konklave"

PROGRAM_DIR="$HOME/Library/Application Support/konklave"
PROGRAM="$PROGRAM_DIR/konklave"
LINK_DIR="$HOME/.local/bin"
LINK="$LINK_DIR/konklave"

# Settings, dialogs and images. Konklave itself uses the same rule.
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/konklave"

# Downloads go next to the program, so that replacing it is a single rename.
NEW_PROGRAM="$PROGRAM_DIR/konklave.new"
CHECKSUMS="$PROGRAM_DIR/SHA256SUMS"

# ---- Helpers ----------------------------------------------------------------

fail() {
  echo "Error: $*" >&2
  exit 1
}

# Reads from the terminal, because standard input is the script itself with "curl | bash".
# Without a terminal the answer is no.
confirm() {
  local answer
  if ! (: < /dev/tty) 2> /dev/null; then
    return 1
  fi
  printf '%s [y/N] ' "$1" > /dev/tty
  read -r answer < /dev/tty
  [[ "$answer" == [yY] || "$answer" == [yY][eE][sS] ]]
}

# ---- Install ----------------------------------------------------------------

detect_architecture() {
  ARCH="amd64"
  # A terminal under Rosetta reports x86_64 on an Apple processor.
  if [[ "$(uname -m)" == "arm64" || "$(sysctl -in sysctl.proc_translated)" == "1" ]]; then
    ARCH="arm64"
  fi
}

# GitHub redirects "latest" to the page of the newest release. Its tag makes sure that program and
# checksums come from the same release.
find_latest_release() {
  local page
  page="$(curl -fsS -o /dev/null -w '%{redirect_url}' "$REPO/releases/latest")" || fail "GitHub cannot be reached."
  if [[ "$page" != */releases/tag/* ]]; then
    fail "There is no release yet."
  fi
  TAG="${page##*/}"
}

download() {
  FILE="konklave-darwin-$ARCH"
  local release="$REPO/releases/download/$TAG"

  echo "Downloading Konklave $TAG ($ARCH) ..."
  mkdir -p "$PROGRAM_DIR"
  trap 'rm -f "$NEW_PROGRAM" "$CHECKSUMS"' EXIT
  curl -fL --retry 3 --progress-bar -o "$NEW_PROGRAM" "$release/$FILE" || fail "The download failed."
  curl -fsSL --retry 3 -o "$CHECKSUMS" "$release/SHA256SUMS" || fail "The download failed."
}

verify() {
  local expected actual
  expected="$(awk -v file="$FILE" '$2 == file { print $1 }' "$CHECKSUMS")"
  actual="$(shasum -a 256 < "$NEW_PROGRAM" | awk '{ print $1 }')"
  if [[ -z "$expected" || "$actual" != "$expected" ]]; then
    fail "The checksum does not match. Nothing was installed."
  fi

  chmod 755 "$NEW_PROGRAM"
  "$NEW_PROGRAM" --version > /dev/null || fail "The program does not start here. Nothing was installed."
}

activate() {
  mv -f "$NEW_PROGRAM" "$PROGRAM"
  echo "Installed: $PROGRAM"
}

link_program() {
  mkdir -p "$LINK_DIR"
  if [[ -e "$LINK" && ! -L "$LINK" ]]; then
    echo "Note: $LINK is a file of its own and was left as it is."
  else
    ln -sfn "$PROGRAM" "$LINK"
  fi
}

show_next_step() {
  if [[ ":$PATH:" == *":$LINK_DIR:"* ]]; then
    echo "Start it with: konklave ~/path/to/project"
  else
    echo "$LINK_DIR is not in your PATH yet. Add it once, then open a new terminal:"
    echo "  echo 'export PATH=\"\$HOME/.local/bin:\$PATH\"' >> ~/.zprofile"
  fi
}

install_konklave() {
  detect_architecture
  find_latest_release
  download
  verify
  activate
  link_program
  show_next_step
}

# ---- Uninstall --------------------------------------------------------------

# Deleting the data under a running Konklave would break it.
require_stopped() {
  if pgrep -x -u "$(id -u)" konklave > /dev/null 2>&1; then
    fail "Konklave is still running. Stop it first, then try again."
  fi
}

remove_program() {
  # Only our own link, not a file or link of somebody else.
  if [[ -L "$LINK" && "$(readlink "$LINK")" == "$PROGRAM" ]]; then
    rm -f "$LINK"
  fi

  if [[ -e "$PROGRAM" ]]; then
    rm -f "$PROGRAM" "$NEW_PROGRAM" "$CHECKSUMS"
    rmdir "$PROGRAM_DIR" 2> /dev/null || echo "Note: $PROGRAM_DIR contains other files and was kept."
    echo "Removed: $PROGRAM"
  else
    echo "The program is not installed in $PROGRAM_DIR."
  fi
}

remove_data_if_wanted() {
  if [[ ! -d "$DATA_DIR" ]]; then
    return
  fi

  echo "Your settings, stored API keys, all dialogs and their images are in $DATA_DIR."
  if confirm "Delete them too? This cannot be undone."; then
    rm -rf "$DATA_DIR"
    echo "Removed: $DATA_DIR"
  else
    echo "Kept: $DATA_DIR"
  fi
}

uninstall_konklave() {
  require_stopped
  remove_program
  remove_data_if_wanted
  echo "Konklave has been uninstalled."
}

# ---- Start ------------------------------------------------------------------

main() {
  if [[ "$(uname -s)" != "Darwin" ]]; then
    fail "This script is for macOS. The others are listed at $REPO#installation"
  fi

  case "${1:-}" in
    "") install_konklave ;;
    --uninstall) uninstall_konklave ;;
    *) fail "Unknown option: $1. Only --uninstall is available." ;;
  esac
}

# On the last line, so that nothing runs if the download of this script breaks off.
main "$@"
