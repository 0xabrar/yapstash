# Find both identical messages after switching providers

Two identical prompts in T3 stay distinct, even when another log repeats them.

## Sub-features

Check earlier and current provider links, duplicate prompts and provider-only replies.

## How to get to it (user POV)

Repeat a prompt in a Claude-backed T3 chat. Switch to Codex. After cleanup, search for the prompt and reply.

## Driving it with check

Preconditions: The controller supplies both provider sessions and a private T3 stand-in.

Run `.agents/skills/verify-archive-integrity/check paired`. The two prompts and the new reply stay hidden while the thread is live. Inspect the inventory, the scoped request for `t3:ledger` and the resulting inventory. Both provider originals must disappear and T3 must record deletion. After cleanup and again after sync, require two readable Repeatledger references and one Switchedledger reply. The provider-only answer containing 443 stays out of both searches.

## Gotchas

Ranked search counts chats, so the two prompts produce one ranked hit. Exact search counts messages. Only the controller may run this deletion.
