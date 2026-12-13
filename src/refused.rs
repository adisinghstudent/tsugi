//! When Anthropic refuses the account in use all the same: its limit came between two checks, or
//! its subscription is turned off. Two hooks in Claude Code see to it:
//!
//! - `tsugi refused`, when a turn ends in an error, wakes the session at once. Left idle, it would
//!   open a menu about the limit, and wait there for an answer.
//! - `tsugi resume`, before each prompt goes out, knows that wake-up by its words, and holds it until
//!   the session has the next account's login.

use std::fs::OpenOptions;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use jiff::{Timestamp, tz::TimeZone};
use serde_json::{Map, Value, json};

use crate::account::{Live, Turn, claude_dir, read_json, root, write_json};
use crate::service;

/// A running session may keep the login from before a switch this long, in seconds.
const KEPT: i64 = 30;
/// It goes on a little later, so that what's refused then is the new account.
const HOLD: i64 = KEPT + 3;
/// Shown to Claude.
const WAKE_UP: &str = "Anthropic refused the account in use, so tsugi looked for another one. Go on with the task where it stopped.";
const NO_DIALOG: &str = "CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG";

/// The hook for a turn that ended in an error. Exit code 2 wakes the session.
pub fn refused() -> Result<()> {
    let Some(hours) = skip_for(&serde_json::from_reader(std::io::stdin())?) else { return Ok(()) };
    // A session with credentials of its own isn't on the account tsugi switches.
    let own = ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_BASE_URL", "CLAUDE_CODE_OAUTH_TOKEN", "CLAUDE_CONFIG_DIR"];
    if own.iter().any(|k| std::env::var_os(k).is_some()) {
        return Ok(());
    }
    // With no other account to go on with, Claude Code's own menu is of more use.
    let give_up = nowhere();
    // On its own, as `claude -p` ends now and takes its hooks with it.
    let log = OpenOptions::new().create(true).append(true).open(service::log())?;
    let mut pass = Command::new(std::env::current_exe()?);
    pass.args(["pass", &hours.to_string()]).process_group(0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(log).spawn()?;
    if give_up {
        return Ok(());
    }
    eprintln!("{WAKE_UP}");
    std::process::exit(2)
}

/// The hook for a prompt about to go out.
pub fn resume() -> Result<()> {
    let began = now();
    let input: Value = serde_json::from_reader(std::io::stdin())?;
    // Claude Code wraps it in a tag and a few words of its own. Someone may also just quote it.
    if !input["prompt"].as_str().is_some_and(|p| p.starts_with('<') && p.find(WAKE_UP).is_some_and(|at| at < 500)) {
        return Ok(());
    }
    // `pass` began a moment earlier, so what's just after a switch for it has to be for this too, but
    // not what's refused after a whole hold: that's the new account.
    let switched = || noted("switched") + KEPT + 1 >= began;
    while !switched() && !nowhere() && now() < began + 120 {
        std::thread::sleep(Duration::from_millis(200));
    }
    if switched() {
        std::thread::sleep(Duration::from_secs((noted("switched") + HOLD - now()).max(0) as u64));
    }
    Ok(())
}

/// Pass over the account that was just refused, and move to another if there is one. However it
/// ends is noted, as the session waits for it.
pub fn pass(hours: i64, look: fn() -> Result<u64>) -> Result<()> {
    let began = now();
    for _ in 0..2 {
        if try_pass(hours, began, look).is_ok() {
            return Ok(());
        }
        // Anthropic may not say just now how much the others have left.
        std::thread::sleep(Duration::from_secs(20));
    }
    try_pass(hours, began, look).or_else(|e| {
        note("none", now())?;
        Err(e)
    })
}

fn try_pass(hours: i64, began: i64, look: fn() -> Result<u64>) -> Result<()> {
    let _turn = Turn::wait()?;
    // Just after a switch it's still the account before that was refused.
    if noted("switched") + KEPT >= began {
        return Ok(());
    }
    note(&Live::read()?.id, now() + hours * 3600)?;
    look()?;
    if noted("switched") < began { note("none", now()) } else { Ok(()) }
}

/// Whether there was no account to move to just now.
fn nowhere() -> bool {
    noted("none") + 120 > now()
}

/// How many hours to pass over the account for, if another would do better. A busy server, say,
/// is as busy for the next.
fn skip_for(failure: &Value) -> Option<i64> {
    match failure["error"].as_str()? {
        "oauth_org_not_allowed" => Some(6),
        "rate_limit" if failure["last_assistant_message"].as_str()?.starts_with("You've hit your") => Some(1),
        _ => None,
    }
}

/// Refused accounts and when to try them again, when the last switch was (`switched`), and when there
/// was last no account to move to (`none`).
fn notes() -> PathBuf {
    root().join("refused.json")
}

fn noted(key: &str) -> i64 {
    read_json(&notes()).ok().and_then(|n| n.get(key)?.as_i64()).unwrap_or(0)
}

fn note(key: &str, at: i64) -> Result<()> {
    write_json(&notes(), key, &json!(at))
}

/// Note the switch that `write` makes: before it, so no session finds the login new and the note old.
pub fn note_switch(write: impl FnOnce() -> Result<()>) -> Result<()> {
    let before = noted("switched");
    note("switched", now())?;
    write().inspect_err(|_| {
        let _ = note("switched", before);
    })
}

/// Until when an account is passed over.
pub fn until(id: &str) -> Option<String> {
    let at = Some(noted(id)).filter(|at| *at > now())?;
    Some(Timestamp::from_second(at).ok()?.to_zoned(TimeZone::system()).strftime("%a %H:%M").to_string())
}

pub fn forgive(id: &str) -> Result<()> {
    if noted(id) > 0 { note(id, 0) } else { Ok(()) }
}

fn now() -> i64 {
    Timestamp::now().as_second()
}

/// Have Claude Code run the hooks, and go on after a switch without asking.
pub fn set_up() -> Result<()> {
    let program = std::env::current_exe()?;
    let program = program.to_str().context("tsugi's path isn't text")?.replace('\'', r"'\''");
    change_settings(|all| add_to(all, &format!("'{program}'")))
}

pub fn take_down() -> Result<()> {
    change_settings(|all| {
        remove_from(all);
        Ok(())
    })
}

fn change_settings(change: impl FnOnce(&mut Map<String, Value>) -> Result<()>) -> Result<()> {
    let path = claude_dir().join("settings.json");
    let old = if path.exists() { read_json(&path)? } else { Map::new() };
    let mut new = old.clone();
    change(&mut new)?;
    for key in ["env", "hooks"] {
        if new.get(key) != old.get(key) {
            write_json(&path, key, new.get(key).unwrap_or(&Value::Null))?;
        }
    }
    Ok(())
}

fn add_to(all: &mut Map<String, Value>, program: &str) -> Result<()> {
    for key in ["env", "hooks"] {
        ensure!(all.get(key).is_none_or(Value::is_object), "`{key}` in Claude Code's settings.json isn't an object");
    }
    remove_from(all);
    let hook = |command: &str| json!({ "type": "command", "command": format!("{program} {command}"), "timeout": 300 });
    let mut wakes = hook("refused");
    wakes["asyncRewake"] = json!(true);
    let hooks = all.entry("hooks").or_insert_with(|| json!({}));
    for (event, entry) in [
        ("StopFailure", json!({ "matcher": "rate_limit|oauth_org_not_allowed", "hooks": [wakes] })),
        ("UserPromptSubmit", json!({ "hooks": [hook("resume")] })),
    ] {
        match hooks[event].as_array_mut() {
            Some(others) => others.push(entry),
            None => hooks[event] = json!([entry]),
        }
    }
    all.entry("env").or_insert_with(|| json!({}))[NO_DIALOG] = json!("1");
    Ok(())
}

fn remove_from(all: &mut Map<String, Value>) {
    if let Some(env) = all.get_mut("env").and_then(Value::as_object_mut) {
        env.shift_remove(NO_DIALOG);
        if env.is_empty() {
            all.shift_remove("env");
        }
    }
    let Some(hooks) = all.get_mut("hooks").and_then(Value::as_object_mut) else { return };
    for (event, command) in [("StopFailure", "/tsugi' refused"), ("UserPromptSubmit", "/tsugi' resume")] {
        let Some(entries) = hooks.get_mut(event).and_then(Value::as_array_mut) else { continue };
        let before = entries.len();
        entries.retain(|e| !e["hooks"][0]["command"].as_str().is_some_and(|c| c.ends_with(command)));
        if entries.is_empty() && before > 0 {
            hooks.shift_remove(event);
        }
    }
    if hooks.is_empty() {
        all.shift_remove("hooks");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_another_account_helps_with() {
        let said = |error: &str, text: &str| skip_for(&json!({ "error": error, "last_assistant_message": text }));
        assert_eq!(said("oauth_org_not_allowed", "Claude Code can't use your Claude subscription, …"), Some(6));
        assert_eq!(said("rate_limit", "You've hit your Opus limit · resets 3:45pm"), Some(1));
        assert_eq!(said("rate_limit", "API Error: Server is temporarily limiting requests (not your usage limit)"), None);
        assert_eq!(said("server_error", "API Error: Overloaded"), None);
    }

    #[test]
    fn settings_come_back_as_they_were() {
        let mine = json!([{ "hooks": [{ "command": "mine" }] }]);
        for before in [json!({}), json!({ "hooks": { "Stop": [], "StopFailure": mine, "UserPromptSubmit": mine }, "env": { "A": "1" }, "tui": "x" })] {
            let mut all = before.as_object().unwrap().clone();
            add_to(&mut all, "'/bin/tsugi'").unwrap();
            let once = all.clone();
            add_to(&mut all, "'/bin/tsugi'").unwrap();
            assert_eq!(all, once, "twice is once");
            assert_eq!(all["env"][NO_DIALOG], "1");
            remove_from(&mut all);
            assert_eq!(serde_json::to_string(&all).unwrap(), before.to_string());
        }
    }
}
