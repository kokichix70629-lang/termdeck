#!/bin/bash
# 配布用のビルド。デーモン(termd)をアプリの中に同梱した TermDeck.app と、zip を作る。
#   使い方: ./scripts/build-release.sh      → dist-release/ に TermDeck-<版>-<arch>.zip と .sha256
# 必要なもの: Rust(rustup) / Node.js 18 以上 / Xcode Command Line Tools
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$(pwd)
# ビルドした人のユーザー名やフォルダ名が、配布物の中に埋め込まれないようにする
# (後ろに書いた指定が優先されるので、広い HOME を先に、狭い ROOT を後に書く)
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build --remap-path-prefix=$ROOT=/src"
export CARGO_PROFILE_RELEASE_STRIP=true
source "$HOME/.cargo/env" 2>/dev/null || true
TRIPLE=$(rustc -vV | sed -n 's/^host: //p')
ARCH=$(uname -m)
VER=$(python3 -c "import json;print(json.load(open('app/src-tauri/tauri.conf.json'))['version'])")

echo "1/4 デーモンをビルド($TRIPLE)"
(cd daemon && cargo build --release)
mkdir -p app/src-tauri/binaries
cp daemon/target/release/termd "app/src-tauri/binaries/termd-$TRIPLE"

echo "2/4 アプリをビルド"
(cd app && npm ci --silent && npx tauri build --bundles app)
APP="app/src-tauri/target/release/bundle/macos/TermDeck.app"
[ -x "$APP/Contents/MacOS/termd" ] || { echo "デーモンが、アプリに同梱されていません"; exit 1; }

echo "3/4 署名(自己署名)と確認 ※ Apple の開発者アカウントでの署名・公証は、していません"
# 内側(デーモン)から先に、最後にアプリ全体を封印する。これをしないと、整合性の検証が通らない
codesign --force --sign - "$APP/Contents/MacOS/termd"
codesign --force --deep --sign - "$APP"
codesign --verify --deep --strict "$APP" && echo "  署名の整合性: OK" || { echo "  署名の整合性: 問題あり"; exit 1; }

echo "4/4 zip を作成"
OUT="dist-release"; mkdir -p "$OUT"
ZIP="$OUT/TermDeck-$VER-$ARCH.zip"; rm -f "$ZIP"
ditto -c -k --keepParent "$APP" "$ZIP"
(cd "$OUT" && shasum -a 256 "$(basename "$ZIP")" > "$(basename "$ZIP").sha256")
echo; echo "できました: $ROOT/$ZIP"; cat "$OUT/$(basename "$ZIP").sha256"
