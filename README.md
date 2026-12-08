# TermDeck

ターミナルのタブが増えすぎて、重くなる・どれが何の作業か分からなくなる。そんな悩みのための、**Mac の中だけで動く**ターミナルです。

**ウィンドウを閉じても、作業(シェルや `npm run dev` など)は裏で動き続けます。** 開き直せば、閉じる前の画面から続けられます。

> English: a macOS terminal whose sessions live in a background daemon. Close the window and your shells keep running; reopen and pick up where you left off. Everything stays on your Mac — nothing is sent anywhere.

## できること

- **閉じても消えない**: セッションは、常駐デーモンが持ちます。画面を閉じても、シェルもコマンドも動き続けます
- **一覧から再開**: 左の一覧から選ぶだけ。Mac の再起動後は、休止中として残り、「再開」で、最後のフォルダに戻れます(zsh では、最後のコマンドも入力して待ちます。実行はしません)
- **Project パネル**: セッションの出力に出た `localhost` のURLと、作業フォルダで作成・更新されたファイルが、右に出ます。押すと、ブラウザで開く・Finder で表示できます
- **管理**: 名前の変更、ピン留め、アーカイブ、削除、ドラッグでの並べ替え、出力ログまで含めた検索
- **ショートカット**: ⌘N 新規 / ⌘K 検索 / ⌘1〜9 切替 / ⌘P ピン留め
- **除外ルール**: ログに保存する前に、パスワードやキーに見える部分を伏せます(正規表現を、設定で足せます)
- **`myterm` コマンド**: 普通のターミナルからも、同じセッションに入れます

## 軽さ

測定値(Apple Silicon、待機中。2026-12 時点、作者の Mac での値です):

| | |
|---|---|
| 画面(本体 + WebKit)のメモリ | 約 72MB |
| デーモンのメモリ | 約 3MB |
| CPU(待機中) | 画面 約 0.2% / デーモン 約 0.1% |

Electron は使いません(Tauri + Rust)。

## 入れ方

1. [Releases](../../releases) から `TermDeck-*.zip` をダウンロードして、展開します
2. `TermDeck.app` を「アプリケーション」フォルダへ移します
3. 初回は、**開発元を確認できない**という警告が出ます(Apple への署名・公証をしていないためです)。次のどちらかで開いてください
   - アプリを **右クリック → 開く**
   - または、システム設定 → プライバシーとセキュリティ → 「このまま開く」
   - ターミナルで: `xattr -dr com.apple.quarantine /Applications/TermDeck.app`

`.sha256` ファイルで、ダウンロードの整合性を確認できます: `shasum -a 256 -c TermDeck-*.sha256`

配布するビルドは、**Apple Silicon(M1 以降)用**です。Intel Mac は、下の「ソースからビルド」を使ってください。

### ログイン時に、デーモンを自動で起動する(任意)

```sh
/Applications/TermDeck.app/Contents/MacOS/termd autostart on
```

解除: `... termd autostart off` / 確認: `... termd autostart status`。アプリを別の場所へ移したら、もう一度 `on` を実行してください。

### `myterm` コマンド(任意)

```sh
mkdir -p ~/.local/bin
ln -sf /Applications/TermDeck.app/Contents/MacOS/termd ~/.local/bin/myterm   # ~/.local/bin が PATH に入っていること
myterm            # 一覧と使い方
myterm new -n ショップサイト -C ~/my-site npm run dev
myterm attach ショップサイト    # Ctrl-] で切断(作業は動き続けます)
```

## データと安全性

- 保存先は、**自分の Mac の `~/.termdeck` だけ**です(自分だけが読める権限)。外部へは、何も送りません。アカウントも、クラウドもありません
- デーモンとの通信は、自分だけが使える Unix ソケット(`~/.termdeck/termd.sock`)です。ネットワークには、待ち受けません
- 出力ログには、**あなたが画面に出したものが、そのまま残ります**。除外ルールは、よくある形のパスワード・トークン・キーを伏せますが、**完全ではありません**。大切なものを画面に出さないでください。不安なときは、設定でルールを足すか、不要なセッションを削除してください(ログも消えます)
- 開けるのは、そのセッションの出力に出た `localhost` のURLと、そのセッションの作業フォルダの中のファイルだけです(実行されうる種類のファイルは、開かずに Finder で表示します)

## できないこと

- **Terminal.app や iTerm など、他のターミナルのタブには、後から入れません**(技術的に難しいため)。TermDeck の画面か、`myterm` から使います
- **Mac の再起動後、動いていたプロセス自体は復元できません**(フォルダ・履歴・最後のコマンドの復元と、再実行の提案までです)
- 「最後のコマンド」の記録は、**zsh だけ**です(macOS の標準シェル)
- macOS 専用です

## ソースからビルド

必要なもの: Rust(rustup)、Node.js 18 以上、Xcode Command Line Tools

```sh
git clone <このリポジトリ> && cd termdeck
./scripts/build-release.sh        # dist-release/ に zip ができます
```

構成: `daemon/`(Rust。PTY を持つ常駐デーモン + `termd` / `myterm` コマンド)、`app/`(Tauri 2 + xterm.js の画面)

## やめるとき

```sh
/Applications/TermDeck.app/Contents/MacOS/termd autostart off   # 自動起動を設定していた場合
```

アプリを終了して、`TermDeck.app` を削除します。記録も消すなら、`rm -rf ~/.termdeck` です。

## ライセンス

MIT
