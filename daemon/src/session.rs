//! 1セッション = PTY + シェル + 画面状態(vt100) + ディスク上の出力ログ。
//! GUI/タブが無くてもシェルは生き続け、再接続時は vt100 が持つ「今の画面」を送り返す。
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::num::NonZeroU16;
use std::thread;

fn nz(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v.max(2)).unwrap()
}

pub use crate::proto::SessionInfo;

pub enum Msg {
    Out(Vec<u8>),
    Exit,
}

struct Inner {
    parser: vt100::Parser,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    clients: Vec<(u64, Sender<Msg>)>,
    next_client: u64,
    log: File,
    alive: bool,
}

pub struct Session {
    pub info: Mutex<SessionInfo>,
    inner: Mutex<Inner>,
    dir: PathBuf,
}

fn save_meta(info: &SessionInfo, dir: &PathBuf) {
    if let Ok(s) = serde_json::to_string_pretty(info) {
        let _ = fs::write(dir.join("meta.json"), s);
    }
}

impl Session {
    pub fn spawn(info: SessionInfo, cmd: Option<String>, cols: u16, rows: u16, dir: PathBuf) -> Result<Arc<Session>, String> {
        let pty = native_pty_system()
            .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .map_err(|x| format!("openpty: {x}"))?;
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        let mut c = CommandBuilder::new(&shell);
        c.arg("-l");
        c.cwd(&info.cwd);
        c.env("TERM", "xterm-256color");
        c.env("COLORTERM", "truecolor");
        let child = pty.slave.spawn_command(c).map_err(|x| format!("spawn: {x}"))?;
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader().map_err(|x| format!("reader: {x}"))?;
        let mut writer = pty.master.take_writer().map_err(|x| format!("writer: {x}"))?;
        if let Some(cmd) = cmd {
            let _ = writer.write_all(format!("{cmd}\n").as_bytes());
        }
        fs::create_dir_all(&dir).map_err(|x| x.to_string())?;
        let log = OpenOptions::new().create(true).append(true).open(dir.join("output.log")).map_err(|x| x.to_string())?;
        save_meta(&info, &dir);

        let s = Arc::new(Session {
            info: Mutex::new(info),
            inner: Mutex::new(Inner {
                parser: vt100::Parser::new(nz(rows), nz(cols), 1000),
                writer,
                master: pty.master,
                child,
                clients: vec![],
                next_client: 1,
                log,
                alive: true,
            }),
            dir,
        });

        let s2 = s.clone();
        thread::spawn(move || {
            let mut buf = [0u8; 16384];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let data = buf[..n].to_vec();
                        let mut g = s2.inner.lock().unwrap();
                        g.parser.process(&data);
                        let _ = g.log.write_all(&data);
                        g.clients.retain(|(_, tx)| tx.send(Msg::Out(data.clone())).is_ok());
                    }
                }
            }
            {
                let mut g = s2.inner.lock().unwrap();
                let _ = g.child.wait();
                g.alive = false;
                g.clients.retain(|(_, tx)| tx.send(Msg::Exit).is_ok());
            }
            let mut i = s2.info.lock().unwrap();
            i.alive = false;
            save_meta(&i, &s2.dir);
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
        let (tx, rx) = channel();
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
}
