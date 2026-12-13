//! The background service on Linux: a systemd user service that runs `tsugi run` from login on.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Result, ensure};

use crate::account::home;

const UNIT: &str = "tsugi.service";

fn unit() -> PathBuf {
    home().join(".config/systemd/user").join(UNIT)
}

fn systemctl(args: &[&str]) -> bool {
    Command::new("systemctl").arg("--user").args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

pub fn running() -> bool {
    systemctl(&["is-active", UNIT])
}

pub fn log() -> PathBuf {
    home().join(".local/state/tsugi.log")
}

pub fn start(program: &Path) -> Result<()> {
    let text = format!(
        "[Unit]
Description=Moves Claude Code to the next account

[Service]
ExecStart={} run
Environment={}
StandardError=append:{}
Restart=always
RestartSec=10

[Install]
WantedBy=default.target
",
        quote(&program.to_string_lossy()).replace('$', "$$"),
        quote(&format!("PATH={}", std::env::var("PATH").unwrap_or_default())),
        log().to_string_lossy().replace('%', "%%"),
    );
    for file in [unit(), log()] {
        fs::create_dir_all(file.parent().expect("a folder"))?;
    }
    fs::write(unit(), text)?;
    let started = systemctl(&["daemon-reload"]) && systemctl(&["enable", UNIT]) && systemctl(&["restart", UNIT]);
    ensure!(started, "systemd didn't start tsugi: `systemctl --user status tsugi` says why");
    Ok(())
}

pub fn stop() -> Result<()> {
    systemctl(&["disable", "--now", UNIT]);
    if unit().exists() {
        fs::remove_file(unit())?;
        systemctl(&["daemon-reload"]);
    }
    Ok(())
}

fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', r"\\").replace('"', "\\\"").replace('%', "%%"))
}
