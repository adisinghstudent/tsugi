//! When Anthropic refuses the account in use all the same: its limit came between two checks, or
//! its subscription is turned off. A hook in Claude Code sees to it: `tsugi refused`, when a turn
//! ends in an error, moves to another account and then wakes the session. Left idle, it would wait
//! for the limit to start again, or open a menu about it.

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
/// A session that was just refused has the new login two seconds after a switch (Claude Code
/// 2.1.351). Woken before that, it asks once more with the old one, and then waits for a person.
const SEEN: i64 = 5;
/// Shown to Claude.
const WAKE_UP: &str = "Anthropic refused the account in use, so tsugi looked for another one. Go on with the task where it stopped.";
const NO_DIALOG: &str = "CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG";

/// The hook for a turn that ended in an error. Exit code 2 wakes the session.
pub fn refused() -> Result<()> {
    let began = now();
    let Some(hours) = skip_for(&serde_json::from_reader(std::io::stdin())?) else { return Ok(()) };
    // A session with credentials of its own isn't on the account tsugi switches.
    let own = ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_BASE_URL", "CLAUDE_CODE_OAUTH_TOKEN", "CLAUDE_CONFIG_DIR"];
    if own.iter().any(|k| std::env::var_os(k).is_some()) {
        return Ok(());
    }
    // On its own, as `claude -p` ends now and takes its hooks with it.
    let log = OpenOptions::new().create(true).append(true).open(service::log())?;
    let mut pass = Command::new(std::env::current_exe()?);
    pass.args(["pass", &hours.to_string()]).process_group(0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(log).spawn()?;
    // `pass` begins a moment later, so what's just after a switch for it has to be for this too.
    let switched = || noted("switched") + KEPT + 1 >= began;
    while !switched() && !nowhere() && now() < began + 120 {
        std::thread::sleep(Duration::from_millis(200));
    }
    // With no other account to go on with, Claude Code's own wait is of more use.
    if !switched() {
        return Ok(());
    }
    // Refused later than it should have had the new login, it may still have the old one, or the
    // new account refuses too. What's refused after it's woken then is the new account for sure.
    let at = noted("switched");
    let wake = if began <= at + SEEN { at + SEEN } else { at + KEPT + 3 };
    std::thread::sleep(Duration::from_secs((wake - now()).max(0) as u64));
    eprintln!("{WAKE_UP}");
    std::process::exit(2)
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

/// Pass over an account that says it has nothing left, until it has again. It's asked again within
/// the hour all the same: a limit can be lifted, and more can be bought.
pub fn spent(id: &str, until: Timestamp) -> Result<()> {
    note(id, until.as_second().min(now() + 3600))
}

pub fn forgive(id: &str) -> Result<()> {
    if noted(id) > 0 { note(id, 0) } else { Ok(()) }
}

fn now() -> i64 {
    Timestamp::now().as_second()
}

/// Have Claude Code run the hook, and go on after a switch without asking.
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
    let mut wakes = json!({ "type": "command", "command": format!("{program} refused"), "timeout": 300 });
    wakes["asyncRewake"] = json!(true);
    let entry = json!({ "matcher": "rate_limit|oauth_org_not_allowed", "hooks": [wakes] });
    let hooks = all.entry("hooks").or_insert_with(|| json!({}));
    match hooks["StopFailure"].as_array_mut() {
        Some(others) => others.push(entry),
        None => hooks["StopFailure"] = json!([entry]),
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
    // `resume` is a hook that tsugi 0.1.0 added.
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

    #[test]
    fn the_hook_of_an_older_tsugi_goes() {
        let old = json!({ "hooks": [{ "type": "command", "command": "'/bin/tsugi' resume", "timeout": 300 }] });
        let mut all = json!({ "hooks": { "UserPromptSubmit": [old] } }).as_object().unwrap().clone();
        add_to(&mut all, "'/bin/tsugi'").unwrap();
        assert!(all["hooks"].get("UserPromptSubmit").is_none());
        assert_eq!(all["hooks"]["StopFailure"][0]["hooks"][0]["command"], "'/bin/tsugi' refused");
    }
}
