//! Accounts. The one in use is Claude Code's own sign-in. Each spare is a Claude config folder of
//! its own, `~/.tsugi/<n>`, so Claude Code does the signing in and renews the tokens there.
//!
//! A login is renewed with a token that works once, so only one copy of it may ever be used. The
//! account in use may have an old copy in its folder: nothing touches that until a switch away
//! from the account writes the current login over it.
//!
//! A login says whose it is. The account `~/.claude.json` names is a label on it, put right when
//! it's another's.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value, json};

use crate::lock::Locks;
use crate::logins;
use crate::refused;

const LOGIN: &str = "claudeAiOauth";
const OWNER: &str = "oauthAccount";

pub fn home() -> PathBuf {
    std::env::home_dir().expect("a home folder")
}

pub fn root() -> PathBuf {
    home().join(".tsugi")
}

/// Claude Code's own config folder.
pub fn claude_dir() -> PathBuf {
    home().join(".claude")
}

fn live_config() -> PathBuf {
    home().join(".claude.json")
}

/// Where a new account signs in, until it's kept.
fn signing_in() -> PathBuf {
    root().join("signing-in")
}

/// One tsugi at a time: the service and the commands all read and write logins holding this.
pub struct Turn(#[allow(dead_code)] fs::File);

impl Turn {
    pub fn wait() -> Result<Turn> {
        let file = lock_file("lock")?;
        let until = Instant::now() + Duration::from_secs(180);
        while file.try_lock().is_err() {
            ensure!(Instant::now() < until, "another tsugi is taking too long");
            std::thread::sleep(Duration::from_millis(50));
        }
        label()?;
        Ok(Turn(file))
    }
}

/// Have Claude Code's config name the account its login is for, when it's one of tsugi's: a switch
/// that was cut short leaves the name of the account before.
fn label() -> Result<()> {
    let wrong = || -> Option<Value> {
        let login = live_login().ok()?.1;
        let named = read_json(&live_config()).ok()?.get(OWNER).cloned()?;
        if belongs(&login, &named) {
            return None;
        }
        Account::all().ok()?.into_iter().map(|a| a.owner).find(|owner| belongs(&login, owner))
    };
    if wrong().is_none() {
        return Ok(());
    }
    // Claude Code holds its locks until both are written, so what's wrong then is wrong.
    let _locks = Locks::take(&home())?;
    wrong().map_or(Ok(()), |owner| write_json(&live_config(), OWNER, &owner))
}

/// The account Claude Code is signed in with now.
pub struct Live {
    pub id: String,
    pub email: String,
    pub login: Login,
    owner: Value,
}

impl Live {
    pub fn read() -> Result<Live> {
        let (item, login) = live_login()?;
        ensure!(logins::fits(&item), "Claude Code keeps too many MCP servers' sign-ins beside its own for tsugi to write it back");
        let owner = read_json(&live_config())?.get(OWNER).cloned().context("Claude Code doesn't say whose sign-in it has")?;
        // Not one of tsugi's (see `label`): Claude Code is being signed in to another just now.
        ensure!(belongs(&login, &owner), "Claude Code's sign-in isn't the account it names: run `claude auth login`");
        let (id, email) = identity(&owner)?;
        Ok(Live { id, email, login: Login(login), owner })
    }
}

/// An account with a folder of its own.
pub struct Account {
    pub number: u32,
    pub id: String,
    pub email: String,
    dir: PathBuf,
    owner: Value,
}

impl Account {
    /// Every account with a folder, by number.
    pub fn all() -> Result<Vec<Account>> {
        let entries = fs::read_dir(root())?;
        let mut all: Vec<Account> = entries.flatten().filter_map(|e| Account::at(e.path())).collect();
        all.sort_by_key(|a| a.number);
        Ok(all)
    }

    fn at(dir: PathBuf) -> Option<Account> {
        let number = dir.file_name()?.to_str()?.parse().ok()?;
        let owner = read_json(&dir.join(".claude.json")).ok()?.get(OWNER).cloned()?;
        let (id, email) = identity(&owner).ok()?;
        Some(Account { number, id, email, dir, owner })
    }

    /// The login, renewed first by Claude Code if it's about to run out. `None`: signed out.
    pub fn login(&self) -> Result<Option<Login>> {
        let mut login = stored(&self.dir, &self.owner)?;
        if login.expiring() && !login.signed_out() {
            // `/usage` renews the login and asks no model anything.
            let mut renew = claude(&self.dir)?;
            renew.args(["-p", "/usage", "--no-session-persistence"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            run_for(renew, Duration::from_secs(120))?;
            login = stored(&self.dir, &self.owner)?;
        }
        if login.signed_out() {
            return Ok(None);
        }
        ensure!(!login.expiring(), "Claude Code couldn't renew the sign-in just now");
        Ok(Some(login))
    }

    pub fn forget(&self) -> Result<()> {
        forget(&self.dir)
    }
}

/// An account just signed in to, in a folder for that alone. It's gone when this is dropped.
pub struct SignIn {
    pub id: String,
    pub email: String,
    login: Login,
    owner: Value,
    _one_at_a_time: fs::File,
}

impl SignIn {
    /// Sign in to an account in the browser, through Claude Code.
    pub fn new() -> Result<SignIn> {
        let one = lock_file("signing-in.lock")?;
        ensure!(one.try_lock().is_ok(), "another `tsugi add` is waiting for its browser");
        let dir = signing_in();
        // What a sign-in that was killed left.
        forget(&dir)?;
        make_private_dir(&dir)?;
        let signed_in = || -> Result<(Login, Value)> {
            ensure!(claude(&dir)?.args(["auth", "login"]).status()?.success(), "the sign-in wasn't finished");
            let owner = read_json(&dir.join(".claude.json"))?.get(OWNER).cloned().context("Claude Code doesn't say whose sign-in it is")?;
            Ok((stored(&dir, &owner)?, owner))
        };
        let done = signed_in().and_then(|(login, owner)| Ok((identity(&owner)?, login, owner)));
        match done {
            Ok(((id, email), login, owner)) => Ok(SignIn { id, email, login, owner, _one_at_a_time: one }),
            Err(e) => {
                forget(&dir)?;
                Err(e)
            }
        }
    }

    /// Make it a spare, in place of an older sign-in to the same account.
    pub fn keep(&self) -> Result<()> {
        store(&self.id, &self.login, &self.owner)?;
        refused::forgive(&self.id)
    }
}

impl Drop for SignIn {
    fn drop(&mut self) {
        let _ = forget(&signing_in());
    }
}

/// Keep a login in its account's folder, the one it has or a new one.
fn store(id: &str, login: &Login, owner: &Value) -> Result<()> {
    let dir = match Account::all()?.into_iter().find(|a| a.id == id) {
        Some(account) => account.dir,
        // One without a config is what's left of a `store` that was cut short.
        None => (1..).map(|n: u32| root().join(n.to_string())).find(|d| !d.join(".claude.json").exists()).expect("a free number"),
    };
    make_private_dir(&dir)?;
    logins::write(&dir, &json!({ LOGIN: login.0 }))?;
    write_json(&dir.join(".claude.json"), OWNER, owner)
}

/// Make `to` the account Claude Code uses, and keep the one it used as a spare. Running sessions
/// follow within about 30 seconds.
pub fn switch(from: &Live, to: &Account) -> Result<()> {
    let login = to.login()?.context("signed out")?;
    let _locks = Locks::take(&home())?;
    // Claude Code may have renewed its login, or been signed in to another account, until now.
    let now = Live::read()?;
    ensure!(now.id == from.id, "Claude Code was just signed in to {}", now.email);
    store(&now.id, &now.login, &now.owner)?;

    // Claude Code keeps other things beside its login (MCP servers' sign-ins): they stay.
    let (mut item, _) = live_login()?;
    item.insert(LOGIN.into(), login.0);
    refused::note_switch(|| logins::write(&claude_dir(), &Value::Object(item)))?;
    // Cut short here, `label` does the rest.
    write_json(&live_config(), OWNER, &to.owner)
}

/// A login as Claude Code keeps it.
pub struct Login(Value);

impl Login {
    pub fn token(&self) -> &str {
        self.0["accessToken"].as_str().unwrap_or_default()
    }

    /// Claude Code empties the token it renews with once Anthropic has turned it down.
    fn signed_out(&self) -> bool {
        self.0["refreshToken"].as_str().is_none_or(str::is_empty)
    }

    /// Whether the token runs out within five minutes.
    pub fn expiring(&self) -> bool {
        self.0["expiresAt"].as_i64().is_none_or(|at| at < jiff::Timestamp::now().as_millisecond() + 300_000)
    }
}

/// What Claude Code keeps with its login, and the login in it.
fn live_login() -> Result<(Map<String, Value>, Value)> {
    let item = logins::read(&claude_dir())?;
    let login = item.get(LOGIN).cloned().context("Claude Code isn't signed in with a subscription: run `claude auth login`")?;
    Ok((item, login))
}

/// The login in an account's folder.
fn stored(dir: &Path, owner: &Value) -> Result<Login> {
    let login = logins::read(dir)?.get(LOGIN).cloned().context("no sign-in")?;
    ensure!(belongs(&login, owner), "the sign-in is another account's");
    Ok(Login(login))
}

/// Whether a login is `owner`'s: the same person, in the same organization.
fn belongs(login: &Value, owner: &Value) -> bool {
    ["accountUuid", "organizationUuid"].iter().all(|k| login[k].is_string() && login[k] == owner[k])
}

/// A key for an account in its organization, and its email.
fn identity(owner: &Value) -> Result<(String, String)> {
    let get = |k: &str| owner[k].as_str().with_context(|| format!("no {k} in Claude Code's account"));
    Ok((format!("{}/{}", get("accountUuid")?, get("organizationUuid")?), get("emailAddress")?.to_string()))
}

fn lock_file(name: &str) -> Result<fs::File> {
    make_private_dir(&root())?;
    Ok(fs::File::create(root().join(name))?)
}

fn make_private_dir(dir: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    Ok(fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?)
}

fn forget(dir: &Path) -> Result<()> {
    logins::delete(dir)?;
    if dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}

/// Claude Code on the account in `dir`, with nothing in its environment that names another.
fn claude(dir: &Path) -> Result<Command> {
    let path = std::env::var("PATH").unwrap_or_default();
    let dirs = std::env::split_paths(&path).chain([home().join(".local/bin"), "/opt/homebrew/bin".into()]);
    let program = dirs.map(|d| d.join("claude")).find(|p| p.is_file()).context("can't find claude")?;
    let mut command = Command::new(program);
    command
        .env_clear()
        .env("PATH", path)
        .env("HOME", home())
        .env("USER", std::env::var("USER").unwrap_or_default())
        .env("CLAUDE_CONFIG_DIR", dir)
        .current_dir(dir);
    if let Some(term) = std::env::var_os("TERM") {
        command.env("TERM", term);
    }
    Ok(command)
}

/// Run a command, and stop it if it takes longer than `limit`.
fn run_for(mut command: Command, limit: Duration) -> Result<()> {
    let mut child = command.spawn()?;
    let until = Instant::now() + limit;
    while child.try_wait()?.is_none() {
        if Instant::now() > until {
            child.kill()?;
            child.wait()?;
            bail!("Claude Code took too long");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

pub fn read_json(path: &Path) -> Result<Map<String, Value>> {
    let text = fs::read(path).with_context(|| format!("can't read {}", path.display()))?;
    serde_json::from_slice(&text).with_context(|| format!("{} isn't JSON", path.display()))
}

/// Set one key of a JSON file (`null` takes it out), leaving the rest as it is.
pub fn write_json(path: &Path, key: &str, value: &Value) -> Result<()> {
    let mut all = if path.exists() { read_json(path)? } else { Map::new() };
    match value {
        Value::Null => all.shift_remove(key),
        _ => all.insert(key.into(), value.clone()),
    };
    let end = if fs::read(path).is_ok_and(|text| text.ends_with(b"\n")) { "\n" } else { "" };
    replace(path, &(serde_json::to_string_pretty(&all)? + end))
}

/// Replace a file whole or not at all. A new one is the user's alone to read.
pub fn replace(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mode = fs::metadata(&path).map_or(0o600, |m| m.permissions().mode() & 0o777);
    let new = path.with_extension("tsugi-new");
    let write = || -> Result<()> {
        let mut file = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(mode).open(&new)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        Ok(fs::rename(&new, &path)?)
    };
    write().inspect_err(|_| {
        let _ = fs::remove_file(&new);
    })
}
