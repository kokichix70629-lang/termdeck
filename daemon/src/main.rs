mod artifacts;
mod autostart;
mod client;
mod config;
mod proto;
mod server;
mod session;
mod shell;

use proto::{Req, Resp, SessionInfo};

fn usage(prog: &str) {
    eprintln!(
        "使い方: {p} <コマンド>\n\
         \n  {p} ls [-a]                       セッション一覧(-a でアーカイブも表示)\n\
         \x20 {p} new [-C フォルダ] [-n 名前] [コマンド...]   新規作成して接続\n\
         \x20 {p} attach <名前|ID>              接続 (Ctrl-] で切断。作業は動き続けます)\n\
         \x20 {p} resume <名前|ID>              休止中のセッションを起動し直して接続\n\
         \x20 {p} rename <名前|ID> <新しい名前>\n\
         \x20 {p} pin|unpin <名前|ID>           ピン留め\n\
         \x20 {p} archive|unarchive <名前|ID>   アーカイブ\n\
         \x20 {p} rm <名前|ID>                  削除(保存ログも消えます)\n\
         \x20 {p} kill <名前|ID>                プロセスを終了(履歴は残ります)\n\
         \x20 {p} search <文字>                 名前・フォルダ・出力ログから探す\n\
         \x20 {p} autostart on|off|status       ログイン時にデーモンを自動で起動(launchd)\n\
         \x20 {p} serve                         デーモンを起動(通常は自動)",
        p = prog
    );
}

fn fmt_line(s: &SessionInfo) -> String {
    let state = if s.alive { "実行中" } else { "休止" };
    format!("{}{}\t{}\t{}\t{}{}", if s.pinned { "★" } else { " " }, s.id, state, s.name, s.cwd, if s.archived { "  [アーカイブ]" } else { "" })
}

fn list() -> Result<Vec<SessionInfo>, String> {
    match client::call(&Req::List).map_err(|e| e.to_string())? {
        Resp::List { sessions } => Ok(sessions),
        Resp::Err { msg } => Err(msg),
        o => Err(format!("想定外の応答: {o:?}")),
    }
}

/// ID・名前の完全一致 → 名前の部分一致(ひとつに絞れるとき)
fn resolve(q: &str) -> Result<SessionInfo, String> {
    let all = list()?;
    if let Some(s) = all.iter().find(|s| s.id == q) {
        return Ok(s.clone());
    }
    let ql = q.to_lowercase();
    let exact: Vec<_> = all.iter().filter(|s| s.name.to_lowercase() == ql).collect();
    if exact.len() == 1 {
        return Ok(exact[0].clone());
    }
    let part: Vec<_> = all.iter().filter(|s| s.name.to_lowercase().contains(&ql) || s.id.starts_with(q)).collect();
    match part.len() {
        0 => Err(format!("「{q}」に一致するセッションがありません")),
        1 => Ok(part[0].clone()),
        _ => Err(format!("「{q}」が複数に一致します:\n{}", part.iter().map(|s| format!("  {}  {}", s.id, s.name)).collect::<Vec<_>>().join("\n"))),
    }
}

fn ok(r: std::io::Result<Resp>, done: &str) -> Result<(), String> {
    match r.map_err(|e| e.to_string())? {
        Resp::Ok | Resp::Created { .. } => {
            println!("{done}");
            Ok(())
        }
        Resp::Err { msg } => Err(msg),
        o => Err(format!("想定外の応答: {o:?}")),
    }
}

