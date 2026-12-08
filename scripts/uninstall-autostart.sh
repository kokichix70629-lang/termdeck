#!/bin/bash
# 自動起動を解除する。動いているデーモンと、セッションは止めない(止めるのは、次の再起動のとき)。
set -euo pipefail
LABEL=com.termdeck.daemon
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
echo "注意: launchd が管理しているデーモンは、解除すると止まり、中のセッション(シェル)も終了します。"
launchctl bootout "gui/$(id -u)/$LABEL" 2>/dev/null || true
rm -f "$PLIST"
echo "解除しました。"
