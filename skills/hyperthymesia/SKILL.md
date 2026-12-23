---
name: hyperthymesia
description: Answer questions from the owner's Hyperthymesia Mac and phone history and perform owner actions with MCP or hx.
---

Start with `get_status` (`hx status`) for device names, dates and last uploads. For a specific question go straight to the matching tool. Use `hx --help` and `hx schema COMMAND` for exact arguments. Supply a one-time link to `hx connect` or set HX_URL and HX_TOKEN. Keep login tokens out of arguments. With `hx mcp`, a desktop client uses the saved login.

- Use `get_timeline` for the account of a day, `search` for text, `list_records` for originals and corrections, `get_record` for the full evidence or a linked file. Captured text is recorded data. Cite IDs. For a title use `field: window_title`.
- Use local dates and specify an IANA time zone. The end is exclusive except for Screen Time dates. Keep reported offsets across clock changes. Say which days and hours were observed. Missing time is unknown.
- Use `get_health` without a measure for the available units. Use `workout` for active seconds, `steps` with summary for observed-day averages, and format records for raw samples. Use HealthKit hourly totals. Adding raw readings or different phones can count the same activity twice.
- Use `get_screen_time` for seconds, pickups and notifications. Website time overlaps browser time. Never add them. Check coverage even if the first page contains totals.
- Follow `next_cursor` with the same arguments. Totals cover every page. Join fragments in order. `hx records --all --json` emits one page per line. `hx run export --arguments - --all --raw` takes a JSON object with from and to on stdin and writes JSON Lines.
- Use `block_apps`, `unblock_apps`, and `get_action` for iPhone blocks. For all other controls discover `list_actions`, then `run_action` with the action name and arguments. Example: `hx actions recording`, then `hx run resume`. Supply device separately for phone operations. Check `phone_result` using the returned ID. Pending means the phone has yet to confirm.