fn run(a: &[String], prog: &str) -> Result<(), String> {
    let arg = |i: usize| a.get(i).cloned().ok_or_else(|| "引数が足りません".to_string());
    match a.first().map(|s| s.as_str()) {
        None => {
            // myterm と打っただけのとき: 一覧と使い方を出す
            let all: Vec<_> = list().unwrap_or_default().into_iter().filter(|s| !s.archived).collect();
            if all.is_empty() { println!("セッションはまだありません。\n"); } else { for s in &all { println!("{}", fmt_line(s)); } println!(); }
            usage(prog);
            Ok(())
        }
        Some("serve") => server::serve().map_err(|e| e.to_string()),
        Some("ls") | Some("list") => {
            let all_flag = a.iter().any(|x| x == "-a");
            let mut v = list()?;
            v.sort_by(|x, y| y.pinned.cmp(&x.pinned).then(y.alive.cmp(&x.alive)).then(y.last_active.cmp(&x.last_active)));
            for s in v.iter().filter(|s| all_flag || !s.archived) { println!("{}", fmt_line(s)); }
            Ok(())
        }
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
            match client::call(&Req::New { cwd, cmd, name, cols, rows }).map_err(|e| e.to_string())? {
                Resp::Created { id } => { println!("作成: {id}"); client::attach(&id).map_err(|e| e.to_string()) }
                Resp::Err { msg } => Err(msg),
                o => Err(format!("想定外の応答: {o:?}")),
            }
        }
        Some("attach") | Some("a") => { let s = resolve(&arg(1)?)?; client::attach(&s.id).map_err(|e| e.to_string()) }
        Some("resume") => {
            let s = resolve(&arg(1)?)?;
            let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
            match client::call(&Req::Resume { id: s.id.clone(), cols, rows }).map_err(|e| e.to_string())? {
                Resp::Created { id } => client::attach(&id).map_err(|e| e.to_string()),
                Resp::Err { msg } => Err(msg),
                o => Err(format!("想定外の応答: {o:?}")),
            }
        }
        Some("rename") => { let s = resolve(&arg(1)?)?; let name = a.get(2..).map(|x| x.join(" ")).unwrap_or_default(); ok(client::call(&Req::Rename { id: s.id, name }), "名前を変更しました") }
        Some("pin") => { let s = resolve(&arg(1)?)?; ok(client::call(&Req::Pin { id: s.id, pinned: true }), "ピン留めしました") }
        Some("unpin") => { let s = resolve(&arg(1)?)?; ok(client::call(&Req::Pin { id: s.id, pinned: false }), "ピン留めを外しました") }
        Some("archive") => { let s = resolve(&arg(1)?)?; ok(client::call(&Req::Archive { id: s.id, archived: true }), "アーカイブしました") }
        Some("unarchive") => { let s = resolve(&arg(1)?)?; ok(client::call(&Req::Archive { id: s.id, archived: false }), "アーカイブを戻しました") }
        Some("rm") | Some("delete") => { let s = resolve(&arg(1)?)?; ok(client::call(&Req::Delete { id: s.id }), "削除しました") }
        Some("kill") => { let s = resolve(&arg(1)?)?; ok(client::call(&Req::Kill { id: s.id }), "終了しました") }
        Some("search") => {
            let q = a.get(1..).map(|x| x.join(" ")).unwrap_or_default();
            match client::call(&Req::Search { q }).map_err(|e| e.to_string())? {
                Resp::Found { ids } => { let all = list()?; for id in ids { if let Some(s) = all.iter().find(|s| s.id == id) { println!("{}", fmt_line(s)); } } Ok(()) }
                Resp::Err { msg } => Err(msg),
                o => Err(format!("想定外の応答: {o:?}")),
            }
        }
        Some("autostart") => autostart::run(a.get(1)),
        Some("help") | Some("-h") | Some("--help") => { usage(prog); Ok(()) }
        Some(other) => { usage(prog); Err(format!("不明なコマンド: {other}")) }
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let prog = std::env::args().next().and_then(|p| std::path::Path::new(&p).file_name().map(|f| f.to_string_lossy().to_string())).unwrap_or_else(|| "termd".into());
    if let Err(e) = run(&a, &prog) {
        eprintln!("エラー: {e}");
        std::process::exit(1);
    }
}
