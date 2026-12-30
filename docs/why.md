# Why we built yapstash

A lot of what you work out with an agent never gets committed: the research, the options you turned down, the ideas you saved for later. Your chats are the only place you'll find any of that, so you want to keep them.

But the logs around those chats fill up your disk. Most of what's in them is bloat you'll never look at again: the full output of every command, a copy of every file the agent read, and every screenshot it took. yapstash drops all of that. It keeps the conversation T3 Code recorded, including messages between agents.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="images/a-month-of-logs-dark.svg">
    <img src="images/a-month-of-logs-light.svg" width="100%" alt="A heavy month of agent logs is 100 GB. The same chats in yapstash take about 400 MB.">
  </picture>
</p>

Your agents can search the saved messages once the thread leaves T3 Code. Messages that only the provider recorded are lost if its log is deleted.

## Why not use a normal memory platform?

Memory platforms like Mem0 use a paid AI model to read each of your chats and write short notes about it. When your agent needs something from an old chat, it searches those notes. The model wrote them without knowing what you'd ask later, so they often leave out the part you need.

For example, say you compared three search libraries last month and picked one. The notes say which one you picked, but not what was wrong with the other two. yapstash saves the T3 Code messages locally without using an AI model, so your agent can still find what you said about all three.

[The bitter lesson for agent memory](https://hatchery.build/blog/the-bitter-lesson-for-agent-memory) compares both approaches on 600 tasks. The agent that searched full chats got more tasks right than any of the memory platforms, and it cost less to run:

| What the agent used | Tasks it got right | Total cost |
|---|---|---|
| **Search over full chats** | **85.7%** | **$4.73** |
| Graphon | 84.0% | $11.84 |
| Supermemory | 83.0% | $71.18 |
| Mem0 | 70.7% | $96.21 |
| Hindsight | 69.5% | $84.65 |
| Honcho | 68.5% | $142.85 |

The 85.7% is from GPT-5.6 Luna. The same search with GPT-6.1 Sol got 93.8%, so switching to a better model gets you better answers from chats you've already saved.
