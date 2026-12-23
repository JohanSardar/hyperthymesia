# Hyperthymesia owner operations

## Rules this adds

- The owner asked for the same actions after one agent login. The app handlers still enforce their existing input formats. No additional confirmation is required.
- Phone operations are queued until the paired app checks in. An offline phone cannot acknowledge a change. T3 asks for the real effect to be verified.
- An agent connection link can be redeemed once, per the one-time login in section 5 of the agent access design. The resulting login lasts until revoked.
- Paged replies label recorded data and return a continuation when they would exceed the client budget, per T3. Continuing an action reads its saved result without repeating the action.

## Inventory

Use `list_actions` to see the live catalog. Pass `name` and `arguments` to `run_action`. For a phone operation, put the device name in `device` alongside `name`. Follow the returned ID with `phone_result`. A receipt for a refresh describes sensor refresh and pending delivery. For sync completion check last upload in `get_status`. A place request can still be locating. Check `phone_places` for the final result.

| Action | Where to check | Inputs and effect |
| --- | --- | --- |
| `recording` | `/v1/recording` | Recording state, pause and exclusions |
| `pause` | `/v1/recording/pause` | Pause Mac capture. until is an RFC3339 instant |
| `resume` | `/v1/recording/pause` | Resume recording now |
| `never_record` | `/v1/recording/never-record` | Replace recording exclusions with apps [{bundle_id,name}] and sites [host] |
| `settings` | `/v1/settings` | Read every preference, storage and logins |
| `update_settings` | `/v1/settings` | Set any preference. Pass changed settings as fields. Read settings for current keys, including nested objects. retention and shortcuts replace their whole maps |
| `models` | `/v1/models` | Available models. Optional provider |
| `check_model` | `/v1/model/check` | Check the current configured model |
| `set_gateway_key` | `/v1/settings/gateway-key` | Save gateway key in key |
| `remove_gateway_key` | `/v1/settings/gateway-key` | Remove the gateway key |
| `providers` | `/v1/providers` | Available sign-ins |
| `signin` | `/v1/providers/{id}/signin` | Start provider sign-in for id |
| `signin_status` | `/v1/providers/{id}/signin` | Read sign-in progress for id |
| `signin_cancel` | `/v1/providers/{id}/signin` | Cancel sign-in for id |
| `runs` | `/v1/runs` | Run history. Optional before, pass_before, pull_before and limit |
| `agent_runs` | `/v1/agent-runs` | List write-up runs with optional before |
| `run_detail` | `/v1/agent-runs/{id}` | Read write-up run id |
| `rerun` | `/v1/agent-runs/{id}/rerun` | Queue a pass id again using the configured model. As in Runs, unchanged inputs and model settings can produce skipped. Check agent_runs for the outcome |
| `devices` | `/v1/devices` | List devices, labels and merges |
| `rename` | `/v1/devices/{id}` | Set device id to name, null resets |
| `merge` | `/v1/devices/merge` | Merge devices array into device ID in into |
| `unmerge` | `/v1/devices/{id}/unmerge` | Undo merge of device id |
| `pair_mac` | `/v1/devices/pair` | Pair a Mac by name and optional reach (local or remote) |
| `storage` | `/v1/storage` | Inspect storage, retention and disk usage |
| `clean_up` | `/v1/storage/clean-up` | Run retention cleanup |
| `backups` | `/v1/backups` | List backups and restore state |
| `backup` | `/v1/backups` | Back up this home |
| `delete_backup` | `/v1/backups/{id}` | Delete named backup id |
| `restore` | `/v1/backups/{id}/restore` | Restore named backup id on server restart |
| `erase_plan` | `/v1/erase/plan` | Count affected records for RFC3339 start and end |
| `erase` | `/v1/erase` | Erase history from RFC3339 start through exclusive end, including dependent write-ups outside that range and all agent tables. See erase_plan |
| `erase_log` | `/v1/erase/log` | Read deletion history |
| `export` | `/v1/export` | Export original JSON lines for RFC3339 from and to |
| `server` | `/v1/server` | Inspect server status and paths |
| `logs` | `/v1/server/logs` | Read server logs |
| `repair` | `/v1/server/repair` | Repair server jobs |
| `restart` | `/v1/server/restart` | Restart the managed home |
| `setup` | `/v1/setup` | Read setup progress |
| `permissions` | `/v1/setup/permissions` | Open Mac permission setup |
| `proof` | `/v1/setup/proof` | Check capture proof |
| `pair_elsewhere` | `/v1/setup/pair-elsewhere` | Connect to another home using link |
| `catalog` | `/v1/connections/catalog` | Discover connection types |
| `connections` | `/v1/connections` | List connections |
| `connect` | `/v1/connections` | Supply exactly one of catalog_id, connection or import_config. Use connection {kind: api, base_url, probe_path, method, headers, body}, {kind: mcp, transport, url or argv}, or {kind: cli, argv}. The probe must return JSON. Optional name, description, key, variables, history_days, cli_home, import_name |
| `source` | `/v1/sources` | Create a source with name, description, optional key, probe, cli_home |
| `connection` | `/v1/connections/{id}` | Inspect source id |
| `update_source` | `/v1/connections/{id}` | Change enabled or key for source id |
| `setup_source` | `/v1/connections/{id}/setup` | Run setup for source id |
| `reconnect` | `/v1/connections/{id}/reconnect` | Reconnect source id with optional key |
| `entries` | `/v1/connections/{id}/entries` | Read entries for source id, optional before |
| `oauth` | `/v1/connections/oauth` | Start OAuth with a source ID in source or supply name, description, history_days and config {client_id, client_secret, authorization_url, token_url, redirect_uri, scopes (string), origins (array of URLs)} |
| `oauth_finish` | `/v1/connections/oauth/finish` | Finish OAuth with state and redirected_url |
| `recipes` | `/v1/recipes` | List recipes, optional source ID in source |
| `set_recipe` | `/v1/recipes/{id}` | Set enabled for recipe id |
| `retry_recipe` | `/v1/recipes/{id}/retry` | Retry pull for recipe id |
| `addons` | `/v1/addons` | List add-ons, optional source ID in source |
| `set_addon` | `/v1/addons/{id}` | Set enabled for add-on id |
| `agent` | `/v1/agent` | Read agent configuration |
| `agent_tables` | `/v1/agent-tables` | Inspect agent tables |
| `logins` | `/v1/settings/tokens` | List all logins and revocations |
| `revoke_login` | `/v1/settings/tokens/{id}` | Revoke login id |
| `create_login` | `Home server` | Create a login with name. Default scopes [agent], optional prefixes and scopes |
| `pair_phone` | `Home server` | Pair an iPhone using name and server URL |
| `pair_codes` | `Home server` | List pairing codes by id |
| `revoke_pair` | `Home server` | Revoke pairing code id |
| `account_link` | `Home server` | Create an account link |
| `phone_detail` | `Home server` | Request extra detail for an evidence id |
| `agent_link` | `Home server` | Create single-use hx connect link with name and server URL |
| `phone_sensor` | `Paired iPhone` | Enable or disable source health, motion, location or screen_time with enabled |
| `phone_share` | `Paired iPhone` | Change sharing for source health, location, motion, manual, screen_time or shortcut with enabled |
| `phone_details` | `Paired iPhone` | Set extra detail sharing with enabled |
| `phone_sync` | `Paired iPhone` | Refresh sensors and sync now |
| `phone_resend` | `Paired iPhone` | Reset delivery and resend journal |
| `phone_entry` | `Paired iPhone` | Create manual entry with title, start (RFC3339), optional end, project and note |
| `phone_shortcut` | `Paired iPhone` | Log a Shortcuts event using title, action (open, close or event) and start |
| `phone_places` | `Paired iPhone` | List saved places |
| `phone_add_place` | `Paired iPhone` | Request a place at the phone's present location using name and radius in meters |
| `phone_remove_place` | `Paired iPhone` | Remove saved place by id |
| `phone_reader` | `Paired iPhone` | Set reader login with token |
| `phone_settings` | `Paired iPhone` | Report sensors, sharing and connection state |
| `phone_disconnect` | `Paired iPhone` | Disconnect the paired phone |
| `phone_signout` | `Paired iPhone` | Sign out of the connected account |
| `phone_result` | `Home server` | Read result of a phone operation using id |
| `phone_sample` | `Paired iPhone` | Show or hide sample data with enabled |
| `phone_portal` | `Paired iPhone` | Set the account portal using server URL |
| `doctor` | `Home server` | Check state, database schema and current interpretation leases |
| `backup_to` | `Home server` | Write an online snapshot to server path to |
| `restore_to` | `Home server` | Restore backup from server path from into absent or empty path to |
| `compile` | `Home server` | Compile windows between RFC3339 from and to |
| `interpret` | `Home server` | Interpret windows between RFC3339 from and to using the configured model |
| `tables` | `Home server` | List original tables and columns. Set database to core or agent |
| `table` | `Home server` | Export any table in full as JSON Lines, with database (core or agent) and table name in table. Binary cells use base64. Continue with next_cursor |

