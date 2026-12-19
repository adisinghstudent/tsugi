# tsugi 次

Automatic account switching for Claude Code.

When one of your Claude accounts nears its limit, tsugi moves Claude Code to the next. It runs in the
background, and open sessions follow along without a restart.

```sh
curl -fsSL https://raw.githubusercontent.com/larstalian/tsugi/main/install.sh | sh
tsugi add      # sign in to another account, in the browser
tsugi on       # start the background service
```

The first line puts `tsugi` in `~/.local/bin`, and updates it when run again. With Rust,
`cargo install --git https://github.com/larstalian/tsugi` builds it instead (on Linux that needs a C
compiler too).

```
$ tsugi
● you@example.com                  5 hours  62%   week  18%   resets Sat 15:59
1 work@example.com                 5 hours   0%   week   4%   resets Thu 09:00
```

`tsugi next` switches now, `tsugi remove <email>` forgets a spare, `tsugi off` stops the service.

## How it works

- Every two minutes tsugi asks Anthropic how much of the account's 5-hour and weekly limits is used,
  as `/usage` does.
- At 95%, also of a single model's limit, it swaps the sign-in Claude Code keeps (in the macOS Keychain,
  or `~/.claude/.credentials.json` on Linux) for that of the spare with the most left. Running sessions
  follow within seconds. It doesn't wait for 100%, because a refusal stops subagents and ends
  `claude -p`. What's left of the account is used later, when the others have nothing.
- If Claude is refused all the same (the limit came between two checks, or the subscription is turned
  off), tsugi switches at once, and a few seconds later Claude goes on with the task by itself. The
  refused account is passed over for an hour, or six if it's turned off.
- Each spare is a Claude Code config folder of its own, in `~/.tsugi`. Claude Code signs in and
  renews the tokens there; tsugi only swaps them, holding the locks Claude Code uses itself.

Tokens stay where Claude Code keeps them and are sent only to Anthropic. There is no proxy, so Remote
Control, which doesn't work through one, can be used between switches.

`tsugi on` adds to `~/.claude/settings.json`, and `tsugi off` takes out again: a hook that sees to a
refusal (`StopFailure`), and `CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG`, without which
Claude Code asks in every open session before it goes on with another account. Sessions started before
that may still ask.

## Limits

- macOS, and Linux with systemd, for Claude subscriptions. On a server, `loginctl enable-linger` keeps it
  running while nobody is logged in.
- It relies on how Claude Code stores its sign-in and on the address `/usage` reads, neither of
  which is documented. If they change, tsugi stops switching and says why in
  `~/Library/Logs/tsugi.log` (`~/.local/state/tsugi.log` on Linux). Tested with Claude Code 2.1.351.
- `claude -p` ends when it's refused. The next one has the new account.
- A subagent that is running when Claude is refused stops there. Claude is told, and can go on with
  it or start it again.
- On macOS, Claude Code keeps MCP servers' sign-ins in the same Keychain item. With more than a few
  of them the item gets too long for `security -i`, and tsugi then writes it as an argument to
  `security`, as Claude Code does: for a moment it can be seen by your own programs, which can read
  the item anyway.
- A conversation you go on with after a switch is sent to the new account, with its history.
- Remote Control stops when the account changes: `/remote-control` starts it again, but earlier
  messages may not show on the phone or the web.
- Claude can't use its earlier thinking in another organization, and separate subscriptions usually are,
  so the first answer after a switch is slower and uses more tokens.
- With every account at its limit, it stays where it is and looks again every five minutes.
- Anthropic answers only so many usage questions for a sign-in, and then none (429), sometimes for
  hours. A spare it won't answer for is used when no other has room. While it won't answer for the
  account in use, tsugi can't see the limit coming, and switches when Claude is refused.
