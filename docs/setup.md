# Set up yapstash by hand

The [message in the README](../README.md#set-up-yapstash) has your agent do all of this for you, including the daily run through a T3 Code automation. Follow this page to do the setup yourself. If you only want the commands, stop after the first section.

## Install

Already saving chats? Follow the [update steps](agent-install.md#update-yapstash) to preserve your cleanup settings. If you just installed both commands, skip to [Save your chats](#save-your-chats).

Choose one way to install both commands. Neither starts a service or changes your chats.

### Linux package

On x86-64 Linux, download your distribution's package and `SHA256SUMS` from the same [GitHub release](https://github.com/0xabrar/yapstash/releases) into an empty folder. Check the download there before installing it.

```sh
sha256sum --strict --ignore-missing -c SHA256SUMS
```

Continue only if the command succeeds and prints `OK` for the exact filename you downloaded. Use that filename in the matching command below.

```sh
sudo apt install ./yapstash_0.1.0-1_amd64.deb          # Debian or Ubuntu
sudo dnf install ./yapstash-0.1.0-1.x86_64.rpm         # Fedora
sudo pacman -U ./yapstash-0.1.0-1-x86_64.pkg.tar.zst # Arch
```

The package installs both commands system-wide in `/usr/bin`. It doesn't add an update repository. For a new install, [save your chats](#save-your-chats) as your regular user. For a new version, follow the [update steps](agent-install.md#update-yapstash).

### Build from source

You need Linux, Git, [Rust](https://rustup.rs), and a C compiler.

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

### Save your chats

Check that both commands point to the installation you chose. The first sync can take several minutes.

```sh
command -v yapstash
command -v logtrim
logtrim sync
```

## Let your agents search

Choose the MCP server, the skill, or both. They search the same chats.

### MCP server

Paste this into T3 Code. It adds the server for all your agents there:

```text
Add an MCP server named yapstash to T3 Code. Use the full path from
`command -v yapstash` as its command and `mcp` as its only argument.
```

To use the server in Claude Code or Codex outside T3 Code, run one of these:

```sh
claude mcp add --scope user yapstash -- "$(command -v yapstash)" mcp
codex mcp add yapstash -- "$(command -v yapstash)" mcp
```

### Skill

If you already have the skill, check it before replacing it. For a package install, run `skill=/usr/share/yapstash/skill`. For a source build, run `skill="$PWD/.agents/skills/yapstash"` from the cloned repository. Then run:

```sh
mkdir -p ~/.agents/skills/yapstash
cp -r "${skill:?Set the skill path first}/." ~/.agents/skills/yapstash/
mkdir -p ~/.claude/skills
ln -sT ~/.agents/skills/yapstash ~/.claude/skills/yapstash
```

The last two lines are for Claude Code. Skip them if the link already exists. With the skill, agents run `yapstash` as a command. Codex runs commands in a sandbox, so it also needs [a rule that allows it](agent-install.md#if-an-agent-runs-commands-in-a-sandbox).

## Run yapstash every day

To save your chats every day, create a daily automation in T3 Code with this prompt. For a source build, replace `/usr/bin/logtrim` with the full path from `command -v logtrim`.

```text
Run `nice -n 19 /usr/bin/logtrim sync` and report what it printed in a few lines. Change nothing else.
```

To schedule the daily run without T3 Code, use [a systemd timer](agent-install.md#with-systemd).

## Turn on deletion

Until you turn on deletion, yapstash only saves, and your disk doesn't get any space back. See what would be deleted first:

```sh
logtrim sync --report
```

**You can't undo a deletion.** Only T3 Code supplies the saved messages. Any words recorded only by the provider disappear with its log. Check [what always stays](how-it-works.md#what-yapstash-never-deletes) first. To keep T3 Code threads, use `logtrim sync --delete providers` in your automation. If you also want to delete T3 Code threads, preview that choice with `logtrim sync --report --delete providers-and-t3`. Remove `--report` to use it in the automation.
