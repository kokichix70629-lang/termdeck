mod client;
mod proto;
mod server;
mod session;

use proto::{Req, Resp};

fn usage() {
    eprintln!("使い方:\n  termd serve                      デーモン起動(通常は自動)\n  termd ls                         セッション一覧\n  termd new [-C dir] [-n 名前] [コマンド...]   新規作成して接続\n  termd attach <id>                接続 (Ctrl-] で切断)\n  termd kill <id>                  終了\n  termd rename <id> <名前>");
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let r = match a.first().map(|s| s.as_str()) {
        Some("serve") => server::serve(),
        Some("ls") => match client::call(&Req::List) {
            Ok(Resp::List { sessions }) => {
                for s in sessions {
                    println!("{}\t{}\t{}\t{}", s.id, if s.alive { "実行中" } else { "終了" }, s.name, s.cwd);
                }
                Ok(())
            }
            other => { eprintln!("{other:?}"); Ok(()) }
        },
        Some("new") => {
            let (mut cwd, mut name, mut rest) = (None, None, vec![]);
            let mut it = a.iter().skip(1);
            while let Some(x) = it.next() {
                match x.as_str() {
                    "-C" => cwd = it.next().cloned(),
                    "-n" => name = it.next().cloned(),
                    _ => rest.push(x.clone()),
                }
            }
            let cwd = cwd.or_else(|| std::env::current_dir().ok().map(|p| p.to_string_lossy().to_string()));
            let cmd = if rest.is_empty() { None } else { Some(rest.join(" ")) };
            let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
            match client::call(&Req::New { cwd, cmd, name, cols, rows }) {
                Ok(Resp::Created { id }) => { println!("作成: {id}"); client::attach(&id) }
                other => { eprintln!("{other:?}"); Ok(()) }
            }
        }
        Some("attach") if a.len() > 1 => client::attach(&a[1]),
        Some("kill") if a.len() > 1 => { println!("{:?}", client::call(&Req::Kill { id: a[1].clone() })); Ok(()) }
        Some("rename") if a.len() > 2 => { println!("{:?}", client::call(&Req::Rename { id: a[1].clone(), name: a[2..].join(" ") })); Ok(()) }
        _ => { usage(); Ok(()) }
    };
    if let Err(e) = r {
        eprintln!("エラー: {e}");
        std::process::exit(1);
    }
}
