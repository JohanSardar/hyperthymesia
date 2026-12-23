# Server

The server stores raw evidence before acknowledging producers and runs derived
processing through a leased SQLite queue. FTS5 searches quote whitespace-separated
terms as ANDed phrases, using unicode61 without diacritic removal. Punctuation
is tokenized differently from the former search engine (for example, `example`
can match `example.com`); sensitivity and literal namespace filters are unchanged.
Fixtures in this crate are synthetic.

Connections and Agent clients use the [JSON API contract](../../docs/connection-api.md).

See [optional account setup](../../accounts/README.md) for email, Apple and Google login.

## Run

For installation, model-provider login and connecting a source, start with the
[README quickstart](../../README.md#install-from-source). No database service or
Docker is needed.

Set `HX_STATE_DIR` to one explicit local state folder, or pass `--state-dir`
with each command. There is no default. From the workspace:

    export HX_STATE_DIR="$PWD/state"
    cargo run -p hx-server -- migrate
    cargo run -p hx-server -- token create --name laptop --prefix macos-agent: --scopes ingest,read_raw,read_l3
    cargo run --release -p hx-server -- serve --listen 127.0.0.1:7377

`migrate` creates a new `core.sqlite` and an empty `agent.sqlite`, plus `blobs/`
and `locks/`. It upgrades compatible existing schemas and refuses unknown or
changed migrations. `serve`, `token`, `pair`, `compile`, `interpret`
and `gc` open an initialized core and never silently create history. `doctor` and
`--version` need no state folder. Use local disk only; WAL is unsuitable for a
network filesystem. WAL, full synchronous writes and a 30-second busy timeout
are configured on every core connection (including fullfsync on macOS).

This command initializes new installations. Existing history requires the
separate owner-run mover and backup/cutover runbook; do not replace a live binary
or point an old service configuration at a new empty state.

Token creation prints the credential once; only its SHA-256 is stored. Issue
separate ingest-only and reader credentials for actual deployments. read_raw
includes reader operations. Prefixes are literal connector-instance prefixes;
prefixes ending in `:` cover a namespace. Other prefixes match exactly or with
colon-delimited descendants: `macos-agent:m` cannot write as `macos-agent:mac1`.
The listener rejects non-loopback
addresses. Put a private Tailscale proxy in front when accessing another machine;
transport/proxy setup is external.

Visit /login and enter a reader token for the dashboard. The cookie is HttpOnly
and SameSite Strict, expires in twelve hours, and contains a revocable token.
Use HTTPS at the private proxy. REST callers use Authorization: Bearer credentials.
Use `hx-server token list` to list metadata and full hash IDs, then
`hx-server token revoke <id>` to stop that token's next request. Listings never
contain bearer secrets.

For a Mac, mint a 15-minute single-use link with
`hx-server pair --name NAME [--url URL]` (default URL `http://127.0.0.1:7377`).
Paste it into the app or `hx-agent pair '<link>'`. Pairing grants ingest only
within that device's five agent/media/companion prefixes. Device IDs contain
1–255 ASCII letters, digits, `.`, `_` or `-`, and cannot be `.` or `..`.
Re-pairing the same device requires revoking its previous server token first;
a refusal leaves the code available. `hx-server pair list` shows code hash IDs,
names, expiration/usage times (UTC microseconds) and revocation state;
`hx-server pair revoke <id>` disables a link. It does not revoke an issued token.
The server stores only hashes of codes and tokens. Pairing refusals uniformly
return 410; internal failures return an empty 503, so retry the same link.
See [Mac pairing](../../docs/mac-pairing.md) for stable device IDs and replacement.

Paired blob uploads retain the existing behavior: they are not prefix-checked
or quota-limited. `migrate` applies missing migrations, including lower-numbered
versions arriving later. Back up and stop an existing server before migrating.

    cargo run -p hx-server -- compile --from 2026-01-01T00:00:00Z --to 2026-01-02T00:00:00Z
    cargo run -p hx-server -- interpret --from 2026-01-01T00:00:00Z --to 2026-01-02T00:00:00Z

Use the same `--state-dir` for `serve`, `compile` and `interpret`. Provider runs
hold OS locks in `<state-dir>/locks/interpret-<window-start>` so a manual run and
the job worker cannot buy the same window concurrently. Lock files remain on
disk; dropping the guard or killing its process releases the lock immediately.

Interpretation uses the fx day-page agent described in the
[quickstart](../../README.md), and waits for an explicit provider and model
choice. `HX_PROVIDER=stub` selects synthetic development; `HX_PROVIDER=claude`
selects the legacy `claude -p` CLI (model from `HX_MODEL`, default `sonnet`).
The structured evidence packet excludes restricted content. The fx agent also
has full host bash: this filter does not isolate files, keys or CLI logins from
the agent. Sensitive packet evidence is sent in full text by default;
`HX_EGRESS_SENSITIVE=redact` sends only its kind and time. Both egress settings
and disclosure rules are part of the input digest. To apply a policy change to already interpreted windows, run
`interpret` again for the desired range; changing the file alone does not enqueue
old windows.

The serve process normalizes and compiles queued windows, schedules interpretation
at four-hour UTC boundaries, and enqueues a second interpretation at window end
plus 24 hours. Late data dirties affected windows, including the next window when
its thirty-minute input overlap is affected. The prior canonical revision remains
readable while new work runs. Changed entity memory invalidates existing windows;
changed carried tasks invalidate later windows. Automatic GC is off and the
manual GC command is disabled because deleting old chunks is not yet safe.
See [GC safety](../../docs/gc-safety.md).

## Server-owner disclosure policy

`HX_DISCLOSURE` selects a server-owned JSON rules file. When unset, the built-in
`hx-disclosure/v1` laptop policy applies to token-authorized installations:

- `macos-agent:`: title-free `focus.span`, `presence.span`, `input.bucket`,
  `clock.calibration`, and `collector.health` are normal. A `focus.span` with a
  non-null window title is sensitive as a whole record; its source interval still
  supports the timeline. `ui.*` and `text.*` are sensitive.
- `macos-media:`: derived `text.*` is sensitive; `media.still` is sensitive only as
  the lineage source for server `ocr.text` (image blobs never leave, and the still
  record itself is not packet evidence); `collector.health` is normal.
- `companion:browser:`, `companion:editor:`, and `companion:shell:`: events are
  sensitive, including open-ended companion kinds.

These prefixes identify the owner's laptop agent family; issue ingest tokens
only for trusted devices, preferably exact device prefixes. Every event must
first pass token scope and connector namespace checks at ingest. The disclosure
policy is applied only to stored, validated observations; raw producer labels
and stored envelopes are never rewritten. Other namespaces/kinds retain their
producer labels and existing unknown-kind restrictions. `policy.gap` retains its
label and never contributes content to the provider. `media.still` and
`media.chunk` are always excluded from provider input, even with a normal rule;
blob bytes/references are never added to the packet. Only derived text is eligible.

Rules use literal connector prefixes and exact kinds or a single trailing `*`.
The **first matching rule wins**: put specific exceptions before broad rules.
An optional `field_present` matches a non-null top-level payload field. A file
replaces all built-in rules; missing matches keep the producer class. For example:

```json
{
  "rules": [
    {"connector_prefix": "macos-agent:work-laptop", "kind": "text.*", "class": "restricted"},
    {"connector_prefix": "macos-agent:work-laptop", "kind": "focus.span", "field_present": "window_title", "class": "sensitive"},
    {"connector_prefix": "macos-agent:work-laptop", "kind": "focus.span", "class": "normal"}
  ]
}
```

Use `HX_DISCLOSURE=off` or a file containing `{"rules":[]}` to disable all
reclassification. Invalid or unreadable configuration fails preparation before a
provider call. This setting cannot be supplied by an upload. Sensitive grants
still obey `HX_EGRESS_SENSITIVE=redact`. Evidence records carry `effective_class`
separately from the existing kind prefix, which controls full-text vs redacted
transport. Each input manifest stores the complete rules, policy version and
SHA-256 digest; these participate in the interpretation input digest, including
when two policies happen to produce identical packets. Rules operate at record
level, so an owner granting normal for title-bearing focus explicitly discloses
the title too.

## API and disclosure

`read_raw` is deliberately the owner's raw-reader exception: namespace-authorized
evidence, raw timelines and stored interpretations remain readable even when the
current disclosure policy withholds their records. For `read_l3` tokens without
`read_raw`, `/v1/timeline` and `/v1/now` omit a whole interpretation if any cited
evidence is withheld by the current policy, checking OCR citations through their
source records.

- POST /v1/events accepts hx_schema::UploadBatch JSON with optional zstd encoding.
  Acknowledgments echo batch_id. Parseable observation identities get explicit
  rejection reasons for invalid or forbidden envelopes. Invalid JSON, missing
  batch identity, or an unparseable observation identity returns HTTP 400 before
  anything commits. Core payload decoding happens asynchronously; failures
  quarantine L1 while retaining L0.
- PUT /v1/blobs/{sha256} verifies raw bytes, returning 201 on publish and 200 on
  an already-published hash. Replay recovers interrupted publication. Files use
  same-directory temporary files, fsync and atomic rename.
- GET /v1/blobs/{sha256} requires read_raw and a matching evidence namespace.
  Downloads use safe attachment headers; expired content returns 410.
- GET /v1/timeline?from=…&to=…&level=raw|lanes|episodes|tasks accepts RFC3339 bounds,
  with positive ranges up to 31 days. Raw and lanes require read_raw. Responses
  include coverage, observation/interpretation watermarks and immutable revision
  IDs/generations. Each revision includes its input manifest. A canonical
  interpretation is withheld unless the token covers every namespace in its
  transitive evidence, entity and carried-task lineage.
- GET /v1/search?q=…, /v1/evidence/{id}, /v1/entities and /v1/now enforce read scopes
  and namespaces. Sensitive/restricted text requires read_raw. Unknown kinds stay
  restricted even when producer-labeled normal.
- / and /day/YYYY-MM-DD show UTC day lanes, points, coverage, exposure totals,
  episode/task sections, anchor zoom levels, search, and linked evidence pages.
  Evidence pages escape text and embed only local PNG/JPEG stills. Captured HTML,
  SVG, scripts, remote images and remote fonts are never rendered.

Interpretation input excludes effectively restricted observations and non-normal
entities. Sensitive observation text follows `HX_EGRESS_SENSITIVE`.
Self-generated evidence is tagged; captured source content remains data. An
immutable manifest records the bounded packet, versions, namespace lineage,
provider identity and input generation; its digest is supplied to the interpreter.
Publishing checks current generation and monotonically advancing revision
identity. Retry output keys preserve one immutable result per job.

The coordinator's provider wiring point is processing::coordinator_provider.
The default fx runner waits for a provider and model choice. Explicit
`HX_PROVIDER=stub` returns empty synthetic interpretations for development. `HX_PROVIDER=claude`
selects the local Claude CLI, with `HX_MODEL` choosing its model.

Normalize and compile jobs use one durable slot per four-hour window. Ingest
bumps each affected generation once per committed upload, including overlap
windows, and updates the latest request without replacing a running lease.
Normalization writes chunks of 512 events. Completion requeues a slot when input
changed during its lease; generation checks still fence compiled and published
outputs. The worker drains available work immediately and sleeps when idle.
Missing normalization or changed compile inputs defer for one second without
spending an attempt. Stored job errors use fixed categories or SQLSTATE codes,
never arbitrary provider/database/payload text; detailed errors stay in local logs.

The SQLite core uses one squashed schema; historical backlog repairs belong to
the separate mover, never server startup. After T+24h, windows without a canonical revision use the capped
daily sweep; exhausted 24-hour passes are also eligible. The sweep reserves one
window per UTC day and permits one paid attempt. Failed or deferred unchanged
input becomes eligible again after seven UTC days, or sooner after input changes.
Generation bumps preserve paid attempt and revival budgets; explicit `hx interpret`
requests remain available. Housekeeping does not change the paid timeline identity;
OCR lineage does.

## Verification

    cargo test -p hx-store -p hx-jobs -p hx-server
    cargo clippy -p hx-store -p hx-jobs -p hx-server --all-targets -- -D warnings
    cargo fmt -p hx-store -p hx-jobs -p hx-server -- --check

Set the task's CARGO_TARGET_DIR for every cargo command.
Database tests create independent temporary SQLite state folders and need no
server or database URL. They never open an owner state folder. The synthetic
runner clears inherited state/database settings and isolates connector homes.

Operational backup/restore drills, production provider integration, and
long-duration deployment monitoring are outside this crate's verification.

The `synthetic_day_burst` test ingests 20,000 generated agent messages over one
UTC day in forty 500-event uploads, drains with the stub provider, checks all
seven windows (including trailing overlap), and enforces a 180-second total bound.
For an optimized measurement, run:

    cargo test --release -p hx-server synthetic_day_burst -- --nocapture

An additional `synthetic_browser_point_stress` test applies the same durable
assertions and time bound to open-ended browser transitions. It runs with the
default suite; to measure it separately:

    cargo test --release -p hx-server synthetic_browser_point_stress -- --nocapture

## OCR

`GET /v1/device` requires ingest scope and advertises `ocr:"server"` when the
server can resolve the Apple Vision helper, otherwise `ocr:"device"`. In server
mode, `serve` starts an independent OCR worker using `hx-visual`'s bundled helper
(or a development `swiftc` fallback). It discovers published `media.still` blobs on
startup and while serving, including old stills and either event/blob upload
ordering. The core stores results per exact blob hash and engine identity
(helper source/configuration plus macOS build). One OS file lock in
`<state-dir>/locks/hx-ocr` limits OCR concurrency to one across server processes
sharing that directory. Decoding and OCR run on a blocking
thread, independently of the interpretation queue. PNG, JPEG and TIFF stills are
supported by the sampling decoder; decode/engine failures retry five times with a
30-second delay, then remain visibly `failed` in `ocr_jobs`. An operator can reset
attempts/status after fixing the cause.

In device mode, the Mac app runs the same Vision helper and sends
`PUT /v1/ocr/{sha}` with ingest scope. Bodies are limited to 1 MiB, require a
`vision:` engine identity of at most 128 characters, normalized confidence and
bounding boxes, and `partial` coverage. Box edges within 0.05 of the unit range are
clamped. Unknown fields (including disclosure classes) are rejected. The hash must
belong to a `media.still` in the token's prefixes, by the same boundary rule as
ingest. A result applies only to the token's own connector instances holding that
hash (the first 32 per PUT), so devices sharing a hash each keep their own text.
Server mode rejects PUTs with 409; device mode acknowledges the first complete or
sampled result per hash and connector instance and ignores later results with 200,
even across engine upgrades. A failed result can be replaced by a successful retry.
Lineage is published in bounded batches every second, so late duplicate stills on
that connector instance link without another OCR call. `sampled_from` must name a
done, different still in the token's prefixes; anything else gets 400 whether or not
the hash exists. Storage failures return retryable statuses. Unprocessed stills moved from a Mac server remain stored without text;
there is no portable engine or backfill on a device-mode server. Connector-only
installations need no OCR.

An 8×8 luminance hash skips frames within three bits of a recognized frame on the
same connector/device/display/application within thirty seconds. Skips are recorded
as `sampled` with a reference hash and no OCR result: similarity never borrows text
or deletes source evidence. All recognized text has partial OCR coverage.

`ocr_evidence` links each recognized result to every referencing still observation.
`ocr_derived` resolves time, device, connector and effective sensitivity through the
source at read time. Late source associations reuse exact results without another
OCR call. New derived evidence dirties affected interpretation windows, including
overlap. Derived evidence has a distinct, retrievable evidence ID and kind
`ocr.text`; the source observation ID and blob hash remain explicit in its payload.
The dashboard shows escaped OCR text beside the original thumbnail.

The disclosure integration point is `ocr::derived_evidence_for_sources`: call it
with evidence items after the server's source disclosure policy. It inherits each
source item's inclusion, redaction and self-generated decision, then uses the same
`PacketBudget` per-item and total limits as other evidence. OCR never creates a
producer-controlled disclosure grant. Synthetic fake-engine tests exercise jobs,
exact caching, sampling, lineage, retries, packet inclusion, authorization and HTML
escaping on every platform. `hx-visual` also tests real Vision OCR on a generated
text image only on macOS; capture permissions and actual screenshots are unused.

## fx agent interpreter

Run migrations, then select `HX_PROVIDER=fx` for `serve` or `interpret`. The stub
(default) and `HX_PROVIDER=claude` remain available. fx **0.0.16** is required;
version drift fails closed. `HX_FX_BINARY` overrides `$HOME/.local/bin/fx` and
`HX_FX_CREDENTIAL` overrides `$HOME/.fx/chatgpt-auth.json`. Sign in separately
with `fx login codex`; jobs never initiate sign-in or show approval dialogs.

Each window gets an authenticated, ephemeral loopback Streamable HTTP MCP server.
The bearer credential is random, per invocation, and never stored with the run.
Only the tools in the agent spec are exposed. A result over 48 KiB is cut to
fit, says where it was cut and how to get the rest, and is not charged to the
call budget. Long screen text is read in pages (`read_evidence` with `offset`),
and scans read the whole range in pages of 2,000 rows. Timeline levels preserve exact seconds;
`minutes`/`lanes` select the same lossless compiled projection. Source completeness
is explicitly unknown rather than inferred from silence. Search defaults to the
job window; explicit ranges may cover any day in the store. `screen_at` returns
OCR/text and focus within 30 seconds, with no image bytes.

Jobs use a private temporary HOME/profile and empty working directory: `context`
is false, all skill discovery roots are empty, inherited MCP servers and settings
are absent, and all tools are denied except broker discovery and the broker's
namespaced tools. The subscription credential alone is copied with mode 0600 and
removed with the temporary directory. fx's credential advisory lock serializes
refreshes; refreshed credentials are atomically persisted back to the source file
with mode 0600, including on cancellation. Busy credentials defer the job without
spending attempts. Environment variables (including API keys,
tracing, additional workspaces and user shell configuration) are not inherited.
No full-access flag is used. The network boundary is fx's denied tools, not an OS
network sandbox; the harness itself still contacts the selected model provider and the loopback MCP
server. Automatic upgrades, session saves, prompt history, titles and sounds are
disabled. `--system` accepts text, so the compiled-in versioned prompt file's
contents are passed verbatim, with its version and SHA-256 recorded.

A run has 120 total model steps across the answer and one correction round (`HX_FX_MAX_STEPS`),
240 total broker calls and a 1,200-second total timeout (`HX_FX_TIMEOUT_S`). A dense
real four-hour window exhausted the original 24-step budget before producing output. Output streams are capped at 2 MiB each.
Provider failures and timeouts keep the previous canonical revision. In the
correction round the model sees its whole answer and every change the checks
made; its corrected answer is stored. If that round fails, the first checked
answer is kept. Subscription rate limits
defer jobs for five minutes without consuming attempts. Publication checks the
input generation atomically and rejects stale agent runs without storing them.

`revisions.agent_run` stores exact broker arguments/results, evidence projections,
fx JSON completion logs, and pinned model/prompt settings in the same transaction
as the revision. Dashboard evidence links under `/revision/{revision}/evidence/{id}`
open that immutable projection, with a link to the original stored record and its
source links. `/revision/{revision}/run` shows the complete audit. These routes
require raw-read authorization for every input namespace and fail closed when the
current disclosure policy or sensitive-egress setting differs from the run.
Legacy prior replicas without a matching policy manifest are withheld. Entity
assertions resolve their evidence against the current policy, regardless of cached
producer labels.

Sign in to the dashboard and open `/connect` to add an API, CLI or MCP server.
Paste a key and describe the source, including its API/MCP URL or a literal CLI
command in backticks. GitHub and Linear templates fill in their API addresses.
Connecting enables live use immediately, without starting interpretation or
waiting for a setup agent. `list_sources` includes these connections even before
they have stored events. Automatic setup and recipe authoring are separate work.

`live_lookup(source, request)` executes bounded HTTP JSON, CLI JSON, or MCP
(streamable HTTP/JSON/SSE or newline-delimited stdio). Direct requests must match
an origin or command in the owner's description; redirects are not followed.
HTTP uses bearer auth by default; `{{key}}` templates support other auth styles.
CLI and MCP stdio receive only that source's key as `SOURCE_KEY`. MCP `tool:
"tools/list"` discovers tools. Remote sampling, elicitation and instructions are
not executed. Deadlines cover the complete exchange, with bounded output and no
automatic retries.

`source_bash(source, command)` is deliberately unsandboxed host bash, with the
real HOME, extended PATH, an explicitly constructed environment and `SOURCE_KEY`.
Its lexical guard blocks common catastrophic commands and literal access to the
state folder, not scripts, expansion, symlinks or deliberate bypasses. Host
commands can still read other credentials, change files or send data elsewhere:
keys are not hidden from the agent. The connect screen states these limits and
that allowed content and summaries go to the configured cloud model.

Both tools scrub known keys (including other sources' keys and common encodings)
before saving or returning data. Arguments containing literal credentials are
rejected, not sent to another source. Keys stay in private files, outside SQLite
and backups. Each successful answer is an immutable `source.live` snapshot tied
to the broker's server-issued run token, not an ingested event; it cannot advance
a window generation or authorize another run's citations. Large answers have a
bounded model-facing excerpt; the evidence page retains the scrubbed response.
Live snapshots supply reported context, never historical time support. An
episode must still cite captured evidence for its activity and timing.

Every call rechecks the owner's durable switch, including before dispatch and
after I/O. An off source cannot be re-enabled by a broker tool. Historical
snapshots remain accessible to the authorized owner; prior context uses owner
disclosure and namespace checks without admitting those snapshots as evidence
for the new run. Day-page entries link every cited evidence record.

Synthetic tests:

```sh
CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER="$PWD/scripts/synthetic-test-runner.py" \
  cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
# Optional subscription smoke, synthetic fixtures only:
CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER="$PWD/scripts/synthetic-test-runner.py" \
  HX_LIVE_FX=1 \
  HX_FX_BINARY=/absolute/path/to/fx HX_FX_CREDENTIAL=/absolute/path/to/chatgpt-auth.json \
  cargo test -p hx-server --test server fx_live_synthetic_only -- --nocapture
```

Use the runner variable for your Rust host triple on other platforms. The runner
keeps connector fixtures from consulting real home directories. The live smoke
requires explicit binary and credential paths because its test home is empty.

### iPhone

Run `hx-server migrate` with the service stopped to apply migration 11.
Use `hx-server pair --phone --name iPhone --url https://<private-host>` and
open the printed single-use link on the phone. Treat it as a credential. The
server still listens on loopback and requires a separate private HTTPS proxy
for a physical iPhone. Simulator testing can use loopback HTTP. Phone codes
and Mac codes are distinct. The phone receives ingest access to its own
`ios:<device_id>` namespace. Issue a separate `read_raw` credential covering
only the namespaces whose history the phone should display. The local desktop
owner session refreshes at server startup to include `ios:`. An existing
manually issued reader without that prefix still cannot see phone evidence
or entries that depend on it.

The phone sends only the kinds its owner chose to share: places and trips,
movement, health, Screen Time, Shortcuts and manual entries. Under the default
laptop policy the configured model can see synced summaries and explicitly
requested details, potentially including exact location. Set
`HX_EGRESS_SENSITIVE=redact` to withhold this content from the broker, or `HX_DISCLOSURE=off` to withhold phone activity under the base policy.
Custom disclosure files can grant `phone.activity` on `ios:`. Local owner CLI
access and host bash are outside this model disclosure boundary.

Use the CLI against the same private state directory to find the evidence ID
and request detail when the summary leaves a question open.

    hx-server phone --from 2026-08-20T11:00:00Z --to 2026-08-20T12:00:00Z
    hx-server phone --detail 1

The second command returns `pending`, `ready` with the phone's answer, or
`unavailable` for missing, corrected or deleted evidence. An offline phone
answers on a later permitted sync. Repeating a request reuses its pending or
cached result. Window agents can use `read_evidence` with `phone_detail: true`
and the same evidence ID. Follow `next_offset` for additional pages of a ready
answer. Finish from the available summary when pending. A reply alone does
not rerun completed interpretations.

The local database and its backups hold replies along with other evidence.
An owner erase removes matching requests and replies. Source edits and
tombstones supersede earlier revisions without physically erasing history.
See the [phone API](../../docs/reference/api.md#phone-sync).

### AI agents

An agent such as Claude Code or Codex connects to `/mcp` and answers questions about
the iPhone's Screen Time. Give each agent its own login:

    hx-server token create --name "Claude Code" --scopes agent

That login is the only gate. Behind it an agent can use every tool. `hx-server token
revoke <id>` ends it. Keep the login in an environment variable, here
`HYPERTHYMESIA_LOGIN`, and use the address the phone is paired with.

Claude Code:

    claude mcp add --scope user --transport http hyperthymesia https://<private-host>/mcp --header "Authorization: Bearer $HYPERTHYMESIA_LOGIN"

Codex:

    codex mcp add hyperthymesia --url https://<private-host>/mcp --bearer-token-env-var HYPERTHYMESIA_LOGIN

Then ask in plain words, such as "which apps do I use most after midnight?" The phone
must share Screen Time first. An answer says which days have no data. Those days are
unknown, not zero.

The phone reports apps by ID. The server asks Apple's public app lookup for their names,
once per app, and sends nothing but the IDs.
The same login can call `block_apps`, `unblock_apps` and `get_action`. For delivery
while the app is closed, set `HX_APNS_KEY` to the private Apple push key file path,
`HX_APNS_KEY_ID` to its key ID and `HX_APNS_TEAM_ID` to the signing team. Open
the paired app once with Screen Time and notifications enabled. Only a phone
report confirms a change. An offline phone receives the latest list on check-in.

See [how the tools were designed](../../docs/maintainers/agent-access-research.md).

### Web app and Today

`/app` serves the React build from `app/dist`, including nested client routes.
Sign in through the existing `/login` flow (setup's one-use link now lands on
`/app`). The Mac menu's **Open Hyperthymesia** opens `/app` on its paired server.
The server requires `read_raw` for the app and Today endpoints; ingest-only
credentials cannot read the log. Namespace permissions apply to every figure
and entry. The existing historical dashboard remains at `/`.

Run `scripts/build-web.sh` before building the server to install dependencies
with Bun's frozen lockfile and build the UI. Release builds do this automatically
and embed the result inside `hx-server`: the existing installer, upgrades and
rollback carry the matching web build without a separate asset directory.
Until the UI source exists, the binary embeds a placeholder. Debug servers read
`app/dist` directly when present. `HX_APP_DIST=/absolute/build/path` overrides the
embedded build at runtime; a missing override returns 503 instead of silently
showing an old build. Configure the UI bundler's base URL as `/app/`.

Today API (same HttpOnly cookie as the dashboard, or a bearer token):

- `GET /v1/today?utc_offset_min=-360`: JSON with `entries_today`,
  `active_sources`, `last_pull_at`, `start`, `end`. The offset is minutes east of
  UTC; omitted means the server's current local offset. Day bounds are fixed
  offset midnight to midnight. Entries count committed arrivals (`received_at`),
  including imports of older activity. Active sources count distinct connector
  instances with arrivals in that day, including Mac recording. Last pull is the
  latest recorded source pull timestamp, or `null` before any pull.
- `GET /v1/entries/stream`: Server-Sent Events. An `entries` event contains
  `{"entries":[{"id":1,"received_at":"…","envelope":{…}}],"cursor":1}`,
  with the cursor also in the SSE `id` field. Initial connection sends up to 100
  most recent entries in ascending ingest order. Empty polls send a keepalive
  comment. Committed arrivals from every producer are polled once per second;
  duplicates rejected by ingest never appear twice. This is raw owner evidence,
  so render payload strings as text, never HTML.

Use `new EventSource('/v1/entries/stream')` and listen for `entries` events.
Browser reconnects send `Last-Event-ID` automatically; it takes precedence over
`?after=ID`, which can restore a saved cursor after a full page reload. Replay
returns up to 100 entries per batch in ascending ID order and catches up without
skipping entries. IDs need not be consecutive. Refresh the figures on arrivals
and periodically (pulls can finish without adding entries). Token revocation
ends an open stream at the next poll; a new connection returns 401.
