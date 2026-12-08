#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! GUI 側の Rust。デーモンへの接続と、xterm.js との橋渡しだけを行う(表示専用)。
//! GUI を閉じてもシェルはデーモンの中で生き続ける。
#[path = "../../../daemon/src/proto.rs"]
mod proto;

use proto::*;
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter, State};

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
}
fn sock_path() -> PathBuf {
    home().join(".termdeck").join("termd.sock")
}
/// デーモンの場所。環境変数 TERMD_BIN、なければ開発用の既定位置、同梱版(アプリ内)の順。
fn daemon_bin() -> PathBuf {
    if let Ok(p) = std::env::var("TERMD_BIN") {
        return PathBuf::from(p);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let side = dir.join("termd");
            if side.exists() {
                return side;
            }
        }
    }
    home().join("termdeck/daemon/target/release/termd")
}
fn connect() -> Result<UnixStream, String> {
    if let Ok(s) = UnixStream::connect(sock_path()) {
        return Ok(s);
    }
    Command::new(daemon_bin())
        .arg("serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("デーモンを起動できません: {e}"))?;
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(100));
        if let Ok(s) = UnixStream::connect(sock_path()) {
            return Ok(s);
        }
    }
    Err("デーモンに接続できません".into())
}
fn call(req: &Req) -> Result<Resp, String> {
    let mut s = connect()?;
    write_frame(&mut s, T_REQ, serde_json::to_string(req).unwrap().as_bytes()).map_err(|e| e.to_string())?;
    let (_, b) = read_frame(&mut s).map_err(|e| e.to_string())?;
    match serde_json::from_slice(&b).map_err(|e| e.to_string())? {
        Resp::Err { msg } => Err(msg),
        r => Ok(r),
    }
}

#[derive(Default)]
struct Attached(Mutex<HashMap<String, UnixStream>>);

#[tauri::command]
fn list() -> Result<Vec<SessionInfo>, String> {
    match call(&Req::List)? {
        Resp::List { sessions } => Ok(sessions),
        _ => Err("想定外の応答".into()),
    }
}

#[tauri::command]
fn new_session(cwd: Option<String>, cmd: Option<String>, name: Option<String>, cols: u16, rows: u16) -> Result<String, String> {
    match call(&Req::New { cwd, cmd, name, cols, rows })? {
        Resp::Created { id } => Ok(id),
        _ => Err("想定外の応答".into()),
    }
}

#[tauri::command]
fn kill(id: String) -> Result<(), String> {
    call(&Req::Kill { id }).map(|_| ())
}

#[tauri::command]
fn rename(id: String, name: String) -> Result<(), String> {
    call(&Req::Rename { id, name }).map(|_| ())
}

#[tauri::command]
fn attach(app: AppHandle, st: State<Attached>, id: String, cols: u16, rows: u16, on_out: Channel<InvokeResponseBody>) -> Result<bool, String> {
    let mut s = connect()?;
    write_frame(&mut s, T_REQ, serde_json::to_string(&Req::Attach { id: id.clone(), cols, rows }).unwrap().as_bytes()).map_err(|e| e.to_string())?;
    let (_, b) = read_frame(&mut s).map_err(|e| e.to_string())?;
    let alive = match serde_json::from_slice::<Resp>(&b).map_err(|e| e.to_string())? {
        Resp::Attached { alive } => alive,
        Resp::Err { msg } => return Err(msg),
        _ => return Err("想定外の応答".into()),
    };
    let mut rd = s.try_clone().map_err(|e| e.to_string())?;
    if let Some(old) = st.0.lock().unwrap().insert(id.clone(), s) {
        let _ = old.shutdown(std::net::Shutdown::Both);
    }
    let sid = id.clone();
    std::thread::spawn(move || {
        while let Ok((t, d)) = read_frame(&mut rd) {
            match t {
                T_OUT => {
                    if on_out.send(InvokeResponseBody::Raw(d)).is_err() {
                        break;
                    }
                }
                T_EXIT => {
                    let _ = app.emit("term-exit", sid.clone());
                }
                _ => {}
            }
        }
    });
    Ok(alive)
}

#[tauri::command]
fn input(st: State<Attached>, id: String, data: String) {
    if let Some(s) = st.0.lock().unwrap().get_mut(&id) {
        let _ = write_frame(s, T_IN, data.as_bytes());
    }
}

#[tauri::command]
fn resize(st: State<Attached>, id: String, cols: u16, rows: u16) {
    if let Some(s) = st.0.lock().unwrap().get_mut(&id) {
        let mut d = cols.to_be_bytes().to_vec();
        d.extend(rows.to_be_bytes());
        let _ = write_frame(s, T_RESIZE, &d);
        let _ = s.flush();
    }
}

#[tauri::command]
fn detach(st: State<Attached>, id: String) {
    if let Some(s) = st.0.lock().unwrap().remove(&id) {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
}

fn main() {
    tauri::Builder::default()
        .manage(Attached::default())
        .invoke_handler(tauri::generate_handler![list, new_session, kill, rename, attach, input, resize, detach])
        .run(tauri::generate_context!())
        .expect("TermDeck の起動に失敗しました");
}
