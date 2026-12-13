# tsugi 次

Moves Claude Code to your next account before the current one hits its limit.

It runs in the background on your Mac. Your terminal, your shell and Claude Code need no setup,
and the sessions you have open follow along without a restart.

```sh
cargo install --git https://github.com/larstalian/tsugi
tsugi add      # sign in to another account, in the browser
tsugi on       # start the background service
```

```
$ tsugi
● you@example.com                  5 hours  62%   week  18%   resets Sat 15:59
1 work@example.com                 5 hours   0%   week   4%   resets Thu 09:00
```

`tsugi next` switches now, `tsugi remove <email>` forgets a spare, `tsugi off` stops the service.

## How it works

- Every two minutes (every 30 seconds from 80%) tsugi asks Anthropic how much of the account's
  5-hour and weekly limits is used, as `/usage` does.
- At 95% it swaps the sign-in Claude Code keeps in the macOS Keychain for that of the spare with the
  most left. Running sessions read it again within about 30 seconds, which is why it doesn't wait
  for 100%.
- Each spare is a Claude Code config folder of its own, in `~/.tsugi`. Claude Code signs in and
  renews the tokens there; tsugi only swaps them, holding the locks Claude Code uses itself.

Tokens stay in the Keychain and are sent only to Anthropic. There is no proxy, so everything that
needs a direct connection, Remote Control included, isn't affected by one.

## Limits

- macOS only, for Claude subscriptions.
- It relies on how Claude Code stores its sign-in and on the address `/usage` reads, neither of
  which is documented. If they change, tsugi stops switching and says why in
  `~/Library/Logs/tsugi.log`. Tested with Claude Code 2.1.346.
- Limits for a single model don't cause a switch.
- Claude Code keeps MCP servers' sign-ins in the same Keychain item. With more than a few of them the
  item gets too long for tsugi to write without exposing it to other programs; `tsugi` then says so
  and never switches.
- A conversation you go on with after a switch is sent to the new account. Claude Code may ask
  first when you resume one.
- With every account at its limit, it stays where it is and looks again every five minutes.
