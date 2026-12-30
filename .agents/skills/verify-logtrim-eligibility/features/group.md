# Wait for the whole group

A parent cannot take an active or recently finished delegate with it. Clearing a temporary hold can release a group whose wait already passed.

## Sub-features

- `family` waits for the last delegate.
- `activity` restarts the wait after a later T3 message.
- `provider` checks late activity recorded only by Claude.
- `holds` checks each temporary reason separately.

## How to get to it (user POV)

Finish a T3 thread and its delegates at different times, add a message, pin or snooze a chat, associate an open pull request, schedule work or run a task. Use `logtrim sync --report --delete providers-and-t3 --stays` and `logtrim sync --delete providers-and-t3`.

## Driving it with check

Preconditions: Both delegates are attached to the Docker thread. No outside owner or unreadable log blocks the group.

- **Later delegate.** Run `.agents/skills/verify-logtrim-eligibility/check family`. The Codex delegate finishes six days later. The group stays at day seven and until day thirteen.
- **Later activity.** Run `.agents/skills/verify-logtrim-eligibility/check activity`. The parent has a new message after its original deadline. Expect seven full days from that message.
- **Provider activity.** Run `.agents/skills/verify-logtrim-eligibility/check provider`. A new Claude message holds the Docker group until exactly seven days after that message. After deletion the T3 messages are searchable and Providerledger returns zero matches.
- **Temporary holds.** Run `.agents/skills/verify-logtrim-eligibility/check holds`. At the deadline, check T3 and Codex pins, a snooze, a pull request with open or unknown status, an open Codex session, a schedule and a running task in turn. Each protects the whole group for the stated reason. The same deadline releases the group once all clear.

## Gotchas

Look for the reason against the Docker group. The unrelated open Wallpaper chat can produce its own reason. A delegate needs its own finish even though T3 removes it with the parent.

LogTrim treats a snooze timestamp that T3 has yet to clear as a hold even after that time passes. The open-session case uses an invented Codex writer lock. It does not test Claude process detection.