## Other entry points

| Owner control | Agent equivalent | Evidence of effect |
| --- | --- | --- |
| Phone app blocking and undo | `block_apps`, `unblock_apps`, `get_action` | Applied version and the phone’s reported block list |
| Mac menu pause presets | `pause` with an instant 15 minutes or one hour ahead, or next local midnight | `recording` and the menu |
| Mac menu exclusions | `recording`, edit apps or sites, `never_record` | Same exclusion list on the Mac |
| Model, effort, budget, capture profile, history, appearance, density, font size, keyboard shortcuts, retention, notifications, remote address, setup progress | `settings`, `update_settings` with the corresponding fields | Saved preferences in Settings |
| Day, week, current activity, app or website usage, citations, individual files | `get_status`, `get_timeline`, `get_screen_time`, `get_health`, `search`, `list_records`, `get_record` | Stored evidence ID and source, full media via blob |
| Connect history or disconnect history | `phone_reader` with a login or the empty string | `phone_settings` |
| iPhone sign-in or camera pairing | `account_link` or `pair_phone` produces the link for the unpaired device | A new device in `devices` |
| Server startup or schema upgrade | Run `hx-server migrate` and `hx-server serve` on the host | A stopped server has no MCP transport. A running server supports `restart`. |
| Quit or open the Mac app and grant operating system access | Mac application lifecycle and system authorization dialogs are host actions. `permissions` requests the existing setup guide. | The host controls process launch and permission grants. |
| Provider or Apple sign-in | `signin`, `oauth`, `oauth_finish`, `phone_sensor` | Provider redirects or system prompts can require the account holder. No agent login can grant an Apple entitlement. |

Run the catalog on the intended home. For `erase`, the existing server also removes write-ups that depend on the affected windows, clears agent tables and takes a backup. `restore` and `restart` use the existing service manager. After a disconnect, pairing is needed to deliver more iPhone requests. The server cannot deliver actions to a device with no connection.
