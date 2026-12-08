//! 1セッション = PTY + シェル + 画面状態(vt100) + ディスク上の出力ログ。
//! GUI/タブが無くてもシェルは生き続け、再接続時は vt100 が持つ「今の画面」を送り返す。
//!
//! メモリの使い方(軽さのため):
//! - 出力はディスクのログに書き、メモリに持つのは「いまの画面」だけ(vt100 のスクロールバックは持たない)
//! - 画面が追いつけないクライアントは、キューが満杯になった時点で切り離す(メモリが際限なく増えない)
//! - ログは、書く前に除外ルールで伏せ、上限(設定)を超えたら古い半分を捨てる
use crate::config::{self, Live};
use crate::shell::{self, Mark, OscScanner};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

fn nz(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v.max(2)).unwrap()
}

pub use crate::proto::SessionInfo;

pub enum Msg {
    Out(Vec<u8>),
    Exit,
}

/// 1クライアントに溜めておける出力の数(1つ最大16KB)。超えたら、そのクライアントを切り離す
const CLIENT_QUEUE: usize = 512;
/// 改行が来なくても、これ以上溜めたら、まとめてログに書く
const PENDING_MAX: usize = 8192;

struct Inner {
    parser: vt100::Parser,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    clients: Vec<(u64, SyncSender<Msg>)>,
    next_client: u64,
    log: File,
    log_len: u64,
    /// まだログに書いていない末尾(行の途中)。除外ルールが行をまたがないよう、行ごとにまとめて処理する
    pending: Vec<u8>,
    pending_at: Instant,
    alive: bool,
}

pub struct Session {
    pub info: Mutex<SessionInfo>,
    inner: Mutex<Inner>,
    dir: PathBuf,
    /// 再開したときの「前回の最後のコマンド」。最初のプロンプトが出たら、入力だけして待つ(Enter は押さない)
    suggest: Mutex<Option<String>>,
}

pub fn save_meta(info: &SessionInfo, dir: &PathBuf) {
    if let Ok(s) = serde_json::to_string_pretty(info) {
        let _ = fs::write(dir.join("meta.json"), s);
    }
}

/* ---------------- 出力ログ ---------------- */

fn log_write(g: &mut Inner, dir: &Path, chunk: &[u8], live: &Live) {
    if chunk.is_empty() {
        return;
    }
    let clean = shell::strip_marks(chunk);
    let out = live.redact(&clean);
    if g.log.write_all(&out).is_ok() {
        g.log_len += out.len() as u64;
    }
    let cap = live.cfg.log_max_mb as u64 * 1024 * 1024;
    if g.log_len > cap {
        trim_log(g, dir, cap);
    }
}

/// 上限を超えたら、新しい半分だけを残す(行の途中から始まらないよう、最初の改行の次から)
fn trim_log(g: &mut Inner, dir: &Path, cap: u64) {
    let path = dir.join("output.log");
    let Ok(mut f) = File::open(&path) else { return };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let keep = (cap / 2).min(len);
    if f.seek(SeekFrom::Start(len - keep)).is_err() {
        return;
    }
    let mut buf = Vec::with_capacity(keep as usize);
    if f.take(keep).read_to_end(&mut buf).is_err() {
        return;
    }
    let off = buf.iter().position(|&b| b == b'\n').map(|i| i + 1).unwrap_or(0);
    let tmp = dir.join("output.log.tmp");
    if fs::write(&tmp, &buf[off..]).is_err() || fs::rename(&tmp, &path).is_err() {
        return;
    }
    if let Ok(nf) = OpenOptions::new().create(true).append(true).open(&path) {
        g.log = nf;
        g.log_len = (buf.len() - off) as u64;
    }
}

/// 新しい出力を溜めて、完成した行の分だけログに書く
fn log_push(g: &mut Inner, dir: &Path, data: &[u8], live: &Live) {
    g.pending.extend_from_slice(data);
    g.pending_at = Instant::now();
    let cut = match g.pending.iter().rposition(|&b| b == b'\n') {
        Some(i) => i + 1,
        None if g.pending.len() > PENDING_MAX => g.pending.len(),
        None => 0,
    };
    if cut > 0 {
        let chunk: Vec<u8> = g.pending.drain(..cut).collect();
        log_write(g, dir, &chunk, live);
    }
}

