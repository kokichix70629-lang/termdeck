//! 設定(~/.termdeck/config.json)と、出力ログに保存する前の「除外ルール」。
//! 除外ルールは正規表現で、一致した部分を [REDACTED] に置き換えてからディスクに書く。
//! (画面の表示そのものは変えない。保存されるログだけが対象)
use crate::proto::Config;
use regex::bytes::{Regex, RegexBuilder, RegexSet, RegexSetBuilder};
use std::borrow::Cow;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, RwLock};

pub const MAX_PATTERNS: usize = 50;
pub const MAX_PATTERN_LEN: usize = 500;

pub struct Live {
    pub cfg: Config,
    set: Option<RegexSet>,
    regs: Vec<Regex>,
}

impl Live {
    fn build(cfg: Config) -> Result<Live, String> {
        let cfg = sanitize(cfg);
        let mut regs = vec![];
        for (i, p) in cfg.redact.iter().enumerate() {
            let r = RegexBuilder::new(p).size_limit(2 << 20).build().map_err(|e| format!("{}行目の正規表現が正しくありません: {}", i + 1, first_line(&e.to_string())))?;
            regs.push(r);
        }
        let set = if regs.is_empty() { None } else { RegexSetBuilder::new(&cfg.redact).size_limit(8 << 20).build().ok() };
        Ok(Live { cfg, set, regs })
    }

    /// 除外ルールに一致した部分を伏せる。一致が無ければ、元のデータをそのまま返す(コピーしない)。
    pub fn redact<'a>(&self, data: &'a [u8]) -> Cow<'a, [u8]> {
        if !self.cfg.redact_enabled || self.regs.is_empty() {
            return Cow::Borrowed(data);
        }
        // まず「どれか一致するか」を1回の走査で調べる(大量出力でも軽くするため)
        if let Some(set) = &self.set {
            if !set.is_match(data) {
                return Cow::Borrowed(data);
            }
        }
        let mut cur: Cow<[u8]> = Cow::Borrowed(data);
        for r in &self.regs {
            if let Cow::Owned(v) = r.replace_all(&cur, &b"[REDACTED]"[..]) {
                cur = Cow::Owned(v);
            }
        }
        cur
    }
}

fn first_line(s: &str) -> String {
    s.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or(s).trim().to_string()
}

/// 値を、安全な範囲に収める
pub fn sanitize(mut c: Config) -> Config {
    c.redact = c.redact.into_iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).map(|p| p.chars().take(MAX_PATTERN_LEN).collect()).take(MAX_PATTERNS).collect();
    c.scrollback = c.scrollback.clamp(100, 100_000);
    c.log_max_mb = c.log_max_mb.clamp(1, 10_240);
    c
}

static LIVE: RwLock<Option<Arc<Live>>> = RwLock::new(None);

fn path() -> std::path::PathBuf {
    crate::server::base_dir().join("config.json")
}

pub fn current() -> Arc<Live> {
    if let Some(l) = LIVE.read().unwrap().as_ref() {
        return l.clone();
    }
    let l = Arc::new(Live::build(Config::default()).expect("既定の除外ルールは正しいはず"));
    *LIVE.write().unwrap() = Some(l.clone());
    l
}

/// 起動時に読み込む。壊れていたり、正規表現が不正なら、既定値で起動する(落ちない)。
pub fn load() {
    let cfg = std::fs::read_to_string(path()).ok().and_then(|t| serde_json::from_str::<Config>(&t).ok()).unwrap_or_default();
    let live = Live::build(cfg).or_else(|_| Live::build(Config::default())).expect("既定値は正しい");
    *LIVE.write().unwrap() = Some(Arc::new(live));
}

