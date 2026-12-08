//! 常駐デーモン本体。Unix ソケット(~/.termdeck/termd.sock, 0600)で待ち受ける。外部ネットワークには出ない。
//! 起動時に ~/.termdeck/sessions/*/meta.json を読み込み、過去のセッションも「休止中」として一覧に出す
//! (Mac の再起動やデーモンの再起動のあとでも、履歴の閲覧・再開・削除ができる)。
use crate::artifacts::{self, UrlTracker};
use crate::proto::*;
use crate::session::{save_meta, Msg, Session, SessionInfo};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn base_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".termdeck")
}
pub fn sock_path() -> PathBuf {
    base_dir().join("termd.sock")
}
fn sessions_dir() -> PathBuf {
    base_dir().join("sessions")
}

#[derive(Default)]
struct Store {
    live: HashMap<String, Arc<Session>>,
    /// プロセスを持たない過去のセッション(情報とログのフォルダだけ)
    dormant: HashMap<String, SessionInfo>,
}
type State = Arc<Mutex<Store>>;

pub fn now_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis()
}

fn load_dormant() -> HashMap<String, SessionInfo> {
    let mut m = HashMap::new();
    if let Ok(rd) = std::fs::read_dir(sessions_dir()) {
        for e in rd.flatten() {
            if let Ok(txt) = std::fs::read_to_string(e.path().join("meta.json")) {
                if let Ok(mut info) = serde_json::from_str::<SessionInfo>(&txt) {
                    info.alive = false;
                    m.insert(info.id.clone(), info);
                }
            }
        }
    }
    m
}

pub fn serve() -> std::io::Result<()> {
    let base = base_dir();
    std::fs::create_dir_all(sessions_dir())?;
    std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700))?;
    let sock = sock_path();
    if UnixStream::connect(&sock).is_ok() {
        eprintln!("termd は既に起動しています");
        return Ok(());
    }
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock)?;
    std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600))?;
    crate::config::load();
    let state: State = Arc::new(Mutex::new(Store { live: HashMap::new(), dormant: load_dormant() }));
    eprintln!("termd: listening on {} ({} 件の過去セッションを読み込み)", sock.display(), state.lock().unwrap().dormant.len());
    for conn in listener.incoming() {
        if let Ok(stream) = conn {
            let st = state.clone();
            thread::spawn(move || {
                let _ = handle(stream, st);
            });
        }
    }
    Ok(())
}

fn send(w: &mut UnixStream, r: &Resp) -> std::io::Result<()> {
    write_frame(w, T_RESP, serde_json::to_string(r).unwrap().as_bytes())
}
fn err(w: &mut UnixStream, msg: &str) -> std::io::Result<()> {
    send(w, &Resp::Err { msg: msg.into() })
}

fn expand_home(p: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    match p.strip_prefix('~') {
        Some(r) => format!("{home}{r}"),
        None => p.to_string(),
    }
}

/// 名前の自動付与: 指定がなければ「コマンドの先頭 + フォルダ名」→ なければフォルダ名
fn auto_name(cmd: &Option<String>, cwd: &str) -> String {
    let dir = std::path::Path::new(cwd).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_else(|| "shell".into());
    match cmd.as_ref().map(|c| c.trim()).filter(|c| !c.is_empty()) {
        Some(c) => {
            let first: String = c.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
            format!("{first} · {dir}")
        }
        None => dir,
    }
}

/// ログの末尾から検索(最大 8MB)。大量出力でも固まらない。
fn log_contains(dir: &PathBuf, q_lower: &str) -> bool {
    let Ok(mut f) = std::fs::File::open(dir.join("output.log")) else { return false };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let take = len.min(8 * 1024 * 1024);
    if f.seek(SeekFrom::Start(len - take)).is_err() {
        return false;
    }
    let mut buf = Vec::with_capacity(take as usize);
    if f.take(take).read_to_end(&mut buf).is_err() {
        return false;
    }
    String::from_utf8_lossy(&buf).to_lowercase().contains(q_lower)
}

