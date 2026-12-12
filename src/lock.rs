//! The locks Claude Code takes to renew its login and write its config. Each is a folder: whoever
//! makes it holds it. With all of them held, no session is halfway through either.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};

/// In the order Claude Code takes them.
const LOCKS: [&str; 4] = [".claude/.oauth_refresh.lock", ".claude.lock", ".claude/.storage-write.lock", ".claude.json.lock"];

/// A holder touches its lock every few seconds, so one this old was left by a crash.
const ABANDONED: Duration = Duration::from_secs(60);

pub struct Locks(Vec<PathBuf>);

impl Locks {
    pub fn take(home: &Path) -> Result<Locks> {
        let until = Instant::now() + Duration::from_secs(5);
        let mut held = Locks(vec![]);
        for lock in LOCKS.map(|l| home.join(l)) {
            while let Err(e) = fs::create_dir(&lock) {
                if e.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(e.into());
                }
                if Instant::now() > until {
                    bail!("Claude Code is busy with its sign-in");
                }
                let age = fs::metadata(&lock).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
                if age.is_some_and(|a| a > ABANDONED) {
                    let _ = fs::remove_dir(&lock);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            held.0.push(lock);
        }
        Ok(held)
    }
}

impl Drop for Locks {
    fn drop(&mut self) {
        for lock in self.0.iter().rev() {
            let _ = fs::remove_dir(lock);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_by_one_at_a_time_and_let_go() {
        let home = std::env::temp_dir().join(format!("baton-lock-{}", std::process::id()));
        fs::create_dir_all(home.join(".claude")).unwrap();
        let held = Locks::take(&home).unwrap();
        assert!(Locks::take(&home).is_err());
        assert!(LOCKS.iter().all(|l| home.join(l).exists()), "the one that failed left the holder's alone");
        drop(held);
        assert!(LOCKS.iter().all(|l| !home.join(l).exists()));
        fs::remove_dir_all(home).unwrap();
    }
}
