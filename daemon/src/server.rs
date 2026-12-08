//! 常駐デーモン本体。Unix ソケット(~/.termdeck/termd.sock, 0600)で待ち受ける。外部ネットワークには出ない。
use crate::proto::*;
use crate::session::{Msg, Session, SessionInfo};
use std::collections::HashMap;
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

type State = Arc<Mutex<HashMap<String, Arc<Session>>>>;

fn now_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis()
}

pub fn serve() -> std::io::Result<()> {
    let base = base_dir();
    std::fs::create_dir_all(base.join("sessions"))?;
    std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700))?;
    let sock = sock_path();
    if UnixStream::connect(&sock).is_ok() {
        eprintln!("termd は既に起動しています");
        return Ok(());
    }
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock)?;
    std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600))?;
    eprintln!("termd: listening on {}", sock.display());
    let state: State = Arc::new(Mutex::new(HashMap::new()));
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

fn handle(mut stream: UnixStream, st: State) -> std::io::Result<()> {
    let (t, body) = read_frame(&mut stream)?;
    if t != T_REQ {
        return Ok(());
    }
    let req: Req = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => return send(&mut stream, &Resp::Err { msg: format!("bad request: {e}") }),
    };
    match req {
        Req::List => {
            let g = st.lock().unwrap();
            let mut sessions: Vec<SessionInfo> = g.values().map(|s| s.info.lock().unwrap().clone()).collect();
            sessions.sort_by_key(|s| s.created);
            send(&mut stream, &Resp::List { sessions })
        }
        Req::New { cwd, cmd, name, cols, rows } => {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
            let cwd = cwd.filter(|c| !c.is_empty()).map(|c| if let Some(r) = c.strip_prefix('~') { format!("{home}{r}") } else { c }).unwrap_or(home);
            if !std::path::Path::new(&cwd).is_dir() {
                return send(&mut stream, &Resp::Err { msg: format!("フォルダがありません: {cwd}") });
            }
            let id = format!("{:x}", now_ms() & 0xffff_ffff);
            let name = name.filter(|n| !n.is_empty()).unwrap_or_else(|| {
                cmd.clone().filter(|c| !c.is_empty()).unwrap_or_else(|| {
                    std::path::Path::new(&cwd).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_else(|| "shell".into())
                })
            });
            let info = SessionInfo { id: id.clone(), name, cwd, created: now_ms() as u64, alive: true };
            match Session::spawn(info, cmd, cols.max(2), rows.max(2), base_dir().join("sessions").join(&id)) {
                Ok(s) => {
                    st.lock().unwrap().insert(id.clone(), s);
                    send(&mut stream, &Resp::Created { id })
                }
                Err(msg) => send(&mut stream, &Resp::Err { msg }),
            }
        }
        Req::Kill { id } => match st.lock().unwrap().get(&id) {
            Some(s) => {
                s.kill();
                send(&mut stream, &Resp::Ok)
            }
            None => send(&mut stream, &Resp::Err { msg: "セッションがありません".into() }),
        },
        Req::Rename { id, name } => match st.lock().unwrap().get(&id) {
            Some(s) => {
                s.rename(name);
                send(&mut stream, &Resp::Ok)
            }
            None => send(&mut stream, &Resp::Err { msg: "セッションがありません".into() }),
        },
        Req::Attach { id, cols, rows } => {
            let s = match st.lock().unwrap().get(&id).cloned() {
                Some(s) => s,
                None => return send(&mut stream, &Resp::Err { msg: "セッションがありません".into() }),
            };
            let (snap, rx, cid, alive) = s.attach(cols.max(2), rows.max(2));
            send(&mut stream, &Resp::Attached { alive })?;
            write_frame(&mut stream, T_OUT, &snap)?;
            // 出力を流す側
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
        }
    }
}
