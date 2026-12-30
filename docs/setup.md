# Set up yapstash by hand

The [message in the README](../README.md#set-up-yapstash) has your agent do all of this for you, including the daily run through a T3 Code automation. Follow this page to do the setup yourself. If you only want the commands, stop after the first section.

## Install

Already have an installation? Follow the [update steps](agent-install.md#update-yapstash) to preserve your cleanup settings.

You need Linux, [Rust](https://rustup.rs), and a C compiler.

```sh
git clone https://github.com/0xabrar/yapstash
cd yapstash
cargo install --locked --root "$HOME/.local" --path crates/yapstash
cargo install --locked --root "$HOME/.local" --path crates/logtrim
```

Cargo puts both programs in `~/.local/bin`. If your shell can't find them, add this line to your shell's startup file, such as `~/.bashrc` or `~/.zshrc`, and open a new terminal:

```sh
export PATH="$HOME/.local/bin:$PATH"
```

If Cargo says that a program `already exists in destination`, look at what is there first. Don't add `--force`, because it replaces that file.

Save your chats, which can take several minutes the first time:

```sh
logtrim sync
```

## Let your agents search

Choose the MCP server, the skill, or both. They search the same chats.

### MCP server

Paste this into T3 Code. It adds the server for all your agents there:

```text
Add an MCP server named yapstash to T3 Code. Its command is the full path of
`~/.local/bin/yapstash`, and its only argument is `mcp`.
```

To use the server in Claude Code or Codex outside T3 Code, run one of these:

```sh
claude mcp add --scope user yapstash -- ~/.local/bin/yapstash mcp
codex mcp add yapstash -- ~/.local/bin/yapstash mcp
```

### Skill

```sh
mkdir -p ~/.agents/skills ~/.claude/skills
cp -r .agents/skills/yapstash ~/.agents/skills/
ln -s ~/.agents/skills/yapstash ~/.claude/skills/
```

With the skill, agents run `yapstash` as a command. Codex runs commands in a sandbox, so it also needs [a rule that allows it](agent-install.md#if-an-agent-runs-commands-in-a-sandbox).

## Run yapstash every day

To save your chats every day, create a daily automation in T3 Code with this prompt:

```text
Run `nice -n 19 ~/.local/bin/logtrim sync` and report what it printed in a few lines. Change nothing else.
```

To schedule the daily run without T3 Code, use [a systemd timer](agent-install.md#with-systemd).

## Turn on deletion

Until you turn on deletion, yapstash only saves, and your disk doesn't get any space back. See what would be deleted first:

```sh
logtrim sync --report
```

**You can't undo a deletion.** Only T3 Code supplies the saved messages. Any words recorded only by the provider disappear with its log. Check [what always stays](how-it-works.md#what-yapstash-never-deletes) first. To keep T3 Code threads, use `logtrim sync --delete providers` in your automation. If you also want to delete T3 Code threads, preview that choice with `logtrim sync --report --delete providers-and-t3`. Remove `--report` to use it in the automation.
