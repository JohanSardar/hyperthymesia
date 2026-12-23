# Wake relay
Build with `cargo build -j 4 -p hx-push-relay`. Run the binary on the
operator's machine with HX_APNS_KEY pointing at the private provider key,
HX_APNS_KEY_ID, HX_APNS_TEAM_ID and the signed app's HX_APNS_TOPIC.
Set HX_PUSH_LISTEN to a loopback socket and HX_PUSH_REGISTRATIONS to a
private file with one lowercase SHA-256 hex digest per paired destination.
Generate a different high-entropy registration token per home. For each
paired phone hash the UTF-8 string `TOKEN:SANDBOX:ADDRESS` without a newline.
Use 1 for sandbox, 0 for production and the lowercase hex push address.
Replace the file atomically on enrollment, token rotation and unpairing.
The controller does this for hosted homes. For independent homes the relay
operator must receive the digests through trusted enrollment. A wake request
cannot enroll a destination. This binds a wake to the enrolled address but
does not prove physical possession of a phone to the enrollment authority.

Terminate HTTPS in front of POST /wake. Disable access, header and body logs.
Give each home only its HX_PUSH_RELAY_TOKEN and HX_PUSH_RELAY_URL (HTTPS
origin). An unconfigured home keeps the existing direct Apple path.

The only JSON fields are address (hex APNs token), sandbox (address
environment), and version (integer). The fixed app topic stays on the
relay. The registration bearer, IP, timing, destination and version can
identify repeated requests. This deliberately makes no anonymity claim.
The relay stores no wake history. It keeps Apple's provider JWT in memory.
A 204 means Apple accepted the wake, 410 means discard the stale address.
Only the phone can confirm a change.

Run `python3 scripts/t5/relay.py` after building hx, hx-server and the relay.
It captures the home request with synthetic data and exercises the real
relay's rejection paths with a disposable key. It never sends to Apple.