fn log_tail(dir: &PathBuf, max: u64) -> Vec<u8> {
    let Ok(mut f) = std::fs::File::open(dir.join("output.log")) else { return vec![] };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let take = len.min(max);
    let _ = f.seek(SeekFrom::Start(len - take));
    let mut buf = Vec::new();
    let _ = f.take(take).read_to_end(&mut buf);
    buf
}

fn find_info(st: &State, id: &str) -> Option<SessionInfo> {
    let g = st.lock().unwrap();
    g.live.get(id).map(|s| s.info.lock().unwrap().clone()).or_else(|| g.dormant.get(id).cloned())
}

fn handle(mut stream: UnixStream, st: State) -> std::io::Result<()> {
    let (t, body) = read_frame(&mut stream)?;
    if t != T_REQ {
        return Ok(());
    }
    let req: Req = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => return err(&mut stream, &format!("bad request: {e}")),
    };
    let dir_of = |id: &str| sessions_dir().join(id);
    // 安全のため、ID は英数字のみ(パス操作に使うため)
    let id_ok = |id: &str| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric());

    match req {
        Req::List => {
            let g = st.lock().unwrap();
            let mut v: Vec<SessionInfo> = g.live.values().map(|s| s.info.lock().unwrap().clone()).collect();
            v.extend(g.dormant.values().cloned());
            v.sort_by_key(|s| s.created);
            send(&mut stream, &Resp::List { sessions: v })
        }
        Req::New { cwd, cmd, name, cols, rows } => {
            let cwd = cwd.filter(|c| !c.is_empty()).map(|c| expand_home(&c)).unwrap_or_else(|| expand_home("~"));
            if !std::path::Path::new(&cwd).is_dir() {
                return err(&mut stream, &format!("フォルダがありません: {cwd}"));
            }
            let id = format!("{:x}", now_ms() & 0xffff_ffff);
            let cmd = cmd.filter(|c| !c.trim().is_empty());
            let name = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| auto_name(&cmd, &cwd));
            let info = SessionInfo { id: id.clone(), name, cwd, created: now_ms() as u64, alive: true, pinned: false, archived: false, cmd: None, last_active: now_ms() as u64, order: 0, last_cwd: None, last_cmd: None };
            match Session::spawn(info, cmd, cols.max(2), rows.max(2), dir_of(&id)) {
                Ok(s) => {
                    st.lock().unwrap().live.insert(id.clone(), s);
                    send(&mut stream, &Resp::Created { id })
                }
                Err(msg) => err(&mut stream, &msg),
            }
        }
        Req::Kill { id } => {
            let s = st.lock().unwrap().live.get(&id).cloned();
            match s {
                Some(s) => {
                    s.kill();
                    send(&mut stream, &Resp::Ok)
                }
                None => err(&mut stream, "実行中のセッションがありません"),
            }
        }
        Req::Rename { id, name } => {
            let name = name.trim().to_string();
            if name.is_empty() {
                return err(&mut stream, "名前が空です");
            }
            let mut g = st.lock().unwrap();
            let ok = if let Some(s) = g.live.get(&id) {
                s.rename(name);
                true
            } else if let Some(i) = g.dormant.get_mut(&id) {
                i.name = name;
                save_meta(i, &dir_of(&id));
                true
            } else {
                false
            };
            drop(g);
            if ok { send(&mut stream, &Resp::Ok) } else { err(&mut stream, "セッションがありません") }
        }
        Req::Pin { id, pinned } => {
            let mut g = st.lock().unwrap();
            let ok = if let Some(s) = g.live.get(&id) {
                s.set_pinned(pinned);
                true
            } else if let Some(i) = g.dormant.get_mut(&id) {
                i.pinned = pinned;
                save_meta(i, &dir_of(&id));
                true
            } else {
                false
            };
            drop(g);
            if ok { send(&mut stream, &Resp::Ok) } else { err(&mut stream, "セッションがありません") }
        }
        Req::Reorder { ids } => {
            let mut g = st.lock().unwrap();
            for (n, id) in ids.iter().enumerate() {
                let order = (n + 1) as u64;
                if let Some(s) = g.live.get(id) {
                    s.set_order(order);
                } else if let Some(i) = g.dormant.get_mut(id) {
                    i.order = order;
                    save_meta(i, &dir_of(id));
                }
            }
            drop(g);
            send(&mut stream, &Resp::Ok)
        }
        Req::Archive { id, archived } => {
            let mut g = st.lock().unwrap();
            let ok = if let Some(s) = g.live.get(&id) {
                s.set_archived(archived);
                true
            } else if let Some(i) = g.dormant.get_mut(&id) {
                i.archived = archived;
                save_meta(i, &dir_of(&id));
                true
            } else {
                false
            };
            drop(g);
            if ok { send(&mut stream, &Resp::Ok) } else { err(&mut stream, "セッションがありません") }
        }
        Req::Delete { id } => {
            if !id_ok(&id) {
                return err(&mut stream, "不正なIDです");
            }
            let mut g = st.lock().unwrap();
            let existed = if let Some(s) = g.live.remove(&id) {
                s.kill();
                true
            } else {
                g.dormant.remove(&id).is_some()
            };
            drop(g);
            if !existed {
                return err(&mut stream, "セッションがありません");
            }
            let _ = std::fs::remove_dir_all(dir_of(&id));
            send(&mut stream, &Resp::Ok)
        }
        Req::Resume { id, cols, rows } => {
            let mut g = st.lock().unwrap();
            let info = if let Some(s) = g.live.get(&id) {
                if s.is_alive() {
                    drop(g);
                    return err(&mut stream, "既に実行中です");
                }
                s.info.lock().unwrap().clone()
            } else if let Some(i) = g.dormant.get(&id) {
                i.clone()
            } else {
                drop(g);
                return err(&mut stream, "セッションがありません");
            };
            let cmd = info.cmd.clone();
            let mut info = info;
            if !std::path::Path::new(&info.cwd).is_dir() {
                info.cwd = expand_home("~");
            }
            match Session::spawn(info, cmd, cols.max(2), rows.max(2), dir_of(&id)) {
                Ok(s) => {
                    g.dormant.remove(&id);
                    g.live.insert(id.clone(), s);
                    drop(g);
                    send(&mut stream, &Resp::Created { id })
                }
                Err(msg) => {
                    drop(g);
                    err(&mut stream, &msg)
                }
            }
        }
        Req::Search { q } => {
            let ql = q.trim().to_lowercase();
            if ql.is_empty() {
                return send(&mut stream, &Resp::Found { ids: vec![] });
            }
            let infos: Vec<SessionInfo> = {
                let g = st.lock().unwrap();
                let mut v: Vec<SessionInfo> = g.live.values().map(|s| s.info.lock().unwrap().clone()).collect();
                v.extend(g.dormant.values().cloned());
                v
            };
            let ids = infos
                .into_iter()
                .filter(|i| i.name.to_lowercase().contains(&ql) || i.cwd.to_lowercase().contains(&ql) || log_contains(&dir_of(&i.id), &ql))
                .map(|i| i.id)
                .collect();
            send(&mut stream, &Resp::Found { ids })
        }
        Req::GetConfig => send(&mut stream, &Resp::Config { config: crate::config::current().cfg.clone() }),
        Req::SetConfig { config } => match crate::config::apply(config) {
            Ok(c) => send(&mut stream, &Resp::Config { config: c }),
            Err(e) => err(&mut stream, &e),
        },
        Req::Artifacts { id } => {
            if !id_ok(&id) {
                return err(&mut stream, "不正なIDです");
            }
            let Some(info) = find_info(&st, &id) else { return err(&mut stream, "セッションがありません") };
            // URL は保存済みの記録から(動いているか、いまの接続で確かめる)
            let urls: Vec<UrlOut> = UrlTracker::load(&dir_of(&id))
                .hits()
                .into_iter()
                .take(10)
                .map(|h| UrlOut { up: artifacts::probe(&h.url), url: h.url, seen: h.seen })
                .collect();
            let scan = artifacts::scan_files(std::path::Path::new(&info.cwd), info.created.saturating_sub(2000));
            send(&mut stream, &Resp::Artifacts { urls, files: scan.files, truncated: scan.truncated })
        }
        Req::OpenUrl { id, url } => {
            if !id_ok(&id) {
                return err(&mut stream, "不正なIDです");
            }
            // 検出済みのURLだけ開く(任意のURLは開かない)
            if !UrlTracker::load(&dir_of(&id)).hits().iter().any(|h| h.url == url) {
                return err(&mut stream, "このセッションで検出したURLではありません");
            }
            match artifacts::open_url(&url) {
                Ok(()) => send(&mut stream, &Resp::Opened { how: "opened".into() }),
                Err(m) => err(&mut stream, &m),
            }
        }
        Req::OpenPath { id, rel, reveal } => {
            if !id_ok(&id) {
                return err(&mut stream, "不正なIDです");
            }
            let Some(info) = find_info(&st, &id) else { return err(&mut stream, "セッションがありません") };
            match artifacts::open_path(std::path::Path::new(&info.cwd), &rel, reveal) {
                Ok(how) => send(&mut stream, &Resp::Opened { how: how.into() }),
                Err(m) => err(&mut stream, &m),
            }
        }
        Req::Attach { id, cols, rows } => {
            let (live, dormant) = {
                let g = st.lock().unwrap();
                (g.live.get(&id).cloned(), g.dormant.contains_key(&id))
            };
            if let Some(s) = live {
                let (snap, rx, cid, alive) = s.attach(cols.max(2), rows.max(2));
                send(&mut stream, &Resp::Attached { alive })?;
                write_frame(&mut stream, T_OUT, &snap)?;
                let mut w = stream.try_clone()?;
                thread::spawn(move || {
                    while let Ok(m) = rx.recv() {
                        let r = match m {
                            Msg::Out(d) => write_frame(&mut w, T_OUT, &d),
                            Msg::Exit => write_frame(&mut w, T_EXIT, &[]),
                        };
                        if r.is_err() {
                            break;
                        }
                    }
                    // 送れなくなった(画面が追いつけず切り離された / 書き込み失敗)。接続を閉じて、画面側に知らせる。
                    // 画面側は、繋ぎ直せば、いまの画面から再開できる。
                    let _ = w.shutdown(std::net::Shutdown::Both);
                });
                // 入力を受ける側(切断=デタッチ。シェルは生き続ける)
                loop {
                    match read_frame(&mut stream) {
                        Ok((T_IN, d)) => s.input(&d),
                        Ok((T_RESIZE, d)) if d.len() == 4 => s.resize(u16::from_be_bytes([d[0], d[1]]).max(2), u16::from_be_bytes([d[2], d[3]]).max(2)),
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
                s.detach(cid);
                Ok(())
            } else if dormant {
                // 休止中: 直近の出力ログだけを表示する(入力は受け付けない。「再開」で起動し直せる)
                send(&mut stream, &Resp::Attached { alive: false })?;
                let mut out = b"\x1b[2J\x1b[H".to_vec();
                out.extend(log_tail(&dir_of(&id), 64 * 1024));
                out.extend("\r\n\x1b[90m[休止中のセッションです。「再開」で、同じフォルダ・コマンドで起動し直せます]\x1b[0m\r\n".as_bytes());
                write_frame(&mut stream, T_OUT, &out)?;
                write_frame(&mut stream, T_EXIT, &[])?;
                Ok(())
            } else {
                err(&mut stream, "セッションがありません")
            }
        }
    }
}
