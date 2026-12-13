//! Claude Code's logins in the macOS Keychain, read and written as it does: through `security`,
//! which the items trust, with secrets on stdin and never in an argument other programs can see.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::account::claude_dir;

/// The item of the account in use.
const CLAUDE: &str = "Claude Code-credentials";

const SECURITY: &str = "/usr/bin/security";
/// The longest line `security -i` takes whole.
const LONGEST: usize = 4000;

/// The item of a config folder: `~/.claude`, or one of its own (`CLAUDE_CONFIG_DIR`).
fn service(dir: &Path) -> String {
    if dir == claude_dir() {
        return CLAUDE.into();
    }
    let hash = Sha256::digest(dir.as_os_str().as_encoded_bytes());
    format!("{CLAUDE}-{}", hex(&hash[..4]))
}

fn user() -> String {
    std::env::var("USER").unwrap_or_default()
}

pub fn read(dir: &Path) -> Result<Map<String, Value>> {
    let out = Command::new(SECURITY).args(["find-generic-password", "-a", &user(), "-s", &service(dir), "-w"]).output()?;
    ensure!(out.status.success(), "no sign-in in the Keychain");
    serde_json::from_slice(&out.stdout).context("the sign-in in the Keychain isn't one tsugi can read")
}

pub fn write(dir: &Path, value: &Value) -> Result<()> {
    let line = line(&service(dir), value);
    ensure!(line.len() <= LONGEST, "the sign-in is too long to write to the Keychain");
    let mut security = Command::new(SECURITY).arg("-i").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
    security.stdin.take().expect("a pipe").write_all(line.as_bytes())?;
    security.wait()?;
    // `security -i` says it went well either way.
    ensure!(read(dir).is_ok_and(|now| Value::Object(now) == *value), "couldn't write to the Keychain");
    Ok(())
}

/// Whether an item could be written with another account's login in it, which may be a bit longer.
pub fn fits(item: &Map<String, Value>) -> bool {
    line(CLAUDE, &Value::Object(item.clone())).len() + 400 <= LONGEST
}

fn line(service: &str, value: &Value) -> String {
    format!("add-generic-password -U -a \"{}\" -s \"{service}\" -X \"{}\"\n", user(), hex(value.to_string().as_bytes()))
}

pub fn delete(dir: &Path) -> Result<()> {
    /// `errSecItemNotFound`, as `security` exits with it.
    const NONE: i32 = 44;
    let done =
        Command::new(SECURITY).args(["delete-generic-password", "-a", &user(), "-s", &service(dir)]).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
    ensure!(done.success() || done.code() == Some(NONE), "couldn't delete the sign-in from the Keychain");
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    /// The start of the folder's SHA-256, as Claude Code 2.1.346 does.
    #[test]
    fn names_items_as_claude_code_does() {
        assert_eq!(super::service("/tmp/a".as_ref()), "Claude Code-credentials-d9b741ea");
    }
}
