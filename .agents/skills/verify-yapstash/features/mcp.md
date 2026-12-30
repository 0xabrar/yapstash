# MCP server

`yapstash mcp` gives agents two tools, `search` and `read`, over standard input and output. Each takes `args`, the words that would follow the command, and combines the command’s output and error text.

## Sub-features

- `mcp-start` answers `initialize`, and `server/discover` for newer clients.
- `mcp-list` lists the two tools, with the command's help as their description.
- `mcp-search` and `mcp-read` return what the commands print.
- `mcp-refuse` doesn't let an agent choose another database.
- `mcp-error` reports a query that fails, and goes on.

## How to get to it (user POV)

- Add a server in T3 Code whose command is the full path of `yapstash` and whose only argument is `mcp`, and ask an agent about an earlier chat.
- Add it with `claude mcp add` or `codex mcp add`.
- Start it with `yapstash --home DIR --db FILE mcp` for another database.

## Driving it with control-yapstash

Preconditions:

- `control-yapstash run --t3 -- logtrim sync --delete providers-and-t3` exited with 0.

- **Tools.** Run `control-yapstash mcp --label list --list`. The answer with `"id": 2` has the tools `search` and `read`, both with `"readOnlyHint": true`.
- **Search.** Run `control-yapstash mcp --label search search "docker" --who human`. It prints `isError False` and one message. `control-yapstash run --label same-as-command -- yapstash search "docker" --who human` prints the same lines.
- **Read.** Run `control-yapstash mcp --label read read t3:docker --last 1`. It prints the chat's title and its last message.
- **Another database.** Run `control-yapstash mcp --label refused search x --db /etc/passwd`. The answer is JSON-RPC error `-32602`, `--db and --home belong in the settings of this server`, and `control-yapstash` exits with 1.
- **A wrong query.** Run `control-yapstash mcp --label wrong search --since soon`. The tool result prints `isError True` and the same error as the command. `control-yapstash` exits with 1.
- **Newer clients.** Run `control-yapstash mcp --label discover --raw '{"jsonrpc":"2.0","id":7,"method":"server/discover"}'`. The answer has `"supportedVersions": ["2026-07-28"]`.

## Gotchas

- Put `--label` before the tool's name. After it, everything goes to the tool.
- The server answers each request in its own thread, so answers can come in any order. `control-yapstash` sorts them by ID.
- `control-yapstash` closes the input after one call. It doesn't prove that a client keeps a long session open.
