# Encrypted Linux homes

A volume uses gocryptfs for the entire writable home. Use a private root
owned by the operator, FUSE, findmnt, Python 3 and python3-cryptography.
Supply HX_WRAPPING_KEY_FILE from outside the data disk, for example a
32-byte random secret mounted into a private memory filesystem by a secret
manager. Never store that file alongside a snapshot. Protect a recovery
copy separately. Each home gets an independent random passphrase. AES-GCM
wraps it with the home ID as associated data. gocryptfs in turn wraps its own
random filesystem key. The server never needs these keys in its environment.

For an optional encrypted self-hosted install, from this directory run
`python3 volume.py create /srv/homes personal`, then
`root=$(python3 volume.py unlock /srv/homes personal)` with shell error
handling enabled. Only proceed after success. Set HOME to that returned
mount, HX_STATE_DIR to its state subdirectory and TMPDIR to a private
directory on the mount. Run hx-server migrate and serve as usual. Place
backups in a sibling of state under the mount, stop the server, and run
`python3 volume.py lock /srv/homes personal` before copying the locked
directory. Keep the directory name unchanged when restoring. Existing
unencrypted self-hosted installs require no change.

A stolen unmounted directory does reveal file sizes, counts, timestamps,
and a random identifier. The key protects contents and filenames. This
does not prevent rollback, reading live memory, or an administrator
accessing an unlocked mount. Disable core dumps and plaintext swap, prevent
proxy body logging and protect downloaded exports separately. If an
operator must be unable to read a running home, choose attested confidential
compute or move decryption and answering to a trusted client before launch.

Run the destructive-path checks on disposable directories only. From the
repo root set HX_SERVER to the Linux binary, install sqlite3 and binutils,
and run `PYTHONPATH=accounts/hosting python3 scripts/t5/disk.py`. It creates
a real home and backup, locks and copies both, tests raw files and a wrong
key, then verifies both databases and the media with the right key.

## Private staging only

Keep the deployment and its Supabase project private to testers. This
repository does not deploy or open registration. Use a dedicated Linux VM
with Docker, FUSE, gocryptfs, findmnt, Python 3, python3-aiohttp and
python3-cryptography. Build hx-server for the matching Linux musl target.
Build the image with only that binary named hx-server, Dockerfile, start.sh
and export.sh as context. Never put keys or data in the image.

Run a single trusted controller with Docker and mount privileges using
`python3 accounts/hosting/control.py`. Configure its environment as follows.

* HX_HOMES is an absolute private data directory owned by the controller
  with mode 0700. HX_WRAPPING_KEY_FILE must point outside that disk. Keep
  this key and the issuer stable as both determine the home address.
* HX_HOMES_DOMAIN is a dedicated DNS suffix without scheme, port or slash.
  HX_HOME_IMAGE names the image. HX_CONTROL_PORT is the loopback HTTP port.
  Terminate HTTPS at a private ingress for accounts and all home subdomains.
  Preserve Host and Origin, disable caching, disk buffering and request
  logging, and stream responses. Never expose the controller directly.
* HX_SUPABASE_URL is the HTTPS project origin without a trailing slash.
  HX_SUPABASE_PUBLISHABLE_KEY is the public client key. Enable email OTP
  with the token in both new-user and returning-user templates. Use a
  separate test project. Do not install an admin key on any home.
* Optional HX_PUSH_RELAY_URL points to the HTTPS wake endpoint. Use a
  memory-backed /run. Give the relay read access to the registrations
  file under HX_HOMES via a dedicated projection that follows atomic file
  replacements. It contains only SHA-256 digests binding each home credential to its paired
  push destinations. The controller refreshes these from the home on startup
  and after phone reports, including address changes.

Visit https://accounts.<domain>/ and sign in. The controller verifies the
Supabase user, derives the route from the issuer and subject, and binds
the new database offline before exposing its private Unix socket. Each
container runs the same hx-server with its own read-only root, network,
temporary memory filesystem and encrypted volume. Restart the controller
to recover the homes after a reboot or container failure.

Pair each device and paste the displayed MCP address into the agent.
Download the tar archive before deleting the home. It contains the
server backup (databases, media and manifest), unencrypted for the owner.
Deletion removes the local runtime, relay registration and encrypted
volume including the wrapped key. The identity at Supabase and copies
already downloaded or backed up elsewhere are separate. No policy for
retaining off-host copies is set here.

## Reproduce the two-person test

In a fresh disposable Linux VM with Docker bridge address 172.17.0.1 and
the dependencies above plus OpenSSL, from the repo root run
`HX_SERVER=/absolute/path/to/hx-server sh scripts/t5/fixture.sh` followed
by `sudo -n python3 -u scripts/t5/lifecycle.py`. The test image trusts
only an additional temporary test CA for the simulated issuer. The host
trust store is unchanged. The clients exercise the private ingress over
loopback HTTP with the intended HTTPS Host and Origin. Delete the VM after
the test, including the temporary auth directory and test image.

Run the controller recovery probes from the repo root with PYTHONPATH set
to accounts/hosting and HX_BIN pointing at the directory with hx-server.
Use `python3 scripts/t5/restore.py`, then `python3 scripts/t5/relay_host.py
publication` and `python3 scripts/t5/relay_host.py export`. These use a
temporary home and simulate a mount error, a failed registration write
and a slow download. A pending wake registration is retried on the next
phone report. Until the file is replaced the relay knows only the last
successfully published destinations.