/// 検証して、保存して、すぐ反映する。正規表現が不正なら、何も変えずにエラーを返す。
pub fn apply(cfg: Config) -> Result<Config, String> {
    let live = Live::build(cfg)?;
    let cfg = live.cfg.clone();
    let tmp = path().with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&cfg).unwrap()).map_err(|e| e.to_string())?;
    let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    std::fs::rename(&tmp, path()).map_err(|e| e.to_string())?;
    *LIVE.write().unwrap() = Some(Arc::new(live));
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(extra: &[&str]) -> Live {
        let mut c = Config::default();
        c.redact.extend(extra.iter().map(|s| s.to_string()));
        Live::build(c).unwrap()
    }

    #[test]
    fn default_rules_hide_common_secrets() {
        let l = live(&[]);
        for (input, secret) in [
            ("export API_KEY=abcd1234efgh\n", "abcd1234efgh"),
            ("password: hunter2\n", "hunter2"),
            ("token = ghp_abcdefghijklmnopqrstuvwxyz0123456789\n", "ghp_abcdefghijkl"),
            ("OPENAI sk-ant-api03-abcdefghijklmnopqrstuvwxyz\n", "sk-ant-api03"),
            ("aws AKIAABCDEFGHIJKLMNOP here\n", "AKIAABCDEFGHIJKLMNOP"),
            ("Authorization: Bearer abc.def.ghi\n", "abc.def.ghi"),
            ("jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghijk\n", "eyJhbGciOiJIUzI1NiJ9"),
            ("-----BEGIN RSA PRIVATE KEY-----\nMIIEabc\n-----END RSA PRIVATE KEY-----\n", "MIIEabc"),
        ] {
            let out = l.redact(input.as_bytes());
            let s = String::from_utf8_lossy(&out);
            assert!(s.contains("[REDACTED]"), "伏せられていない: {input:?} -> {s:?}");
            assert!(!s.contains(secret), "秘密が残っている: {input:?} -> {s:?}");
        }
    }

    #[test]
    fn normal_output_is_untouched_and_not_copied() {
        let l = live(&[]);
        let data = b"Compiled successfully in 120ms\r\n\x1b[32mready\x1b[0m http://localhost:3000\r\n";
        assert!(matches!(l.redact(data), Cow::Borrowed(_)), "一致しないときはコピーしない");
    }

    #[test]
    fn rules_do_not_eat_terminal_control_chars() {
        // 末尾のBELや改行を巻き込まない(巻き込むと、ログの再生で表示が壊れる)
        let l = live(&[]);
        let out = l.redact(b"token=abc\x07next\n");
        assert!(out.windows(1).any(|w| w == b"\x07") && out.ends_with(b"next\n"), "{:?}", String::from_utf8_lossy(&out));
    }

    #[test]
    fn user_rule_and_disable() {
        let mut c = Config::default();
        c.redact = vec![r"社外秘\S*".into()];
        let l = Live::build(c.clone()).unwrap();
        assert_eq!(&*l.redact("これは社外秘ABC です".as_bytes()), "これは[REDACTED] です".as_bytes());
        c.redact_enabled = false;
        let l = Live::build(c).unwrap();
        assert!(matches!(l.redact("社外秘ABC".as_bytes()), Cow::Borrowed(_)));
    }

    #[test]
    fn invalid_regex_is_rejected_with_line_number() {
        let mut c = Config::default();
        c.redact = vec!["ok".into(), "(unclosed".into()];
        let e = Live::build(c).err().unwrap();
        assert!(e.contains("2行目"), "{e}");
    }

    #[test]
    fn limits_are_clamped() {
        let mut c = Config::default();
        c.scrollback = 1;
        c.log_max_mb = 0;
        c.redact = (0..80).map(|i| format!("p{i}")).collect();
        let c = sanitize(c);
        assert_eq!((c.scrollback, c.log_max_mb, c.redact.len()), (100, 1, MAX_PATTERNS));
    }

    #[test]
    fn catastrophic_patterns_stay_linear() {
        // Rust の regex は、バックトラックしないので、(a+)+ のような悪意あるパターンでも固まらない
        let l = live(&["(a+)+$"]);
        let t = std::time::Instant::now();
        let _ = l.redact(&vec![b'a'; 200_000]);
        assert!(t.elapsed().as_millis() < 2000, "遅すぎる: {:?}", t.elapsed());
    }
}
