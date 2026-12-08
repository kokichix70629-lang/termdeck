//! シェル連携(zsh): 「最後の作業フォルダ」と「最後のコマンド」を、出力の中の目印から拾う。
//! zsh に小さなフックを足して、コマンド実行前とプロンプト表示前に、目印(OSC 7770)を出させる。
//! 目印はファイルを介さず出力に混ぜるだけなので、シェルが余計なファイルを書くことはない。
//! 再起動後の復元で、フォルダへ戻し、最後のコマンドを「入力だけ」して提案するために使う(自動実行はしない)。
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const START: &[u8] = b"\x1b]7770;";

/// 出力から、シェル連携の目印を取り出す。チャンクの切れ目をまたぐ分は持ち越す。
#[derive(Default)]
pub struct OscScanner {
    carry: Vec<u8>,
}

#[derive(Debug, PartialEq)]
pub enum Mark {
    /// 'c' = これから実行するコマンド
    Command(String),
    /// 'd' = プロンプトを表示した時点の作業フォルダ
    Dir(String),
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

impl OscScanner {
    pub fn feed(&mut self, data: &[u8]) -> Vec<Mark> {
        let mut buf = std::mem::take(&mut self.carry);
        buf.extend_from_slice(data);
        let mut marks = vec![];
        let mut pos = 0;
        while let Some(rel) = find(&buf[pos..], START) {
            let start = pos + rel;
            let body = start + START.len();
            // 終端は BEL(0x07) または ESC \
            let end = buf[body..].iter().position(|&b| b == 0x07 || b == 0x1b);
            match end {
                Some(e) => {
                    let payload = String::from_utf8_lossy(&buf[body..body + e]).to_string();
                    if let Some((k, v)) = payload.split_once(';') {
                        match k {
                            "c" => marks.push(Mark::Command(v.to_string())),
                            "d" => marks.push(Mark::Dir(v.to_string())),
                            _ => {}
                        }
                    }
                    pos = body + e + 1;
                }
                None => {
                    // 終端がまだ来ていない。長すぎるものは捨てて、短ければ次へ持ち越す
                    if buf.len() - start < 4096 {
                        self.carry = buf[start..].to_vec();
                    }
                    return marks;
                }
            }
        }
        // 開始の途中(ESC ] 77 まで)で切れている可能性に備えて、末尾を少し残す
        let keep = buf.len().saturating_sub(START.len() - 1).max(pos);
        self.carry = buf[keep..].to_vec();
        marks
    }
}

/// ログには、デーモン内部用の目印(OSC 7770)を残さない。
pub fn strip_marks(data: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    if find(data, START).is_none() {
        return std::borrow::Cow::Borrowed(data);
    }
    let mut out = Vec::with_capacity(data.len());
    let mut pos = 0;
    while let Some(rel) = find(&data[pos..], START) {
        let start = pos + rel;
        out.extend_from_slice(&data[pos..start]);
        let body = start + START.len();
        match data[body..].iter().position(|&b| b == 0x07 || b == 0x1b) {
            Some(e) => pos = body + e + 1 + usize::from(data[body + e] == 0x1b && data.get(body + e + 1) == Some(&b'\\')),
            None => return std::borrow::Cow::Owned(out), // 終端が無い = 途中で切れている。残りは捨てる
        }
    }
    out.extend_from_slice(&data[pos..]);
    std::borrow::Cow::Owned(out)
}

/* ---------------- zsh に足すフック ---------------- */

pub fn zdot_dir() -> PathBuf {
    crate::server::base_dir().join("zdot")
}

// ユーザー本人の設定ファイルを、そのまま先に読み込む。そのあとに、フックだけを足す。
// (VS Code などと同じ方式。ZDOTDIR は、設定を読み終えたら本来の値に戻す)
const ZSHENV: &str = r#"# TermDeck のシェル連携(自動生成)。ユーザー本人の .zshenv を、そのまま読み込む。
_td_user="${TERMDECK_REAL_ZDOTDIR:-$HOME}"
[[ -f "$_td_user/.zshenv" ]] && ZDOTDIR="$_td_user" source "$_td_user/.zshenv"
"#;
const ZPROFILE: &str = r#"# TermDeck のシェル連携(自動生成)
_td_user="${TERMDECK_REAL_ZDOTDIR:-$HOME}"
[[ -f "$_td_user/.zprofile" ]] && ZDOTDIR="$_td_user" source "$_td_user/.zprofile"
"#;
const ZSHRC: &str = r#"# TermDeck のシェル連携(自動生成)
_td_user="${TERMDECK_REAL_ZDOTDIR:-$HOME}"
[[ -f "$_td_user/.zshrc" ]] && ZDOTDIR="$_td_user" source "$_td_user/.zshrc"
if [[ -o interactive ]]; then
  autoload -Uz add-zsh-hook
  # 制御文字は空白にして、1行の目印にする(コマンドは「提案」に使うだけ。実行はしない)
  __td_preexec() { printf '\e]7770;c;%s\a' "${1//[$'\001'-$'\037']/ }" }
  __td_precmd()  { printf '\e]7770;d;%s\a' "${PWD//[$'\001'-$'\037']/ }" }
  add-zsh-hook preexec __td_preexec
  add-zsh-hook precmd __td_precmd
fi
# ZDOTDIR を、本来の値に戻す(以降の設定ファイル(.zlogin など)は、ユーザー本人のものを読む)
if [[ -n "$TERMDECK_REAL_ZDOTDIR" ]]; then export ZDOTDIR="$TERMDECK_REAL_ZDOTDIR"; else unset ZDOTDIR; fi
unset TERMDECK_REAL_ZDOTDIR _td_user
"#;

/// zsh 用の連携ファイルを用意する(起動のたびに作り直す)
pub fn ensure_files() {
    let d = zdot_dir();
    if std::fs::create_dir_all(&d).is_err() {
        return;
    }
    for (name, body) in [(".zshenv", ZSHENV), (".zprofile", ZPROFILE), (".zshrc", ZSHRC)] {
        let p = d.join(name);
        if std::fs::read_to_string(&p).ok().as_deref() != Some(body) {
            let _ = std::fs::write(&p, body);
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
        }
    }
}

pub fn is_zsh(shell: &str) -> bool {
    Path::new(shell).file_name().map(|n| n == "zsh").unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_marks_across_chunks() {
        let mut s = OscScanner::default();
        assert!(s.feed(b"\x1b]7770;c;npm run").is_empty());
        let m = s.feed(b" dev\x07out\r\n\x1b]7770;d;/Users/x/my-site\x07$ ");
        assert_eq!(m, vec![Mark::Command("npm run dev".into()), Mark::Dir("/Users/x/my-site".into())]);
    }
    #[test]
    fn start_marker_split_in_the_middle() {
        let mut s = OscScanner::default();
        assert!(s.feed(b"abc\x1b]77").is_empty());
        assert_eq!(s.feed(b"70;d;/tmp\x1b\\"), vec![Mark::Dir("/tmp".into())]);
    }
    #[test]
    fn ignores_unknown_and_garbage() {
        let mut s = OscScanner::default();
        assert!(s.feed(b"\x1b]7770;zzz\x07\x1b]7770;x;y\x07normal \x1b]0;title\x07").is_empty());
    }
    #[test]
    fn strips_marks_from_log() {
        let out = strip_marks(b"a\x1b]7770;c;secret cmd\x07b\x1b]7770;d;/x\x1b\\c");
        assert_eq!(&*out, b"abc");
        assert!(matches!(strip_marks(b"plain"), std::borrow::Cow::Borrowed(_)));
    }
}