fn log_flush(g: &mut Inner, dir: &Path, live: &Live) {
    if !g.pending.is_empty() {
        let chunk = std::mem::take(&mut g.pending);
        log_write(g, dir, &chunk, live);
    }
}

/* ---------------- シェル連携の目印 ---------------- */

fn apply_marks(s: &Session, marks: Vec<Mark>) {
    if marks.is_empty() {
        return;
    }
    // 最初のプロンプトが出たら、前回の最後のコマンドを「入力だけ」する(実行はしない。消すのも Enter で実行するのも、本人の操作)
    if marks.iter().any(|m| matches!(m, Mark::Dir(_))) {
        if let Some(text) = s.suggest.lock().unwrap().take() {
            let safe: String = text.chars().filter(|c| !c.is_control()).collect();
            if !safe.is_empty() {
                let mut g = s.inner.lock().unwrap();
                if g.alive {
                    let _ = g.writer.write_all(safe.as_bytes());
                }
            }
        }
    }
    let live = config::current();
    let mut i = s.info.lock().unwrap();
    let mut changed = false;
    for m in marks {
        match m {
            Mark::Command(c) => {
                let c = String::from_utf8_lossy(&live.redact(c.trim().as_bytes())).trim().chars().take(500).collect::<String>();
                if !c.is_empty() && i.last_cmd.as_deref() != Some(c.as_str()) {
                    i.last_cmd = Some(c);
                    changed = true;
                }
            }
            Mark::Dir(d) => {
                let d = d.trim();
                if Path::new(d).is_absolute() && i.last_cwd.as_deref() != Some(d) {
                    i.last_cwd = Some(d.to_string());
                    changed = true;
                }
            }
        }
    }
    if changed {
        save_meta(&i, &s.dir);
    }
}

