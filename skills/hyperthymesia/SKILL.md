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
- Use `block_apps`, `unblock_apps`, and `get_action` for iPhone blocks. For remaining owner actions discover `list_actions`, then `run_action` with the action name and arguments. Example: `hx actions recording`, then `hx run resume`. Supply device separately for phone operations. Check `phone_result` using the returned ID. Pending means the phone has yet to confirm.

Use `set_screen_time` (`hx control`) for independent rules. Get current rule IDs, phone receipts and app settings with `get_action` (`hx action`). A configured schedule can be inactive right now. Apple may lack the token for a category, app or site. Describe only what the phone reports.

```sh
hx control '{"categories":["Social"]}'
hx control '{"domains":["reddit.com"]}'
hx control '{"hide":["com.zhiliaoapp.musically"]}' --schedule '{"start":"23:00","end":"07:00","repeats":true}'
hx control '{"shieldApps":["com.google.ios.youtube"]}' --threshold '{"minutes":30,"apps":["com.google.ios.youtube"],"includesPastActivity":true}'
hx control --remove 12
hx control --clear
```

For tonight only, specify dated local start and end as YYYY-MM-DDTHH:mm and repeats false. Use `hx schema control` for all settings.

Use `write_health` (`hx write-health`) with a unique request_id per intended entry. Reuse the ID for a retry, even if the response was lost. Use ISO 8601 times with offsets, HealthKit units and Apple enum numbers. Follow change_id with `hx action ID` for the saved UUID. Only a phone receipt confirms a write.

```sh
hx write-health '{"type":"DietaryWater","value":500,"unit":"mL"}' --request-id "$(uuidgen)"
hx write-health '{"type":"DietaryWater","delete_uuid":"SAVED-UUID"}' --request-id "$(uuidgen)"
```

WorkoutRoute takes workout_uuid and points with latitude, longitude, at and optional altitude, horizontalAccuracy, verticalAccuracy. HeartbeatSeries takes start and beats with seconds since start and optional gap. Quantities can use start, unit and a series of points with at, optional end and value. Use ISO 8601 timestamps. A series may produce multiple samples. Delete each returned UUID with the original type.
