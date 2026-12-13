//! tsugi moves Claude Code to your next account before the current one hits its limit.

mod account;
mod keychain;
mod lock;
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
        ["on"] => service::on(),
        ["off"] => service::off(),
        ["run"] => run(),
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
    print_line("●", &live.email, usage::fetch(live.login.token()));
    for spare in spares(&live)? {
        print_line(&spare.number.to_string(), &spare.email, spare_usage(&spare));
    }
    if !service::running() {
        println!("\nNot switching by itself: `tsugi on` starts it.");
    }
    Ok(())
}

fn print_line(mark: &str, email: &str, usage: Result<Usage>) {
    match usage {
        Ok(usage) => println!("{mark} {email:<32} {usage}"),
        Err(e) => println!("{mark} {email:<32} {e:#}"),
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
    let live = Live::read()?;
    // Claude Code renews its login whenever it's used, so nobody is using it.
    if live.login.expiring() {
        return Ok(60);
    }
    let used = usage::fetch(live.login.token())?.used();
    if used < SWITCH_AT {
        COMPLAINTS.lock().unwrap().clear();
        return Ok(if used < 80.0 { 120 } else { 30 });
    }
    match best_spare(&live)? {
        Some((spare, usage)) if usage.used() < SWITCH_AT => {
            account::switch(&live, &spare)?;
            log(&format!("{} is at {used:.0}%: switched to {}", live.email, spare.email));
            Ok(30)
        }
        _ => Ok(300),
    }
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

/// The spare with the most left. One that's signed out is passed over. One whose usage can't be
/// read just now is too, but if no other has room that's an error, to try again soon.
fn best_spare(live: &Live) -> Result<Option<(Account, Usage)>> {
    let mut best: Option<(Account, Usage)> = None;
    let mut unread = None;
    for spare in spares(live)? {
        match spare_usage(&spare) {
            Ok(usage) if best.as_ref().is_none_or(|(_, b)| usage.used() < b.used()) => best = Some((spare, usage)),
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
