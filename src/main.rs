//! tsugi: automatic account switching for Claude Code.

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
use usage::{Unsaid, Usage};

/// Switch at this much of a limit, as it's only looked at every two minutes, and a refusal stops
/// subagents and ends `claude -p`. What's left is used when the other accounts have nothing.
const SWITCH_AT: f64 = 95.0;

const HELP: &str = "\
tsugi switches Claude Code to your next account before the current one hits its limit.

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
        // What tsugi 0.1.0 had Claude Code run before each prompt, until `tsugi on` takes it out.
        ["resume"] => Ok(()),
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
        say("\nNot switching by itself: `tsugi on` starts it.");
    }
    Ok(())
}

/// Print a line of the list. A reader that has heard enough (`tsugi | head -1`) ends it quietly.
fn say(line: &str) {
    use std::io::Write;
    if writeln!(std::io::stdout(), "{line}").is_err() {
        std::process::exit(0);
    }
}

fn print_line(mark: &str, email: &str, id: &str, usage: Result<Usage>) {
    let refused = refused::until(id).map(|at| format!("   passed over until {at}")).unwrap_or_default();
    match usage {
        Ok(usage) => say(&format!("{mark} {email:<32} {usage}{refused}")),
        Err(e) => say(&format!("{mark} {email:<32} {e:#}{refused}")),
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
    println!("{} → {}  {}", live.email, spare.email, usage.map_or(Unsaid.to_string(), |u| u.to_string()));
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
    // What has run out: the account, or only its share of one model. And how much a spare may have
    // used to be worth moving to: with nothing left here, one with anything left is.
    let nothing_left = || ("has nothing left".to_string(), Usage::used as fn(&Usage) -> f64, 100.0, 300);
    let (why, spent, room, wait) = if refused::until(&live.id).is_some() {
        nothing_left()
    } else {
        // Claude Code renews its login whenever it's used, so nobody is using it.
        if live.login.expiring() {
            return Ok(60);
        }
        let usage = match usage::fetch(live.login.token()) {
            // Asking more often only makes it longer. Until it says, a refusal is what moves on.
            Err(e) if e.is::<Unsaid>() => {
                complain(&format!("{e}"));
                return Ok(300);
            }
            usage => usage?,
        };
        let most = usage.with_models();
        if most < SWITCH_AT {
            COMPLAINTS.lock().unwrap().clear();
            return Ok(pause(most));
        }
        match usage.spent_until() {
            // No need to ask it again before then.
            Some(until) => {
                refused::spent(&live.id, until)?;
                nothing_left()
            }
            None => (format!("is at {most:.0}%"), if usage.used() < SWITCH_AT { Usage::with_models } else { Usage::used }, SWITCH_AT, pause(usage.used())),
        }
    };
    match best_spare(&live)? {
        Some((spare, usage)) if usage.as_ref().is_none_or(|u| spent(u) < room) => {
            account::switch(&live, &spare)?;
            log(&format!("{} {why}: switched to {}", live.email, spare.email));
            Ok(usage.map_or(120, |u| pause(u.used())))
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

/// The first spare in the order `rank` gives. One that's signed out or was refused is passed over. One
/// whose usage can't be read just now is too, but if no other may have room that's an error, to try
/// again soon.
fn best_spare(live: &Live) -> Result<Option<(Account, Option<Usage>)>> {
    let mut best: Option<(Account, Option<Usage>)> = None;
    let mut unread = None;
    for spare in spares(live)?.into_iter().filter(|s| refused::until(&s.id).is_none()) {
        let usage = match spare_usage(&spare) {
            Ok(usage) => match usage.spent_until() {
                // No need to ask it again before then.
                Some(until) => {
                    refused::spent(&spare.id, until)?;
                    continue;
                }
                None => Some(usage),
            },
            Err(e) if e.is::<Unsaid>() => None,
            Err(e) if e.is::<SignedOut>() => {
                complain(&format!("{}: {e:#}", spare.email));
                continue;
            }
            Err(e) => {
                unread = Some(e.context(spare.email));
                continue;
            }
        };
        if best.as_ref().is_none_or(|(_, b)| rank(&usage) < rank(b)) {
            best = Some((spare, usage));
        }
    }
    match unread {
        Some(e) if best.as_ref().is_none_or(|(_, b)| rank(b) >= SPENT) => Err(e),
        _ => Ok(best),
    }
}

/// From here on in `rank`, a spare is known to have nothing left.
const SPENT: (u8, bool, f64) = (2, false, 0.0);

/// The order to choose spares in: those with room, one with a model's share spent after the others;
/// then one Anthropic won't say the usage of, which may have room all the same; then the spent.
fn rank(usage: &Option<Usage>) -> (u8, bool, f64) {
    match usage {
        Some(u) if u.used() < SWITCH_AT => (0, u.with_models() >= SWITCH_AT, u.used()),
        None => (1, false, 0.0),
        Some(u) => (2, false, u.used()),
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_spare_anthropic_wont_describe_comes_before_the_spent() {
        let week = |used: f64, model: f64| {
            let limits = json!([{"percent": model, "scope": {"model": {"display_name": "Fable"}}}]);
            Some(Usage::parse(&json!({"five_hour": null, "seven_day": {"utilization": used}, "limits": limits})).unwrap())
        };
        let order = [week(10.0, 0.0), week(40.0, 0.0), week(5.0, 97.0), None, week(95.0, 0.0), week(100.0, 0.0)];
        assert!(order.windows(2).all(|pair| rank(&pair[0]) < rank(&pair[1])));
        assert!(rank(&None) < SPENT && rank(&week(95.0, 0.0)) >= SPENT);
    }
}
