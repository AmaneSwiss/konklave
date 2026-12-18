#!/bin/sh
# Builds Konklave for Linux, macOS and Windows, each for amd64 and arm64, into dist/.
# Usage: ./build.sh [TARGET …]   for example  ./build.sh linux-amd64
# Needs rustup and Python 3 with venv. The script fetches Zig, which compiles and links for all targets, by itself.
set -eu
cd "$(dirname "$0")"

ZIGBUILD=0.25.0
ZIG=0.17.1

triple() {
  case $1 in
    linux-amd64) echo x86_64-unknown-linux-musl ;;
    linux-arm64) echo aarch64-unknown-linux-musl ;;
    darwin-amd64) echo x86_64-apple-darwin ;;
    darwin-arm64) echo aarch64-apple-darwin ;;
    windows-amd64) echo x86_64-pc-windows-gnullvm ;;
    windows-arm64) echo aarch64-pc-windows-gnullvm ;;
    *) echo "Unknown target “$1”. Possible: linux, darwin or windows with -amd64 or -arm64." >&2; return 1 ;;
  esac
}

if [ $# -eq 0 ]; then
  set -- linux-amd64 linux-arm64 darwin-amd64 darwin-arm64 windows-amd64 windows-arm64
fi
for target in "$@"; do triple "$target" >/dev/null; done

# The version is only set in Cargo.toml. After a change, this updates the entries of Konklave in Cargo.lock and leaves
# all other packages as they are.
cargo metadata --locked --format-version 1 >/dev/null 2>&1 || cargo update --workspace

tools=$PWD/target/tools/zig-$ZIG-$ZIGBUILD
if [ ! -x "$tools/bin/cargo-zigbuild" ]; then
  python3 -m venv "$tools"
  "$tools/bin/pip" install --quiet --disable-pip-version-check "cargo-zigbuild==$ZIGBUILD" "ziglang==$ZIG"
fi
PATH=$tools/bin:$PATH

# Paths of the build machine do not belong in a program that others receive.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$PWD=konklave --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo"

# Oldest macOS the program should run on.
export MACOSX_DEPLOYMENT_TARGET=12.0

mkdir -p dist
for target in "$@"; do
  triple=$(triple "$target")
  ext=''
  case $target in windows-*) ext=.exe ;; esac
  rustup target add "$triple" >/dev/null 2>&1 || { echo "Rust does not know $triple. Is rustup installed?" >&2; exit 1; }
  cargo zigbuild --locked --release --package konklave --target "$triple"
  command cp -f "target/$triple/release/konklave$ext" "dist/konklave-$target$ext"
  echo "$target OK"
done
(cd dist && sha256sum konklave-* > SHA256SUMS)
