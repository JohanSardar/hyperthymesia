# Hyperthymesia accounts

A personal server has one owner. Use a dedicated Supabase project and a stable
private HTTPS hostname for Hyperthymesia. A browser or iPhone needs a route to
that hostname, for example through Tailscale. Each additional owner needs an
isolated state directory and server. The Mac recorder still uses its own
ingest credential. Direct pairing and device-token login work without Supabase.

## Configure once

1. Create a Hyperthymesia-only Supabase project. Run [supabase.sql](supabase.sql)
   once in its SQL Editor. This installs the per-user server directory, row
   policies and one-use ticket exchange. Only the account UUID and server origin
   belong in the directory. Supabase Auth handles email and provider identity.
   Do not put journal entries, reader tokens or service keys in this project.
2. In Authentication → URL Configuration, set the site and allow the exact
   redirect URL `https://journal.example.com/account` using your own hostname.
   Enable email login and put `{{ .Token }}` in both the confirmation and
   magic-link email templates. Set up SMTP for delivery to real users.
3. For Apple and Google, configure each provider in Supabase Authentication.
   Register the callback supplied by Supabase with each provider. Apple web
   login requires a Services ID and signing configuration. Google requires a
   web client ID and secret. Store provider secrets only with Supabase.
   The login screen offers both options, which require provider setup.
4. Set these values in the server environment for both CLI and service.
   Use the **publishable** key, never a Supabase secret or service-role key.

```sh
export HX_ACCOUNT_ORIGIN=https://journal.example.com
export HX_SUPABASE_URL=https://YOUR_PROJECT.supabase.co
export HX_SUPABASE_PUBLISHABLE_KEY=sb_publishable_REPLACE_ME
export HX_STATE_DIR=/absolute/path/to/your/hyperthymesia/state
```

## Build and link

From the repository root, build the web bundle before building the server.
Back up existing state and stop the old service before migrating it. Check
the state path first. An absent database creates an empty installation.

```sh
(cd app && bun install --frozen-lockfile && bun run build)
cargo build --release -p hx-server
target/release/hx-server migrate
target/release/hx-server serve --listen 127.0.0.1:7377
```

Serve the same origin over private HTTPS. For Tailscale, run
`tailscale serve --bg http://127.0.0.1:7377` on a host dedicated to this
service and use its actual HTTPS origin in the settings above. Keep the
database and loopback port private. Preserve the browser Origin header.

In another terminal with the same environment run
`target/release/hx-server account-link`. Open the printed private URL yourself.
Check the account and hostname before selecting **Link my account**. Anyone
holding an unused link can claim the journal. The link follows the existing
15-minute pairing window. Reissuing replaces an unused link. Once claimed, the
server checks the Supabase project and account UUID on every new login.

## Connect another device

- Web and Mac dashboard users open `/account` or follow the account option
  at `/login`. Browser sessions use the dashboard's 12-hour lifetime.
- On iPhone, open Settings → Account & sync. Enter the Hyperthymesia origin,
  or supply the Xcode build setting `HX_ACCOUNT_ORIGIN` to prefill it.
  Sign in, confirm the discovered address, choose whether to read Mac and
  phone history, and select **Connect this iPhone**. No reader token paste
  is required. The browser holds the Supabase session. Keychain holds
  the issued device credentials.
- Each phone starts with sharing off. Enabling a source includes existing
  local entries. The phone journal is local to the device and survives
  sign-out. Check the destination before sharing on another account.
- Sign-out revokes the current session and its linked reader when online.
  To revoke a lost or offline phone, use `hx-server token list` and
  `hx-server token revoke ID` for its Account phone token. Existing direct
  tokens and manually supplied readers remain independently revocable.
  Removing a Supabase login alone does not revoke issued device tokens.

## Outages and moving hosts

Existing phone credentials work without Supabase. New login and discovery
require both the portal and Supabase. A server outage leaves approved entries
queued in the phone journal. Reopen the phone app to retry. Remote history
requires a reachable server.

Move the complete installation using the [server guide](../crates/hx-server/README.md),
including secrets and current credential state. Keep the same Supabase project
and HTTPS hostname, update the private route, and verify the restored
installation before retiring the old host. Changing the URL alone does not
move data or redirect existing credentials. With a new hostname, update
allowed callbacks, the server origin and the owner's directory row, then
sign in again on each device. Direct pairings must also be updated.

## Remote agent sign-in

Run the migration, preserve Host and Origin at the HTTPS proxy, and forward
`/mcp`, `/.well-known/oauth-*` and `/oauth/*` to that home. Keep request bodies,
query strings, credentials and redirect responses out of proxy logs. Configure
email codes in the Supabase project as above. Give Claude Custom Connectors
or ChatGPT Plugins the canonical URL `https://journal.example.com/mcp`.
Choose OAuth with client metadata or automatic registration. Check the
client ID and exact return address on the sign-in page and use the linked
owner's email. The one agent login can read and do everything. A Supabase
access token does not authenticate MCP.

The home is the authorization server. It accepts public CIMD and registered
clients (including basic and post client secrets). Send that exact MCP URL
as resource, use S256 and request scope `agent`. Codes follow RFC 6749's
ten-minute recommendation. Access tokens follow the existing twelve-hour
account session lifetime. Save the replacement refresh token on each exchange.
Remove one login with `hx run logins` and
`hx run revoke_login --arguments '{"id":"FULL_ID"}'`, the equivalent MCP
run_action, or DELETE /v1/settings/tokens/FULL_ID with an owner credential.

## Private home with OpenAI Secure MCP Tunnel

For a private HTTPS proxy without Supabase, HX_MCP_ORIGIN pins the exact
HTTPS origin. Existing native, accountless clients without an Origin header
can still present a link or agent bearer through their private proxy. Browser
requests require a matching configured origin or direct local loopback.
Native HTTP callbacks on 127.0.0.1 or [::1] may select their listening port
at authorization. The token exchange must repeat the complete chosen URI.
For an outbound-only tunnel, use an isolated OS account, install OpenAI's
[tunnel-client](https://github.com/openai/tunnel-client/releases/latest)
and put hx on its PATH. Run hx connect with a dedicated agent link under
that account. The saved login belongs to that one home. Everyone able to use
this tunnel will have that login's full access. Associate only the intended
private workspace and never share a profile between homes.

Supply CONTROL_PLANE_API_KEY via the service secret manager, set
HX_TUNNEL_PROFILE and HX_TUNNEL_ID from Platform tunnel settings, and run
`scripts/t5/tunnel.sh init`, then `scripts/t5/tunnel.sh doctor` and
`scripts/t5/tunnel.sh run`. In ChatGPT choose Tunnel and the matching ID.
Use tunnel_id in the Responses API. The bridge uses the existing hx stdio
client, so the private home needs no inbound Internet address. Revoke its
agent login to disconnect it.
