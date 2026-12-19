//! Claude Code's logins in the macOS Keychain, read and written as it does: through `security`,
//! which the items trust, with secrets on stdin. An item too long for `security -i` (one with many
//! MCP servers' sign-ins beside the account's) goes in an argument instead, as Claude Code writes it
//! then too: only programs of the same user can see it, and those can read the item anyway.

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
    let service = service(dir);
    let line = line(&service, value);
    if line.len() <= LONGEST {
        let mut security = Command::new(SECURITY).arg("-i").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
        security.stdin.take().expect("a pipe").write_all(line.as_bytes())?;
        security.wait()?;
    } else {
        Command::new(SECURITY)
            .args(["add-generic-password", "-U", "-a", &user(), "-s", &service, "-X", &hex(value.to_string().as_bytes())])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
    }
    // `security -i` says it went well either way.
    ensure!(read(dir).is_ok_and(|now| Value::Object(now) == *value), "couldn't write to the Keychain");
    Ok(())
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

    /// An item too long for `security -i`, as with many MCP servers' sign-ins, is written whole.
    /// It uses the real Keychain, in an item of its own: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn writes_an_item_too_long_for_security_i() {
        let dir = std::env::temp_dir().join(format!("tsugi-test-{}", std::process::id()));
        let servers: serde_json::Map<_, _> = (0..12).map(|i| (format!("server-{i}"), serde_json::json!({"accessToken": "x".repeat(300)}))).collect();
        let value = serde_json::json!({"claudeAiOauth": {"accessToken": "a"}, "mcpOAuth": servers});
        assert!(super::line(&super::service(&dir), &value).len() > super::LONGEST);
        let written = super::write(&dir, &value);
        let read = super::read(&dir);
        super::delete(&dir).unwrap();
        written.unwrap();
        assert_eq!(serde_json::Value::Object(read.unwrap()), value);
    }
}
