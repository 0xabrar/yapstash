# Archive integrity verification map

Run the [skill](../SKILL.md) from the repository root. With no case name the runner checks every row.

| User question | Cases |
|---|---|
| [Which T3 messages survive edits, interruptions and rewinds?](t3.md) | `control`, `prune`, `backup`, `message`, `visibility` |
| [What happens when a provider log changes?](providers.md) | `claude`, `codex`, `opencode` |
| [Will repeated prompts survive a provider switch?](copies.md) | `paired` |
| [Can a crash lose a committed save?](recovery.md) | `crash`, `model` |

Read the transcript for each failure. A partial query or a failed doctor cannot establish preservation. Each CLI case starts fresh and records inventories before and after.
