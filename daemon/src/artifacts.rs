//! 成果物の検出(フェーズ3)。
//! - 出力に出たローカルURL: 出力を流すときに軽く確認して、セッションごとに urls.json へ保存する
//! - 作業フォルダで作成・更新されたファイル: 見るときに走査する(常時監視はしないので、待機中の負荷は0)
//! - 「開く」: そのセッションで検出したURL / 作業フォルダの中のファイルだけ。実行形式は開かず Finder で表示する
use crate::proto::FileOut;
use serde::{Deserialize, Serialize};
use std::fs;
use std::net::{SocketAddr, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, UNIX_EPOCH};

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct UrlHit {
    pub url: String,
    pub seen: u64,
}

/* ---------------- 出力からURLを見つける ---------------- */

/// 色や画面制御の文字を取り除く。その他の制御文字は「区切り」(空白)にする。
pub fn strip_ansi(data: &[u8]) -> String {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        let b = data[i];
        if b == 0x1b {
            i += 1;
            if i >= data.len() {
                break;
            }
            match data[i] {
                b'[' => {
                    i += 1;
                    while i < data.len() && !(0x40..=0x7e).contains(&data[i]) {
                        i += 1;
                    }
                    i += 1;
                }
                b']' => {
                    i += 1;
                    while i < data.len() && data[i] != 0x07 {
                        if data[i] == 0x1b && i + 1 < data.len() && data[i + 1] == b'\\' {
                            i += 1;
                            break;
                        }
                        i += 1;
                    }
                    i += 1;
                }
                _ => i += 1,
            }
            continue;
        }
        out.push(if b < 0x20 && b != b'\n' { b' ' } else { b });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const LOCAL: [&str; 4] = ["localhost", "127.0.0.1", "0.0.0.0", "[::1]"];
fn is_term(c: char) -> bool {
    c.is_whitespace() || c.is_control() || "\"'<>)}\\|`".contains(c)
}

/// テキストの中から、ローカル(localhost 等)のURLだけを取り出す。
/// URLの後ろに区切りが無いもの(途中で切れている可能性)は、まだ数えない。
pub fn extract_urls(text: &str) -> Vec<String> {
    let lower = text.to_ascii_lowercase();
    let mut found = vec![];
    let mut from = 0;
    while let Some(p) = lower[from..].find("http") {
        let start = from + p;
        from = start + 4;
        let (https, scheme_len) = if lower[start..].starts_with("https://") {
            (true, 8)
        } else if lower[start..].starts_with("http://") {
            (false, 7)
        } else {
            continue;
        };
        let after = &text[start + scheme_len..];
        let (host, rest) = if after.starts_with('[') {
            match after.find(']') {
                Some(i) => after.split_at(i + 1),
                None => continue,
            }
        } else {
            let i = after.find(|c: char| c == ':' || c == '/' || c == '?' || c == '#' || is_term(c)).unwrap_or(after.len());
            after.split_at(i)
        };
        let host_l = host.to_ascii_lowercase();
        if !LOCAL.contains(&host_l.as_str()) {
            continue;
        }
        let mut port = String::new();
        let mut tail = rest;
        if let Some(r) = tail.strip_prefix(':') {
            let digits: String = r.chars().take_while(|c| c.is_ascii_digit()).collect();
            match digits.parse::<u32>() {
                Ok(n) if (1..=65535).contains(&n) && digits.len() <= 5 => {}
                _ => continue,
            }
            tail = &r[digits.len()..];
            port = digits;
        }
        let pend = tail.find(is_term).unwrap_or(tail.len());
        if pend == tail.len() {
            continue; // 区切りが無い = 出力の途中かもしれない
        }
        let mut path = tail[..pend].trim_end_matches(|c: char| ".,;:!?]".contains(c)).to_string();
        if !path.is_empty() && !path.starts_with(['/', '?', '#']) {
            continue; // http://localhost:3000foo のようなものは除く
        }
        if path.len() > 200 {
            let mut cut = 200;
            while !path.is_char_boundary(cut) {
                cut -= 1;
            }
            path.truncate(cut);
        }
        let host_n = if host_l == "0.0.0.0" { "localhost".to_string() } else { host_l };
        let port_s = if port.is_empty() { String::new() } else { format!(":{port}") };
        found.push(format!("{}://{}{}{}", if https { "https" } else { "http" }, host_n, port_s, path));
    }
    found
}

fn origin(url: &str) -> String {
    let rest = url.splitn(2, "://").collect::<Vec<_>>();
    let after = rest.get(1).copied().unwrap_or("");
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    format!("{}://{}", rest[0], &after[..end])
}

/// 出力を流しながらURLを集める。チャンクの切れ目をまたぐURLのため、末尾を少し持ち越す。
pub struct UrlTracker {
    carry: Vec<u8>,
    hits: Vec<UrlHit>,
    file: PathBuf,
}

impl UrlTracker {
    pub fn load(dir: &Path) -> Self {
        let file = dir.join("urls.json");
        let hits = fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        UrlTracker { carry: vec![], hits, file }
    }
    pub fn hits(&self) -> Vec<UrlHit> {
        let mut v = self.hits.clone();
        v.sort_by(|a, b| b.seen.cmp(&a.seen));
        v
    }
    pub fn feed(&mut self, data: &[u8], now: u64) {
        let mut buf = std::mem::take(&mut self.carry);
        buf.extend_from_slice(data);
        if buf.windows(3).any(|w| w == b"://") {
            let text = strip_ansi(&buf);
            let mut changed = false;
            for u in extract_urls(&text) {
                changed |= self.add(u, now);
            }
            if changed {
                self.save();
            }
        }
        let keep = buf.len().saturating_sub(160);
        self.carry = buf[keep..].to_vec();
    }
    fn add(&mut self, url: String, now: u64) -> bool {
        let key = origin(&url);
        if let Some(h) = self.hits.iter_mut().find(|h| origin(&h.url) == key) {
            if h.url != url {
                h.url = url;
                h.seen = now;
                return true;
            }
            h.seen = now; // 同じURLの再表示。保存はしない(出力のたびに書き込まない)
            return false;
        }
        self.hits.push(UrlHit { url, seen: now });
        if self.hits.len() > 20 {
            self.hits.sort_by(|a, b| b.seen.cmp(&a.seen));
            self.hits.truncate(20);
        }
        true
    }
    fn save(&self) {
        if let Ok(s) = serde_json::to_string(&self.hits) {
            let _ = fs::write(&self.file, s);
        }
    }
}

/// そのURLに、いま接続できるか(ローカルだけ。外へは問い合わせない)
pub fn probe(url: &str) -> bool {
    let rest = url.splitn(2, "://").nth(1).unwrap_or("");
    let https = url.starts_with("https");
    let hp = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let (host, port) = if let Some(i) = hp.rfind(':').filter(|&i| !hp[i..].contains(']')) {
        (&hp[..i], hp[i + 1..].parse::<u16>().unwrap_or(if https { 443 } else { 80 }))
    } else {
        (hp, if https { 443 } else { 80 })
    };
    let addrs: Vec<SocketAddr> = match host {
        "localhost" => vec![SocketAddr::from(([127, 0, 0, 1], port)), SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port))],
        "127.0.0.1" => vec![SocketAddr::from(([127, 0, 0, 1], port))],
        "[::1]" => vec![SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port))],
        _ => return false,
    };
    addrs.iter().any(|a| TcpStream::connect_timeout(a, Duration::from_millis(250)).is_ok())
}

