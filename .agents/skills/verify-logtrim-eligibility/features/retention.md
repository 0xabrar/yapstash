# Change the wait

A longer wait protects already settled chats. A command-line override lasts for one command.

## Sub-features

- `retention` checks the 30-day default and a new 45-day setting.
- `override` checks a ten-second override and the return to the configured 1,800 seconds.

## How to get to it (user POV)

Set `retention_seconds` under `[cleanup]` with `logtrim config edit`. Use `logtrim sync --report --delete providers-and-t3 --stays` to preview and `logtrim sync --delete providers-and-t3` to apply. Use `--retention-seconds` with either command. It requires a positive whole number and cannot be used with a save alone.

## Driving it with check

Preconditions: The three Docker chats start settled. No other chat qualifies.

- **Extend the wait.** Run `.agents/skills/verify-logtrim-eligibility/check retention`. The group stays just before day 30, at day 30 after the change and one millisecond before day 45. All three go at day 45.
- **Override once.** Run `.agents/skills/verify-logtrim-eligibility/check override`. At 9.999 seconds even the override holds. At 10 seconds the saved setting still holds. Passing `--retention-seconds 10` again releases all three.

## Gotchas

The runner supplies settings only in its temporary home. For the interactive editor and validation errors use [Settings](../../verify-yapstash/features/settings.md). Check the printed effective seconds on both commands.
