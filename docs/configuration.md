# Settings

You don't need a settings file. By default, yapstash saves T3 Code conversations, checks every supported provider and deletes nothing until you turn deletion on.

To change a setting, run:

```sh
logtrim config edit
```

The command opens your settings file, and saves your changes only if they're valid.

## Choose which providers and projects to include

T3 Code supplies the messages. These settings control which provider logs `logtrim` checks and which linked threads it includes. All three are on by default.

| Provider | Setting |
|---|---|
| Claude Code | `claude` |
| Codex | `codex` |
| OpenCode | `opencode` |

To leave out a provider, set it to `false`. You can also leave out projects, by their title in T3 Code or by their folder. For example, this leaves out OpenCode and two projects:

```toml
[sources]
opencode = false
exclude_projects = ["Private work", "~/code/client"]
```

yapstash doesn't save or delete anything you leave out. Leaving out a provider also leaves out [the T3 Code threads that used it](how-it-works.md#if-you-leave-out-a-provider-or-a-project).

Choose what to leave out before your first `logtrim sync`, because leaving something out later doesn't remove chats that are already saved.

Write a project's title exactly as T3 Code shows it, including capital letters. A folder starts with `/` or `~/`, and includes every folder inside it. If the folder is a symlink, use the path in your agent's logs. yapstash warns you about a project that it can't find. Claude Code uses the same folder name for some distinct paths. When a folder prefix could match an excluded project, `logtrim` [checks the working directory](internals.md#how-each-original-is-read). If the match remains uncertain, it reports the exclusion and skips both saving and cleanup for the linked chats.

## Change how long yapstash waits before deleting

With deletion on, yapstash [waits 2,592,000 seconds (30 days)](how-it-works.md#the-life-of-a-thread) by default after a thread is settled or archived in T3 Code. Cleanup happens on the next eligible run. Standalone chats stay on disk.

To wait 30 minutes, set the wait to 1,800 seconds.

```toml
[cleanup]
retention_seconds = 1800
```

To preview a 10-second wait without changing your settings or deleting anything, run

```sh
logtrim sync --report --retention-seconds 10
```

## Change how often yapstash runs

Your daily automation in T3 Code, or your systemd timer, decides when yapstash runs. Change the schedule there.

## Turn deletion on or off

Choose one command for your automation or timer.

| Command | What happens after saving |
|---|---|
| `logtrim sync` | Nothing else |
| `logtrim sync --delete providers` | Remove eligible provider sessions. Keep all T3 Code threads. |
| `logtrim sync --delete providers-and-t3` | Also remove eligible T3 Code threads, including those whose logs are already gone. |

Add `--report` to either cleanup command to preview it without saving or deleting. `logtrim sync --report` previews provider cleanup. A bare `--delete` is an error.

## Turn off other cleanup

Both cleanup modes also perform these tasks. You can turn off each one:

```toml
[maintenance]
archive_finished_chats = false
compact_opencode = false
```

- `archive_finished_chats` archives matching Claude and Codex chats just before deletion, after the wait and verification. Turn it off to skip this step. Either way, ChatGPT's sidebar may briefly show a deleted chat. You don't need to archive chats manually. Standalone chats stay on disk.
- `compact_opencode` shrinks OpenCode's database and removes undo files that no session uses.

## All the defaults

```toml
[cleanup]
retention_seconds = 2592000
guardian_review_seconds = 86400

[sources]
t3 = true
claude = true
codex = true
opencode = true
exclude_projects = []

[maintenance]
archive_finished_chats = true
compact_opencode = true
```

Codex sometimes asks a model whether a command may run, and keeps a log of each check. Codex calls these checks guardian reviews. `guardian_review_seconds` defaults to 86,400 seconds (one day). yapstash deletes the reviews without saving them. To try another wait for one run, use `--guardian-review-seconds`.

Both waits take a whole number from 1 to 4,294,967,295 seconds. If the file has a mistake or a setting that doesn't exist, yapstash stops before it saves or deletes anything.

## Where the files are

| What | Where |
|---|---|
| Programs | `yapstash` and `logtrim` in `/usr/bin` (package) or `~/.local/bin` (source) |
| Settings | `~/.config/yapstash/config.toml` |
| Saved chats and their word index | `~/.local/share/chats/chats.db` |

If you set `XDG_CONFIG_HOME` to a full path, the settings are in `$XDG_CONFIG_HOME/yapstash/config.toml` instead. Set it the same way for your daily run and your terminal, or they will use different settings.

## The config commands

| Command | What it does |
|---|---|
| `logtrim config show` | Shows the settings in use, with the defaults, and where the file is |
| `logtrim config edit` | Opens the file in the editor from `VISUAL` or `EDITOR`, or in `vi`. If your editor opens in its own window, add its wait option, as in `code --wait`. If your change isn't valid, the old file stays, and you get the path of your draft. |
| `logtrim config check` | Checks the file |
| `logtrim config init` | Writes a file with the defaults, unless you already have one |
