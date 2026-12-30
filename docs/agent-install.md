# Set up yapstash for someone

This guide is for the agent that does the setup. "The user" is the person who asked you for it. Follow the steps in order.

When a step says to ask the user, use your question tool, so that the user can pick an answer:

| You are | Ask with |
|---|---|
| Claude | `AskUserQuestion` |
| Codex | `request_user_input` |
| Another agent, or you don't have that tool | A message that ends with the question. Then stop and wait. |

Obey these rules in every step:

- Don't use `sudo`. If a step needs it, tell the user what to run and why, and let the user run it.
- Don't run either deletion mode until the user has seen the report in step 5 and said yes to deletion. Nobody can undo a deletion.
- Don't print the content of any chat. Report only counts.
- Change only what the plan in step 1 lists.

## 1. Show the user a plan

Run these checks. They change nothing.

| Check for | How |
|---|---|
| Linux | `uname -s` prints `Linux`. If it prints anything else, stop. yapstash runs only on Linux. |
| Linux package | Check `uname -m`, `/etc/os-release` and [available packages](setup.md#linux-package). |
| T3 Code | `~/.t3/userdata/statev2.sqlite` exists |
| Claude Code | `~/.claude/projects` exists |
| Codex | `~/.codex/sessions` exists |
| OpenCode | `~/.local/share/opencode/opencode.db` exists |
| Installed commands | `type -a yapstash logtrim` and each program's `--version` |
| An earlier setup | Check for `~/.local/share/chats/chats.db`, settings, an MCP registration or a daily job. |

If T3 Code is missing, explain that the archive needs T3 Code threads and stop.

For an existing setup, keep the settings, search method, schedule, and deletion choice. Show the user the [update plan](#update-yapstash) and wait for approval. Follow that plan instead of repeating setup.

For a new setup, reuse an installed pair of matching versions. If one command is missing, versions differ or multiple installs compete, show the paths and ask how to resolve it first.

If neither command is installed, ask **“How would you like to install yapstash?”** and wait for the answer before showing the plan.

- **Install a prebuilt Linux package system-wide.** You run one administrator command. Both programs go in `/usr/bin`. No compiler needed.
- **Build from source.** The agent builds both programs in your account and installs them in `~/.local/bin`. This needs Git, Rust, a C compiler and about 1 GB of free space.

Name the matching package and version in the question. If it's a pre-release, label it **pre-release**. If no package matches the system, explain why and ask whether to build from source. Never switch methods without asking.

For a source build, check `git`, `cargo`, `cc` and free space with `df -h ~`. Include any missing tools in the plan.

Tell the user:

- which apps you found
- which install you will use and where the two commands will live
- that `logtrim` will save the user's chats in `~/.local/share/chats/chats.db`, which isn't encrypted
- where you would add the MCP server and the skill
- how you will schedule the daily run
- that you will delete nothing

Then ask the user two questions, and wait for the answers:

1. How should your agents search your chats?
   - **MCP server (recommended).** In T3 Code, you add it once and every agent has it. It needs no sandbox rule.
   - **Skill.** Agents run the `yapstash` command. Codex needs a rule that allows it.
   - **Both.**
2. Is the plan OK?

## 2. Install the programs

For a first setup with both commands already installed, skip to [Check the commands](#check-the-commands).

**Package.** Download the matching package and `SHA256SUMS` from the same release. [Check the file](setup.md#linux-package) and stop if verification fails. Give the user the install command with the file's absolute path and wait for them to run it. Then [check the commands](#check-the-commands).

### Build from source

If Rust is missing, ask the user before you install it from [rustup.rs](https://rustup.rs).

Clone the repository to `~/yapstash`, or to another folder that the user prefers. Then build and install both programs:

```sh
git clone https://github.com/0xabrar/yapstash ~/yapstash
cd ~/yapstash
cargo install --locked --root "$HOME/.local" --path crates/yapstash
cargo install --locked --root "$HOME/.local" --path crates/logtrim
cargo clean
```

If Cargo says that a program `already exists in destination`, something else put it there. Don't add `--force`, because it replaces that file. Show the user what it is with `ls -l`, and ask what to do.

### Check the commands

In a new shell, check `command -v yapstash`, `command -v logtrim`, `yapstash --version` and `logtrim --version`. Verify both resolve to the selected install and versions match before continuing. Use those full paths for the MCP server, sandbox rule and daily run. For a source build missing from PATH, ask before adding this line to the shell's startup file.

```sh
export PATH="$HOME/.local/bin:$PATH"
```

## 3. Save the chats and connect the agents

Explain that the archive saves only what T3 Code recorded. Deleting the logs loses any provider-only messages. Before the first sync, ask the user which providers to include. yapstash supports Claude Code, Codex, and OpenCode. Recommend all of them, and say which ones you found in step 1. Turn off a provider only if the user says no to it. If you just didn't find it, leave it on, so that future T3 Code threads using it are included. Also ask whether to leave out any projects.

If the user wants everything, change nothing, because that's the default. Otherwise, follow [the settings guide](configuration.md#choose-which-providers-and-projects-to-include), and then run `logtrim config check`.

Save the selected chats once:

```sh
logtrim sync
```

The first run can take several minutes. At the end, `logtrim` prints how many chats and originals it tracks and how many T3 entries await cleanup. A line that starts with `Not saved:` names a chat that `logtrim` couldn't read or save, and gives the reason. Tell the user about these lines, and go on.

Then add what the user chose in step 1.

### MCP server

The server's command is the full path of `yapstash`, such as `/home/NAME/.local/bin/yapstash`. Its only argument is `mcp`. Add it in each place where the user runs agents:

| Where | How |
|---|---|
| T3 Code | Call the tool `t3_mcp_server_update` with the name `yapstash` and the server `{"command": "FULL_PATH", "args": ["mcp"]}` |
| Claude Code outside T3 Code | `claude mcp add --scope user yapstash -- FULL_PATH mcp` |
| Codex outside T3 Code | `codex mcp add yapstash -- FULL_PATH mcp` |

If there is already a server named `yapstash`, ask the user before you replace it.

### Skill

Set `skill` to `/usr/share/yapstash/skill` for packages or the full path to `.agents/skills/yapstash` in the source checkout for Cargo. If the checkout is missing, use the source archive for the installed version. Add the skill to each app's folder:

| App | Folder |
|---|---|
| Codex, alone or in T3 Code | `~/.agents/skills/yapstash` |
| Claude Code, alone or in T3 Code | `~/.claude/skills/yapstash` |

If either folder already exists, compare it with the new skill, and ask the user before you replace it.

- For Codex, copy the contents into the named folder. For Claude Code alone, use `~/.claude/skills/yapstash` as the destination instead.

  ```sh
  mkdir -p ~/.agents/skills/yapstash
  cp -r "${skill:?Set the skill path first}/." ~/.agents/skills/yapstash/
  ```

- If the user has both apps, link Claude Code to the Codex copy once. Keep a correct existing link. If the destination already exists, check it with the user before changing it.

  ```sh
  mkdir -p ~/.claude/skills
  ln -sT ~/.agents/skills/yapstash ~/.claude/skills/yapstash
  ```

### If an agent runs commands in a sandbox

Only the skill needs this. The sandbox must let the agent do three things:

- run `yapstash`
- read `~/.local/share/chats`
- open a local Unix socket

For Codex, add a rule in `~/.codex/rules/`. The rule allows the full path from step 2, such as `/usr/bin/yapstash`, followed by `search` or `read`. Show the user the rule before you add it.

## 4. Schedule a daily run

Schedule `logtrim sync` without `--delete`, so that it only saves. The examples below use the package path. For Cargo, substitute the full path to `logtrim` from step 2. Choose one of these ways.

### With T3 Code

Create a daily automation with this prompt. T3 Code must be open at the scheduled time.

```text
Run `nice -n 19 /usr/bin/logtrim sync` and report what it printed in a few lines. Change nothing else.
```

### With systemd

If the user doesn't want to use a T3 Code automation, create these two files:

```ini
# ~/.config/systemd/user/logtrim.service
[Service]
Type=oneshot
Nice=19
ExecStart=/usr/bin/logtrim sync
```

```ini
# ~/.config/systemd/user/logtrim.timer
[Timer]
OnCalendar=daily
Persistent=true

[Install]
WantedBy=timers.target
```

Then start the timer:

```sh
systemctl --user daemon-reload
systemctl --user enable --now logtrim.timer
```

If the computer misses a day, the next run saves what is still in T3 Code. `logtrim` exits with status 1 when it couldn't read a chat, even though it saved all the others.

## 5. Offer deletion separately

Do this step only after every earlier step works.

1. Run `logtrim config show` and explain both waits. Finished chats default to 2,592,000 seconds (30 days) and guardian reviews to 86,400 seconds (one day). In a guardian review, Codex asks a model whether a command may run.
2. Ask the user how long to keep the original logs. Convert the answer to whole seconds. To preview another wait, run `logtrim sync --report --retention-seconds N`.
3. If the user chooses another wait, [change the setting](configuration.md#change-how-long-yapstash-waits-before-deleting).
4. If the user's terminal sets `XDG_CONFIG_HOME`, set it to the same value for the daily run.
5. Show what `logtrim` would delete with the final settings:

   ```sh
   logtrim sync --report
   ```

6. Tell the user how many provider sessions `logtrim` would delete and how much space that frees.

Then explain what deletion does. Leave out anything that the user's settings turn off:

- `logtrim` deletes eligible provider sessions 30 days after the user settles or archives the thread in T3 Code, or after the wait they chose. If T3 Code settles the thread by itself, the wait starts on that day.
- With `--delete providers`, the user can still read and search the thread in T3 Code. Continuing the conversation may require a fresh provider session. Anything recorded only in a provider log disappears with it.
- With `--delete providers-and-t3`, the user can search the saved messages with `yapstash` but can't reopen the thread. The archive omits tool calls, output, images, and reasoning.
- `logtrim` archives matching Claude and Codex chats after the wait, once it has verified session ownership and the saved T3 Code messages. Cleanup can finish with ChatGPT closed. A deleted entry may stay in its sidebar until the app refreshes.
- Standalone chats, including archived app chats and `codex exec` runs, stay on disk and out of search. [Imported sessions](how-it-works.md#chats-outside-t3-code) follow the T3 Code rules.
- `logtrim` deletes Codex's guardian reviews after their own wait, and never saves them.
- `logtrim` removes OpenCode's undo files for projects that have no sessions left.

Offer `--delete providers` for daily cleanup. If the user wants to remove T3 Code threads too, show `logtrim sync --report --delete providers-and-t3` and confirm that choice. If the user says no, leave the daily run as it is.

If the user says yes:

1. For combined cleanup, make sure that T3 Code is running. `logtrim` can't delete T3 Code threads while it is closed.
2. Suggest a small first run. It processes at most five chat groups and skips OpenCode compaction. It archives only the selected eligible chats. It also deletes old guardian reviews.

   ```sh
   logtrim sync --delete providers --at-most 5
   ```

3. Use the approved mode for both the first run and the daily command. Replace `providers` with `providers-and-t3` only for combined cleanup.
4. Make sure that the daily run can find `t3`, `codex`, and `opencode`. A systemd timer often has a shorter `PATH` than a shell. If it does, set `LOGTRIM_T3`, `LOGTRIM_CODEX`, and `LOGTRIM_OPENCODE` to the full path of each program. If a program was installed with npm, also add the folder that contains `node` to the timer's `PATH`.

## 6. Check the setup with a search

Search the titles, and then search for a word that the user remembers:

```sh
yapstash search --titles --limit 5 the
yapstash search "a word the user remembers"
```

`yapstash` leaves out every thread that is still in T3 Code, because T3 Code's own search finds those. Right after the setup that can be most of the user's threads, so explain this if a search finds little. When `logtrim` deletes a thread from T3 Code, `yapstash` starts to show it.

Then ask the user to start a new chat with their agent and to ask about earlier work. The agent should use the `yapstash` MCP server or skill.

Finish by telling the user:

- what you installed, and whether agents use the MCP server, the skill, or both
- where the saved chats are
- when the daily run starts
- whether deletion is on

## Update yapstash

1. Pause the daily run. Before replacing either program, run `logtrim config show` and record the settings path, exclusions and retention periods.
2. Keep the same installation method. For packages, follow the [package instructions](#2-install-the-programs) for the new release, including verification. For source, run `git pull` in the checkout or clone it if missing, then repeat the [build](#build-from-source) starting at the first `cargo install` command.
3. [Check both commands](#check-the-commands) and confirm the daily job uses the updated path.
4. Run `logtrim config show` again. If the settings path changed, copy the previous file to the new path without overwriting an existing file. The default is `~/.config/yapstash/config.toml`. Run `logtrim config show` to verify the exclusions and retention periods match. Without a settings file, cleanup uses the default waits and excludes no projects.
5. Check the MCP server and sandbox rule paths. If the user installed the [skill](#skill), compare the copy with the updated one and ask before replacing it. Replace any bare `--delete` with the approved mode. If the choice is unclear, ask before resuming deletion. Verify a saved search and preview the updated command with `--report` before resuming the daily run.
6. If the search program changed names, Cargo may have kept the previous binary. Once the new setup works, remove obsolete server registrations, skills, rules and the old binary as agreed in the update plan. Keep the archive and any settings backups.

If `logtrim` says that an older version made the database, it changes nothing. Keep `~/.local/share/chats`, because it can have the only copy of a chat, and ask the user what to do.

## Remove yapstash

1. Turn off the daily run.
2. For packages, have the user remove `yapstash` with the same package manager. For source, run `cargo uninstall --root "$HOME/.local" yapstash logtrim`.
3. Remove the `yapstash` MCP server, the `yapstash` skill folders, and any sandbox rule for `yapstash`, wherever you added them.

Keep `~/.local/share/chats` unless the user asks you to delete it. It has the only copy of every chat whose originals `logtrim` deleted.
