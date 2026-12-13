//! Claude Code's logins where there's no Keychain: a file only the user can read, in the config folder.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::{Map, Value};

use crate::account::{read_json, replace};

fn file(dir: &Path) -> PathBuf {
    dir.join(".credentials.json")
}

pub fn read(dir: &Path) -> Result<Map<String, Value>> {
    read_json(&file(dir))
}

pub fn write(dir: &Path, value: &Value) -> Result<()> {
    replace(&file(dir), &value.to_string())
}

/// Any length does.
pub fn fits(_: &Map<String, Value>) -> bool {
    true
}

pub fn delete(dir: &Path) -> Result<()> {
    match fs::remove_file(file(dir)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
