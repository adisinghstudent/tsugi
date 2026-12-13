//! tsugi moves Claude Code to your next account before the current one hits its limit.

mod account;
mod lock;
#[cfg_attr(target_os = "macos", path = "keychain.rs")]
#[cfg_attr(not(target_os = "macos"), path = "file.rs")]
mod logins;
mod refused;
#[cfg_attr(target_os = "macos", path = "launchd.rs")]
#[cfg_attr(not(target_os = "macos"), path = "systemd.rs")]
mod service;
mod usage;

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::Duration;

use account::{Account, Live, SignIn, Turn};
use anyhow::{Context, Result, bail};
use usage::Usage;

/// Switch at this much of a limit. Running sessions keep a login for about 30 seconds, so the
/// switch has to come before the limit does.
const SWITCH_AT: f64 = 95.0;

const HELP: &str = "\
tsugi moves Claude Code to your next account before the current one hits its limit.

  tsugi                  your accounts and how much of each is used
  tsugi add              sign in to another account
  tsugi next             switch now
  tsugi remove <email>   forget a spare account (or its number)
  tsugi on | off         start or stop the background service";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => status(),
        ["add"] => add(),
        ["next"] => next(),
        ["remove", email] => remove(email),
        ["on"] => on(),
        ["off"] => off(),
        ["run"] => run(),
        ["refused"] => refused::refused(),
        ["resume"] => refused::resume(),
        ["pass", hours] => refused::pass(hours.parse()?, look),
        ["help" | "-h" | "--help"] => {
            println!("{HELP}");
            Ok(())
        }
        _ => bail!("unknown command\n\n{HELP}"),
    }
}

fn status() -> Result<()> {
    let _turn = Turn::wait()?;
    let live = Live::read()?;
    print_line("●", &live.email, &live.id, usage::fetch(live.login.token()));
    for spare in spares(&live)? {
        print_line(&spare.number.to_string(), &spare.email, &spare.id, spare_usage(&spare));
    }
    if !service::running() {
        println!("\nNot switching by itself: `tsugi on` starts it.");
    }
    Ok(())
}

fn print_line(mark: &str, email: &str, id: &str, usage: Result<Usage>) {
    let refused = refused::until(id).map(|at| format!("   refused, passed over until {at}")).unwrap_or_default();
    match usage {
        Ok(usage) => println!("{mark} {email:<32} {usage}{refused}"),
        Err(e) => println!("{mark} {email:<32} {e:#}{refused}"),
    }
}

fn add() -> Result<()> {
    // Whatever would be in the way is better said before the browser than after it.
    let live = {
        let _turn = Turn::wait()?;
        Live::read()?
    };
    println!("Sign in to an account other than {}. If your browser is signed in to that one, open the link below in a private window.\n", live.email);
    let new = SignIn::new()?;
    // The browser can take minutes, and the service went on meanwhile.
    let _turn = Turn::wait()?;
    if new.id == Live::read()?.id {
        bail!(
            "that was {}, the account Claude Code is using now. If your browser is signed in to it, run `tsugi add` again, \
             open the link it prints in a private window, and sign in to your other account there.",
            new.email
        );
    }
    new.keep()?;
    println!("Added {}.", new.email);
    Ok(())
}

fn next() -> Result<()> {
    let _turn = Turn::wait()?;
    let live = Live::read()?;
    let (spare, usage) = best_spare(&live)?.context("no spare account can be used: `tsugi add` signs in to one")?;
    account::switch(&live, &spare)?;
    println!("{} → {}  {usage}", live.email, spare.email);
    Ok(())
}

/// `which`: an email, or the number `tsugi` lists it by.
fn remove(which: &str) -> Result<()> {
    let _turn = Turn::wait()?;
    let live = Live::read()?;
    let mut found = spares(&live)?;
    found.retain(|a| a.email == which || a.number.to_string() == which);
    match &found[..] {
        [spare] => {
            spare.forget()?;
            println!("Removed {}.", spare.email);
            Ok(())
        }
        [] if live.email == which => bail!("Claude Code is using {which} now: `tsugi next` first"),
        [] => bail!("no account {which}"),
        _ => bail!("{which} has more than one account: give the number `tsugi` lists it by"),
    }
}

