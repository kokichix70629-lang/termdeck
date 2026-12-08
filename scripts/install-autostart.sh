#!/bin/bash
# Mac にログインしたとき、TermDeck のデーモン(termd)を自動で起動する。
# 解除: ./uninstall-autostart.sh
#  - 画面(TermDeck.app)は自動では開かない。デーモンだけが裏で動き、セッションを保持する。
#  - デーモンが異常終了したら、自動で起動し直す。「既に起動中」で終わったときは、起動し直さない。
set -euo pipefail
LABEL=com.termdeck.daemon
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$ROOT/daemon/target/release/termd"
[ -x "$BIN" ] || { echo "デーモンが見つかりません: $BIN"; echo "先に: cd $ROOT/daemon && cargo build --release"; exit 1; }
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
mkdir -p "$HOME/Library/LaunchAgents" "$HOME/.termdeck"
cat > "$PLIST" <<PL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>$LABEL</string>
  <key>ProgramArguments</key><array><string>$BIN</string><string>serve</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>ThrottleInterval</key><integer>10</integer>
  <key>StandardOutPath</key><string>$HOME/.termdeck/termd.log</string>
  <key>StandardErrorPath</key><string>$HOME/.termdeck/termd.log</string>
  <key>ProcessType</key><string>Background</string>
</dict></plist>
PL
plutil -lint "$PLIST" >/dev/null
UID_=$(id -u)
if pgrep -f "termd serve" >/dev/null; then
  echo "いま手動で動いているデーモンがあります。このまま使い続けられます(止めません)。"
  echo "次にログインしたときから、自動起動に切り替わります。いまから切り替えるには、デーモンを止めてから、もう一度このスクリプトを実行してください。"
  echo "※ デーモンを止めると、実行中のセッションの中身(シェル)は終了します。"
  launchctl bootout "gui/$UID_/$LABEL" 2>/dev/null || true
  exit 0
fi
launchctl bootout "gui/$UID_/$LABEL" 2>/dev/null || true
launchctl bootstrap "gui/$UID_" "$PLIST"
echo "設定しました。Mac にログインするたびに、デーモンが自動で起動します。"
echo "ログ: ~/.termdeck/termd.log / 解除: $ROOT/scripts/uninstall-autostart.sh"
