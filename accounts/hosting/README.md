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