/// Start the service, or start it again after an update.
fn on() -> Result<()> {
    refused::set_up()?;
    service::start(&std::env::current_exe()?)?;
    println!("On. It starts when you log in, and writes each switch to {}.", service::log().display());
    Ok(())
}

fn off() -> Result<()> {
    service::stop()?;
    refused::take_down()?;
    println!("Off. Claude Code stays on the account it has.");
    Ok(())
}

/// The service: check, switch when it's time, sleep.
fn run() -> Result<()> {
    loop {
        let wait = check().unwrap_or_else(|e| {
            complain(&format!("{e:#}"));
            60
        });
        std::thread::sleep(Duration::from_secs(wait));
    }
}

/// One look at the account in use. Returns how many seconds until the next.
fn check() -> Result<u64> {
    let _turn = Turn::wait()?;
    look()
}

fn look() -> Result<u64> {
    let live = Live::read()?;
    // What has run out: the account, or only its share of one model.
    let (why, spent, wait): (_, fn(&Usage) -> f64, _) = if refused::until(&live.id).is_some() {
        ("was refused".into(), Usage::used, 300)
    } else {
        // Claude Code renews its login whenever it's used, so nobody is using it.
        if live.login.expiring() {
            return Ok(60);
        }
        let usage = usage::fetch(live.login.token())?;
        let most = usage.with_models();
        if most < SWITCH_AT {
            COMPLAINTS.lock().unwrap().clear();
            return Ok(pause(most));
        }
        (format!("is at {most:.0}%"), if usage.used() < SWITCH_AT { Usage::with_models } else { Usage::used }, pause(usage.used()))
    };
    match best_spare(&live)? {
        Some((spare, usage)) if spent(&usage) < SWITCH_AT => {
            account::switch(&live, &spare)?;
            log(&format!("{} {why}: switched to {}", live.email, spare.email));
            Ok(pause(usage.used()))
        }
        _ => Ok(wait),
    }
}

/// How many seconds to the next look, with this much of the account used. Asked every
/// 30 seconds, Anthropic often answers 429.
fn pause(used: f64) -> u64 {
    if used < SWITCH_AT { 120 } else { 300 }
}

/// Every account but the one in use.
fn spares(live: &Live) -> Result<Vec<Account>> {
    Ok(Account::all()?.into_iter().filter(|a| a.id != live.id).collect())
}

fn spare_usage(spare: &Account) -> Result<Usage> {
    usage::fetch(spare.login()?.context(SignedOut)?.token())
}

#[derive(Debug)]
struct SignedOut;

impl std::fmt::Display for SignedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("signed out: `tsugi add` signs in again")
    }
}

/// The spare with the most left, one with a model's share spent only if there's no other. One that's
/// signed out or was refused is passed over. One whose usage can't be read just now is too, but if
/// no other has room that's an error, to try again soon.
fn best_spare(live: &Live) -> Result<Option<(Account, Usage)>> {
    let mut best: Option<(Account, Usage)> = None;
    let mut unread = None;
    let rank = |u: &Usage| (u.with_models() >= SWITCH_AT, u.used());
    for spare in spares(live)?.into_iter().filter(|s| refused::until(&s.id).is_none()) {
        match spare_usage(&spare) {
            Ok(usage) if best.as_ref().is_none_or(|(_, b)| rank(&usage) < rank(b)) => best = Some((spare, usage)),
            Ok(_) => {}
            Err(e) if e.is::<SignedOut>() => complain(&format!("{}: {e:#}", spare.email)),
            Err(e) => unread = Some(e.context(spare.email)),
        }
    }
    match unread {
        Some(e) if best.as_ref().is_none_or(|(_, b)| b.used() >= SWITCH_AT) => Err(e),
        _ => Ok(best),
    }
}

/// What has gone wrong since the last check that went well.
static COMPLAINTS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Log trouble once, not at every check until it's over.
fn complain(said: &str) {
    if COMPLAINTS.lock().unwrap().insert(said.into()) {
        log(said);
    }
}

fn log(line: &str) {
    eprintln!("{} {line}", jiff::Zoned::now().strftime("%Y-%m-%d %H:%M:%S"));
}
