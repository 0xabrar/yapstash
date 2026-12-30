# Settings

`logtrim config` shows, creates, edits and checks one settings file. It sets how long to wait before deleting, and which providers and projects to leave out. A file with a mistake stops `logtrim` before it saves or deletes anything.

## Sub-features

- `config-show` prints the settings in use, and whether there is a file.
- `config-init` writes a file with the defaults, and never replaces one.
- `config-edit` opens an editor, and keeps the old file if the edit isn't valid.
- `config-check` says whether the file is valid.
- `config-wait` changes what is due.
- `config-exclude` leaves out a project or a provider.

## How to get to it (user POV)

- Run `logtrim config show`, `init`, `edit` or `check`.
- Edit `~/.config/yapstash/config.toml`, or the same file under `$XDG_CONFIG_HOME`.
- Override the two waits for one `sync --report --delete providers-and-t3` or `sync --delete providers-and-t3` with `--retention-seconds` and `--guardian-review-seconds`.

## Driving it with control-yapstash

Preconditions:

- `control-yapstash run -- logtrim sync` exited with 0. There is no settings file yet.

- **Defaults.** Run `control-yapstash run --label show -- logtrim config show`. It says `absent, using defaults`, `retention_seconds = 2592000` and `guardian_review_seconds = 86400`. Under `[maintenance]`, both `archive_finished_chats` and `compact_opencode` are true.
- **Create.** Run `control-yapstash run --label init -- logtrim config init`. It prints `Saved` and the path. The same command again fails with `already exists`.
- **Edit.** Run `control-yapstash run --label edit --env "VISUAL=sed -i 's/retention_seconds = 2592000/retention_seconds = 3888000/'" -- logtrim config edit`. It prints `Saved`.
- **The wait counts.** Run `control-yapstash run --label wait-45 -- logtrim sync --report --delete providers-and-t3`. The first line includes `finished chats 3888000`. No chats are due. The Docker group is 40 days old.
- **Separate waits.** Run `control-yapstash run --label override -- logtrim sync --report --delete providers-and-t3 --retention-seconds 7 --guardian-review-seconds 3`. Expect `finished chats 7, Codex guardian reviews 3` and 3 chats due. Standalone chats stay for either wait. This checks the override. There are no guardian reviews in the fixture.
- **A wrong edit.** Run `control-yapstash run --label bad-edit --env "VISUAL=sed -i 's/retention_seconds/typo/'" -- logtrim config edit`. It says `invalid edit, settings unchanged` and where the draft is, with exit code 1. `control-yapstash run --label unchanged -- logtrim config show` still has `retention_seconds = 3888000`.
- **Leave out a project.** Run `control-yapstash run --label exclude --env "VISUAL=sed -i 's/exclude_projects = ./exclude_projects = [\"Homelab\"/'" -- logtrim config edit`, then `control-yapstash run --label excluded -- logtrim sync --report --delete providers-and-t3`. The Docker thread is no longer listed, and `3` chats stay as `excluded by configuration`.
- **A broken file.** Run `control-yapstash settings 'delete = true'`, then `control-yapstash run --label check -- logtrim config check` and `control-yapstash run --label broken --t3 -- logtrim sync --delete providers-and-t3`. Both fail with `invalid`, the path of the file and `unknown field`, with exit code 1. `control-yapstash originals --label still-there` shows that nothing went.

This one needs a new run, without a `logtrim sync` first:

- **Left out from the start.** Run `control-yapstash settings 'sources.exclude_projects = ["Homelab"]'`, then `control-yapstash run --label excluded-save -- logtrim sync`. It prints `Tracking 6 chats across 7 originals`.

## Gotchas

- `config edit` needs an editor that works without a terminal. `sed -i` does.
- An empty settings file is valid, and means the defaults.
- Excluding something later doesn't remove what is already saved. That is why the last recipe starts from a new run.
- Excluding any project also turns off OpenCode's cleanup and the cleanup of guardian reviews.
- Only an absolute `XDG_CONFIG_HOME` selects another settings directory. With `sync --home`, LogTrim ignores it unless that home is also `HOME`.