/* ---------------- 作業フォルダのファイル ---------------- */

pub struct Scan {
    pub files: Vec<FileOut>,
    pub truncated: bool,
}
const SKIP_DIRS: [&str; 6] = ["node_modules", "target", "__pycache__", "venv", "Library", "Pods"];
const MAX_VISIT: usize = 20_000;

fn ms(t: std::io::Result<std::time::SystemTime>) -> u64 {
    t.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// since_ms 以降に作成・更新されたファイルを新しい順に返す。
/// ホームフォルダや / が作業場所のときは、直下のファイルだけ(全体を走査しない)。
pub fn scan_files(root: &Path, since_ms: u64) -> Scan {
    let canon = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let home = std::env::var("HOME").ok().and_then(|h| fs::canonicalize(h).ok());
    let max_depth = if Some(&canon) == home.as_ref() || canon == Path::new("/") { 0 } else { 6 };
    let (mut files, mut visited, mut truncated) = (vec![], 0usize, false);
    let mut stack = vec![(canon.clone(), 0usize)];
    'walk: while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            visited += 1;
            if visited > MAX_VISIT {
                truncated = true;
                break 'walk;
            }
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                continue; // リンクは辿らない(フォルダの外へ出ないように)
            }
            if ft.is_dir() {
                if depth < max_depth && !SKIP_DIRS.contains(&name.as_str()) {
                    stack.push((e.path(), depth + 1));
                }
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let Ok(md) = e.metadata() else { continue };
            let mtime = ms(md.modified());
            if mtime < since_ms {
                continue;
            }
            let kind = if ms(md.created()) >= since_ms { "created" } else { "modified" };
            let rel = e.path().strip_prefix(&canon).map(|p| p.to_string_lossy().to_string()).unwrap_or(name);
            files.push(FileOut { rel, kind: kind.into(), mtime, size: md.len() });
        }
    }
    files.sort_by(|a, b| b.mtime.cmp(&a.mtime));
    files.truncate(200);
    Scan { files, truncated }
}

/* ---------------- 開く ---------------- */

