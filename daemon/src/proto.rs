//! デーモンとクライアント間のプロトコル。
//! フレーム = [種別 1byte][長さ u32 BE][本体]。制御は JSON、端末データは生バイト。
use serde::{Deserialize, Serialize};
use std::io::{Read, Result, Write, Error, ErrorKind};

pub const T_REQ: u8 = 1; // クライアント→デーモン: JSON 要求
pub const T_RESP: u8 = 2; // デーモン→クライアント: JSON 応答
pub const T_OUT: u8 = 3; // デーモン→クライアント: 端末出力
pub const T_IN: u8 = 4; // クライアント→デーモン: キー入力
pub const T_RESIZE: u8 = 5; // クライアント→デーモン: cols(u16 BE) rows(u16 BE)
pub const T_EXIT: u8 = 6; // デーモン→クライアント: プロセス終了

const MAX_FRAME: usize = 16 * 1024 * 1024;

pub fn write_frame(w: &mut impl Write, t: u8, data: &[u8]) -> Result<()> {
    let mut h = [0u8; 5];
    h[0] = t;
    h[1..].copy_from_slice(&(data.len() as u32).to_be_bytes());
    w.write_all(&h)?;
    w.write_all(data)?;
    w.flush()
}

pub fn read_frame(r: &mut impl Read) -> Result<(u8, Vec<u8>)> {
    let mut h = [0u8; 5];
    r.read_exact(&mut h)?;
    let len = u32::from_be_bytes([h[1], h[2], h[3], h[4]]) as usize;
    if len > MAX_FRAME {
        return Err(Error::new(ErrorKind::InvalidData, "frame too large"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok((h[0], buf))
}

/// 設定(~/.termdeck/config.json)
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct Config {
    /// 出力ログに保存する前に、除外ルールに一致した部分を [REDACTED] に置き換える
    #[serde(default = "d_true")]
    pub redact_enabled: bool,
    /// 除外ルール(正規表現。1つにつき1要素)
    #[serde(default = "default_redact")]
    pub redact: Vec<String>,
    /// 画面に残す行数(スクロールバック)。メモリ上限の目安
    #[serde(default = "d_scrollback")]
    pub scrollback: u32,
    /// 出力ログの最大サイズ(MB / セッションごと)。超えたら古い半分を捨てる
    #[serde(default = "d_log_mb")]
    pub log_max_mb: u32,
}
fn d_true() -> bool {
    true
}
fn d_scrollback() -> u32 {
    5000
}
fn d_log_mb() -> u32 {
    50
}
/// 既定の除外ルール。パスワード・トークン・APIキーなど、よくある秘密を伏せる(完全ではない)
pub fn default_redact() -> Vec<String> {
    [
        r"(?i)\b(?:password|passwd|secret|token|api[_-]?key|access[_-]?key)\b\s*[=:]\s*[^\s\x00-\x1f]+",
        r"(?i)authorization:\s*(?:bearer|basic|token)?\s*[^\s\x00-\x1f]+",
        r"\bgh[pousr]_[A-Za-z0-9]{30,}\b",
        r"\bsk-[A-Za-z0-9_-]{20,}",
        r"\bAKIA[0-9A-Z]{16}\b",
        r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}",
        r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}
impl Default for Config {
    fn default() -> Self {
        Config { redact_enabled: true, redact: default_redact(), scrollback: d_scrollback(), log_max_mb: d_log_mb() }
    }
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct SessionInfo {
    pub id: String,
    pub name: String,
    pub cwd: String,
    pub created: u64,
    pub alive: bool,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    /// 起動時に実行したコマンド(再開で使う)
    #[serde(default)]
    pub cmd: Option<String>,
    /// 最後に出力があった時刻(ms)
    #[serde(default)]
    pub last_active: u64,
    /// 手動で並べた順番(0 = 未設定。未設定は作成順で末尾に並ぶ)
    #[serde(default)]
    pub order: u64,
    /// 最後に作業していたフォルダ(シェル連携で記録)。再開のとき、ここへ戻る
    #[serde(default)]
    pub last_cwd: Option<String>,
    /// 最後に実行したコマンド(シェル連携で記録。除外ルール適用済み)。再開のとき、入力だけして提案する
    #[serde(default)]
    pub last_cmd: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct UrlOut {
    pub url: String,
    /// いま接続できるか(動いているか)
    pub up: bool,
    pub seen: u64,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct FileOut {
    /// 作業フォルダからの相対パス
    pub rel: String,
    /// "created"(新規) / "modified"(更新)
    pub kind: String,
    pub mtime: u64,
    pub size: u64,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Req {
    New { cwd: Option<String>, cmd: Option<String>, name: Option<String>, cols: u16, rows: u16 },
    List,
    Attach { id: String, cols: u16, rows: u16 },
    Kill { id: String },
    Rename { id: String, name: String },
    Pin { id: String, pinned: bool },
    /// 並び順を保存する。ids の並びが、そのまま新しい順番になる
    Reorder { ids: Vec<String> },
    Archive { id: String, archived: bool },
    /// セッションと保存ログを完全に削除する
    Delete { id: String },
    /// 終了済み/再起動後のセッションを、同じフォルダ・コマンドで起動し直す
    Resume { id: String, cols: u16, rows: u16 },
    /// 名前・フォルダ・出力ログから探す
    Search { q: String },
    /// そのセッションのURL・ファイル(成果物)を調べる
    Artifacts { id: String },
    GetConfig,
    SetConfig { config: Config },
    /// 検出済みのURLを、ブラウザで開く
    OpenUrl { id: String, url: String },
    /// 作業フォルダの中のファイルを開く(reveal=true なら Finder で表示)
    OpenPath { id: String, rel: String, reveal: bool },
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "res", rename_all = "snake_case")]
pub enum Resp {
    Ok,
    Err { msg: String },
    Created { id: String },
    List { sessions: Vec<SessionInfo> },
    Attached { alive: bool },
    Found { ids: Vec<String> },
    Artifacts { urls: Vec<UrlOut>, files: Vec<FileOut>, truncated: bool },
    Opened { how: String },
    Config { config: Config },
}
