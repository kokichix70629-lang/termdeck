//! CLI クライアント(将来の `myterm` の土台)。デーモンが居なければ自動で起動する。
use crate::proto::*;
use crate::server::sock_path;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

pub fn connect() -> std::io::Result<UnixStream> {
    if let Ok(s) = UnixStream::connect(sock_path()) {
        return Ok(s);
    }
    let exe = std::env::current_exe()?;
    Command::new(exe).arg("serve").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn()?;
    for _ in 0..50 {
        thread::sleep(Duration::from_millis(100));
        if let Ok(s) = UnixStream::connect(sock_path()) {
            return Ok(s);
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::NotFound, "デーモンに接続できません"))
}

pub fn call(req: &Req) -> std::io::Result<Resp> {
    let mut s = connect()?;
    write_frame(&mut s, T_REQ, serde_json::to_string(req).unwrap().as_bytes())?;
    let (_, b) = read_frame(&mut s)?;
    serde_json::from_slice(&b).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// 端末に接続する。Ctrl-] で切断(シェルは動き続ける)。
pub fn attach(id: &str) -> std::io::Result<()> {
    let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
    let mut s = connect()?;
    write_frame(&mut s, T_REQ, serde_json::to_string(&Req::Attach { id: id.into(), cols, rows }).unwrap().as_bytes())?;
    let (_, b) = read_frame(&mut s)?;
    match serde_json::from_slice::<Resp>(&b) {
        Ok(Resp::Attached { .. }) => {}
        Ok(Resp::Err { msg }) => {
            eprintln!("エラー: {msg}");
            return Ok(());
        }
        _ => return Ok(()),
    }
    crossterm::terminal::enable_raw_mode()?;
    let mut w = s.try_clone()?;
    thread::spawn(move || {
        let mut last = (cols, rows);
        let mut stdin = std::io::stdin();
        let mut buf = [0u8; 4096];
        let mut w2 = w.try_clone().unwrap();
        thread::spawn(move || loop {
            thread::sleep(Duration::from_millis(300));
            if let Ok(sz) = crossterm::terminal::size() {
                if sz != last {
                    last = sz;
                    let mut d = sz.0.to_be_bytes().to_vec();
                    d.extend(sz.1.to_be_bytes());
                    if write_frame(&mut w2, T_RESIZE, &d).is_err() {
                        break;
                    }
                }
            }
        });
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if buf[..n].contains(&0x1d) {
                        let _ = w.shutdown(std::net::Shutdown::Both);
                        break;
                    }
                    if write_frame(&mut w, T_IN, &buf[..n]).is_err() {
                        break;
                    }
                }
            }
        }
        std::process::exit(0);
    });
    let mut out = std::io::stdout();
    let mut exited = false;
    while let Ok((t, d)) = read_frame(&mut s) {
        match t {
            T_OUT => {
                let _ = out.write_all(&d);
                let _ = out.flush();
            }
            T_EXIT => {
                exited = true;
                break;
            }
            _ => {}
        }
    }
    let _ = crossterm::terminal::disable_raw_mode();
    println!("\r\n{}", if exited { "[プロセスが終了しました]" } else { "[切断しました]" });
    Ok(())
}