/// そのまま開いてよい種類(文書・画像・音声など)。スクリプトやアプリは、開くと実行されることがあるので含めない。
const OPENABLE: [&str; 23] = [
    "html", "htm", "md", "txt", "json", "csv", "png", "jpg", "jpeg", "gif", "webp", "svg", "pdf", "css", "xml", "log", "yml", "yaml", "toml", "mp3", "wav", "mp4", "mov",
];

fn open_bin() -> String {
    std::env::var("TERMD_OPEN_BIN").unwrap_or_else(|_| "open".into()) // 試験用に差し替えできる
}
fn run_open(args: &[&str]) -> Result<(), String> {
    Command::new(open_bin()).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().map_err(|e| format!("開けませんでした: {e}")).and_then(|s| if s.success() { Ok(()) } else { Err("開けませんでした".into()) })
}

pub fn open_url(url: &str) -> Result<(), String> {
    run_open(&[url])
}

/// 作業フォルダの中のファイルだけを開く。".." や、リンクでフォルダの外へ出るものは断る。
/// 戻り値: "opened"(開いた) / "revealed"(Finder で表示した)
pub fn open_path(cwd: &Path, rel: &str, reveal: bool) -> Result<&'static str, String> {
    let rp = Path::new(rel);
    if rel.is_empty() || rp.is_absolute() || rp.components().any(|c| matches!(c, Component::ParentDir | Component::Prefix(_) | Component::RootDir)) {
        return Err("不正なパスです".into());
    }
    let root = fs::canonicalize(cwd).map_err(|_| "作業フォルダが見つかりません".to_string())?;
    let full = fs::canonicalize(root.join(rp)).map_err(|_| "ファイルが見つかりません".to_string())?;
    if !full.starts_with(&root) {
        return Err("作業フォルダの外のファイルは開けません".into());
    }
    if !full.is_file() {
        return Err("ファイルが見つかりません".into());
    }
    let ext = full.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let p = full.to_string_lossy().to_string();
    if !reveal && OPENABLE.contains(&ext.as_str()) {
        run_open(&["--", &p])?;
        Ok("opened")
    } else {
        run_open(&["-R", &p])?;
        Ok("revealed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_and_basic() {
        let s = strip_ansi(b"\x1b[32mLocal:\x1b[0m   \x1b[36mhttp://localhost:\x1b[1m3000\x1b[22m/\x1b[0m\r\n");
        assert_eq!(extract_urls(&s), vec!["http://localhost:3000/"]);
    }
    #[test]
    fn python_server() {
        let s = "Serving HTTP on 0.0.0.0 port 8765 (http://0.0.0.0:8765/) ...\n";
        assert_eq!(extract_urls(s), vec!["http://localhost:8765/"]);
    }
    #[test]
    fn ignores_non_local_and_partial() {
        assert!(extract_urls("see https://example.com/a and http://192.168.1.5:3000/ \n").is_empty());
        assert!(extract_urls("http://localhost:30").is_empty()); // 末尾で切れている
        assert!(extract_urls("http://localhost:3000foo \n").is_empty());
        assert!(extract_urls("http://localhost:99999/ \n").is_empty());
        assert!(extract_urls("http://localhost.evil.com:3000/ \n").is_empty());
    }
    #[test]
    fn trims_punctuation_and_ipv6() {
        assert_eq!(extract_urls("open http://localhost:5173/app.\n"), vec!["http://localhost:5173/app"]);
        assert_eq!(extract_urls("[http://127.0.0.1:4000/x]\n"), vec!["http://127.0.0.1:4000/x"]);
        assert_eq!(extract_urls("http://[::1]:8080/ \n"), vec!["http://[::1]:8080/"]);
    }
    #[test]
    fn split_across_chunks() {
        let dir = std::env::temp_dir().join(format!("termd-t-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut t = UrlTracker::load(&dir);
        t.feed(b"ready at http://localhost:30", 1);
        assert!(t.hits().is_empty());
        t.feed(b"00/dash\r\n", 2);
        assert_eq!(t.hits()[0].url, "http://localhost:3000/dash");
        t.feed(b"again http://localhost:3000/dash \n", 3); // 同じものは増えない
        assert_eq!(t.hits().len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn open_path_guards() {
        let dir = std::env::temp_dir().join(format!("termd-p-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("ok.html"), "x").unwrap();
        let outside = std::env::temp_dir().join(format!("termd-out-{}", std::process::id()));
        fs::write(&outside, "secret").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("link.txt")).unwrap();
        unsafe { std::env::set_var("TERMD_OPEN_BIN", "true") };
        assert_eq!(open_path(&dir, "ok.html", false), Ok("opened"));
        assert!(open_path(&dir, "../x", false).is_err());
        assert!(open_path(&dir, "/etc/hosts", false).is_err());
        assert!(open_path(&dir, "link.txt", false).is_err(), "リンクでフォルダの外へ出られない");
        assert!(open_path(&dir, "sub", false).is_err());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_file(&outside);
    }
}
