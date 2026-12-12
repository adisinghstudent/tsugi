//! The background service: a launch agent that runs `baton run` from login on.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{Result, ensure};

use crate::account::home;

const LABEL: &str = "com.larstalian.baton";

fn plist() -> PathBuf {
    home().join(format!("Library/LaunchAgents/{LABEL}.plist"))
}

fn launchctl(args: &[&str]) -> bool {
    Command::new("/bin/launchctl").args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

fn domain() -> Result<String> {
    let id = Command::new("/usr/bin/id").arg("-u").output()?;
    Ok(format!("gui/{}", String::from_utf8(id.stdout)?.trim()))
}

pub fn running() -> bool {
    launchctl(&["list", LABEL])
}

pub fn on() -> Result<()> {
    let program = std::env::current_exe()?;
    let log = home().join("Library/Logs/baton.log");
    let path = std::env::var("PATH").unwrap_or_default();
    let text = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key><array><string>{}</string><string>run</string></array>
  <key>EnvironmentVariables</key><dict><key>PATH</key><string>{}</string></dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ProcessType</key><string>Background</string>
  <key>StandardErrorPath</key><string>{}</string>
</dict>
</plist>
"#,
        escape(&program.to_string_lossy()),
        escape(&path),
        escape(&log.to_string_lossy()),
    );
    if running() {
        stop()?;
    }
    fs::create_dir_all(plist().parent().expect("a folder"))?;
    fs::write(plist(), text)?;
    ensure!(launchctl(&["bootstrap", &domain()?, &plist().to_string_lossy()]), "launchd didn't start baton");
    println!("On. It starts with your Mac, and writes each switch to {}.", log.display());
    Ok(())
}

fn stop() -> Result<()> {
    launchctl(&["bootout", &format!("{}/{LABEL}", domain()?)]);
    Ok(())
}

pub fn off() -> Result<()> {
    stop()?;
    if plist().exists() {
        fs::remove_file(plist())?;
    }
    println!("Off. Claude Code stays on the account it has.");
    Ok(())
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