impl Session {
    pub fn spawn(info: SessionInfo, cmd: Option<String>, cols: u16, rows: u16, dir: PathBuf) -> Result<Arc<Session>, String> {
        let mut info = info;
        let cmd_was_none = cmd.is_none();
        info.cmd = cmd.clone();
        info.alive = true;
        let pty = native_pty_system()
            .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .map_err(|x| format!("openpty: {x}"))?;
        let shell_path = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        let mut c = CommandBuilder::new(&shell_path);
        c.arg("-l");
        // 再開のときは、最後に作業していたフォルダへ戻る(無ければ、最初のフォルダ)
        let start = info.last_cwd.as_ref().filter(|p| Path::new(p).is_dir()).unwrap_or(&info.cwd).clone();
        c.cwd(&start);
        c.env("TERM", "xterm-256color");
        c.env("COLORTERM", "truecolor");
        if shell::is_zsh(&shell_path) {
            // ユーザー本人の設定を先に読み込んでから、フックだけを足す(設定は、読み終えたら元の場所に戻す)
            shell::ensure_files();
            c.env("TERMDECK_REAL_ZDOTDIR", std::env::var("ZDOTDIR").unwrap_or_default());
            c.env("ZDOTDIR", shell::zdot_dir());
        }
        let child = pty.slave.spawn_command(c).map_err(|x| format!("spawn: {x}"))?;
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader().map_err(|x| format!("reader: {x}"))?;
        let mut writer = pty.master.take_writer().map_err(|x| format!("writer: {x}"))?;
        if let Some(cmd) = cmd {
            let _ = writer.write_all(format!("{cmd}\n").as_bytes());
        }
        fs::create_dir_all(&dir).map_err(|x| x.to_string())?;
        let log = OpenOptions::new().create(true).append(true).open(dir.join("output.log")).map_err(|x| x.to_string())?;
        let log_len = log.metadata().map(|m| m.len()).unwrap_or(0);
        save_meta(&info, &dir);
        let mut urls = crate::artifacts::UrlTracker::load(&dir);
        let suggest = if cmd_was_none { info.last_cmd.clone() } else { None };

        let s = Arc::new(Session {
            info: Mutex::new(info),
            inner: Mutex::new(Inner {
                // 履歴はディスクのログにあるので、vt100 は「いまの画面」だけを持つ(スクロールバック 0)
                parser: vt100::Parser::new(nz(rows), nz(cols), 0),
                writer,
                master: pty.master,
                child,
                clients: vec![],
                next_client: 1,
                log,
                log_len,
                pending: vec![],
                pending_at: Instant::now(),
                alive: true,
            }),
            dir,
            suggest: Mutex::new(suggest),
        });

        let s2 = s.clone();
        thread::spawn(move || {
            let mut buf = [0u8; 16384];
            let mut scanner = OscScanner::default();
            let mut last_touch = Instant::now() - Duration::from_secs(5);
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if last_touch.elapsed().as_millis() > 1000 {
                            last_touch = Instant::now();
                            s2.info.lock().unwrap().last_active = crate::server::now_ms() as u64;
                        }
                        urls.feed(&buf[..n], crate::server::now_ms() as u64);
                        apply_marks(&s2, scanner.feed(&buf[..n]));
                        let live = config::current();
                        let data = buf[..n].to_vec();
                        let mut g = s2.inner.lock().unwrap();
                        g.parser.process(&data);
                        log_push(&mut g, &s2.dir, &data, &live);
                        // 画面が追いつけないクライアントは切り離す(メモリが増え続けるのを防ぐ。再接続すれば、いまの画面から再開できる)
                        g.clients.retain(|(_, tx)| tx.try_send(Msg::Out(data.clone())).is_ok());
                    }
                }
            }
            {
                let live = config::current();
                let mut g = s2.inner.lock().unwrap();
                log_flush(&mut g, &s2.dir, &live);
                let _ = g.child.wait();
                g.alive = false;
                g.clients.retain(|(_, tx)| tx.try_send(Msg::Exit).is_ok());
            }
            let mut i = s2.info.lock().unwrap();
            i.alive = false;
            save_meta(&i, &s2.dir);
        });

        // 出力が止まったあとの「行の途中」(プロンプトなど)を、少し待ってからログに書く
        let s3 = s.clone();
        thread::spawn(move || loop {
            thread::sleep(Duration::from_millis(500));
            let live = config::current();
            let mut g = s3.inner.lock().unwrap();
            if !g.alive {
                log_flush(&mut g, &s3.dir, &live);
                break;
            }
            if !g.pending.is_empty() && g.pending_at.elapsed() > Duration::from_millis(400) {
                log_flush(&mut g, &s3.dir, &live);
            }
        });
        Ok(s)
    }

    /// 接続。現在の画面(スナップショット)・以降の出力を受け取る Receiver・クライアントID を返す。
    /// 画面取得と購読を同じロックの中で行い、出力の取りこぼし/重複を防ぐ。
    pub fn attach(&self, cols: u16, rows: u16) -> (Vec<u8>, Receiver<Msg>, u64, bool) {
        let mut g = self.inner.lock().unwrap();
        if g.alive {
            let _ = g.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
            g.parser.screen_mut().set_size(nz(rows), nz(cols));
        }
        let mut snap = b"\x1b[2J\x1b[H".to_vec();
        snap.extend(g.parser.screen().state_formatted().into_bytes());
        let (tx, rx) = sync_channel(CLIENT_QUEUE);
        let id = g.next_client;
        g.next_client += 1;
        g.clients.push((id, tx));
        (snap, rx, id, g.alive)
    }

    pub fn detach(&self, client: u64) {
        self.inner.lock().unwrap().clients.retain(|(i, _)| *i != client);
    }

    pub fn input(&self, data: &[u8]) {
        let mut g = self.inner.lock().unwrap();
        if g.alive {
            let _ = g.writer.write_all(data);
        }
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let mut g = self.inner.lock().unwrap();
        if g.alive {
            let _ = g.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
            g.parser.screen_mut().set_size(nz(rows), nz(cols));
        }
    }

    pub fn kill(&self) {
        let mut g = self.inner.lock().unwrap();
        let _ = g.child.kill();
    }

    pub fn rename(&self, name: String) {
        let mut i = self.info.lock().unwrap();
        i.name = name;
        save_meta(&i, &self.dir);
    }

    pub fn set_order(&self, v: u64) {
        let mut i = self.info.lock().unwrap();
        i.order = v;
        save_meta(&i, &self.dir);
    }

    pub fn set_pinned(&self, v: bool) {
        let mut i = self.info.lock().unwrap();
        i.pinned = v;
        save_meta(&i, &self.dir);
    }

    pub fn set_archived(&self, v: bool) {
        let mut i = self.info.lock().unwrap();
        i.archived = v;
        save_meta(&i, &self.dir);
    }

    pub fn is_alive(&self) -> bool {
        self.inner.lock().unwrap().alive
    }
}
