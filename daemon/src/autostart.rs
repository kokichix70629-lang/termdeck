//! ログイン時の自動起動(launchd)。`termd autostart on|off|status`
//! 設定ファイルは、実行中の termd 自身の場所を書く(リポジトリやアプリの置き場所に依存しない)。
//! 解除は off。アプリを別の場所へ移したら、もう一度 on を実行する。
use std::path::PathBuf;
use std::process::Command;

pub const LABEL: &str = "com.termdeck.daemon";

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default())
}
fn plist_path() -> PathBuf {
    home().join("Library/LaunchAgents").join(format!("{LABEL}.plist"))
}
fn xml_esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn plist_text(exe: &str, home: &str) -> String {
    let (exe, log) = (xml_esc(exe), xml_esc(&format!("{home}/.termdeck/termd.log")));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key><array><string>{exe}</string><string>serve</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>ThrottleInterval</key><integer>10</integer>
  <key>StandardOutPath</key><string>{log}</string>
  <key>StandardErrorPath</key><string>{log}</string>
  <key>ProcessType</key><string>Background</string>
</dict></plist>
"#
    )
}

fn uid() -> Result<String, String> {
    let o = Command::new("id").arg("-u").output().map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}
fn launchctl(args: &[&str]) -> Result<(bool, String), String> {
    let o = Command::new("launchctl").args(args).output().map_err(|e| format!("launchctl を実行できません: {e}"))?;
    Ok((o.status.success(), String::from_utf8_lossy(&o.stderr).trim().to_string()))
}

fn on() -> Result<(), String> {
    let exe = std::env::current_exe().and_then(|p| p.canonicalize()).map_err(|e| e.to_string())?;
    let exe_s = exe.to_string_lossy().to_string();
    // ダウンロード直後の一時的な場所や、ディスクイメージの中を指すと、後で動かなくなる
    if exe_s.contains("/AppTranslocation/") || exe_s.starts_with("/Volumes/") {
        return Err("このアプリは、一時的な場所から動いています。「アプリケーション」フォルダなど、固定の場所へ移してから、もう一度実行してください。".into());
    }
    let home_s = home().to_string_lossy().to_string();
    if home_s.is_empty() {
        return Err("HOME が分かりません".into());
    }
    std::fs::create_dir_all(plist_path().parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(home().join(".termdeck")).map_err(|e| e.to_string())?;
    std::fs::write(plist_path(), plist_text(&exe_s, &home_s)).map_err(|e| e.to_string())?;
    let target = format!("gui/{}", uid()?);
    let _ = launchctl(&["bootout", &format!("{target}/{LABEL}")]);
    let (ok, err) = launchctl(&["bootstrap", &target, &plist_path().to_string_lossy()])?;
    if !ok {
        return Err(format!("自動起動を有効にできませんでした: {err}"));
    }
    println!("設定しました。ログインするたびに、デーモン({exe_s})が自動で起動します。");
    println!("  アプリを別の場所へ移したら、もう一度 `termd autostart on` を実行してください。");
    println!("  macOS の通知「バックグラウンドで実行できます」は、許可してください。");
    Ok(())
}

fn off() -> Result<(), String> {
    let _ = launchctl(&["bootout", &format!("gui/{}/{LABEL}", uid()?)]);
    let had = plist_path().exists();
    let _ = std::fs::remove_file(plist_path());
    println!("{}", if had { "解除しました。(動いていたデーモンは止まり、中のセッションも終了します)" } else { "自動起動は設定されていません。" });
    Ok(())
}

fn status() -> Result<(), String> {
    if !plist_path().exists() {
        println!("自動起動: 未設定");
        return Ok(());
    }
    let text = std::fs::read_to_string(plist_path()).unwrap_or_default();
    let path = text.split("<string>").nth(2).and_then(|s| s.split("</string>").next()).unwrap_or("?");
    let exists = std::path::Path::new(path).exists();
    println!("自動起動: 設定済み\n  デーモン: {path}{}", if exists { "" } else { "  ← 見つかりません(アプリを移動・削除した場合は、もう一度 on を実行してください)" });
    Ok(())
}

pub fn run(sub: Option<&String>) -> Result<(), String> {
    match sub.map(|s| s.as_str()) {
        Some("on") => on(),
        Some("off") => off(),
        Some("status") | None => status(),
        Some(o) => Err(format!("不明な指定: {o}(on / off / status)")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plist_has_exe_and_escapes() {
        let t = plist_text("/Applications/Term & Deck.app/Contents/MacOS/termd", "/Users/a<b");
        assert!(t.contains("Term &amp; Deck.app"), "{t}");
        assert!(t.contains("/Users/a&lt;b/.termdeck/termd.log"));
        assert!(t.contains("<string>serve</string>") && t.contains("SuccessfulExit"));
    }
}
