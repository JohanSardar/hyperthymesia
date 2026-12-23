"""One encrypted Linux filesystem per home. The control plane owns the mount."""

import argparse
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import subprocess
import tempfile

from cryptography.hazmat.primitives.ciphers.aead import AESGCM


class Volume:
    def __init__(self, root, name, wrapping_key):
        if not re.fullmatch("[a-z0-9-]+", name):
            raise ValueError("invalid home identifier")
        self.path = Path(root).resolve() / name
        self.cipher = self.path / "encrypted"
        self.mount = self.path / "open"
        self.wrapped = self.path / "key"
        self.context = b"hx-home-v1/" + name.encode()
        self.kms = AESGCM(wrapping_key)

    def password(self):
        data = self.wrapped.read_bytes()
        return self.kms.decrypt(data[:12], data[12:], self.context)

    @staticmethod
    def run(password, *args):
        # gocryptfs takes the passphrase through a pipe. Never include key
        # material in argv, environment, logs, or inherited server descriptors.
        subprocess.run(
            ["gocryptfs", "-q", "-passfile", "/dev/stdin", *args],
            input=password + b"\n",
            stdout=subprocess.DEVNULL,
            check=True,
        )

    def create(self):
        self.path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=self.path.parent) as tmp:
            stage = Path(tmp)
            password = secrets.token_hex(32).encode()
            nonce = secrets.token_bytes(12)
            (stage / "key").write_bytes(
                nonce + self.kms.encrypt(nonce, password, self.context)
            )
            (stage / "open").mkdir(mode=0o700)
            (stage / "encrypted").mkdir(mode=0o700)
            self.run(password, "-init", stage / "encrypted")
            # No half-created home can be served after an interrupted init.
            stage.rename(self.path)

    def unlock(self, container=False):
        password = self.password()
        if not self.mount.is_mount():
            if not self.mount.is_dir() or any(self.mount.iterdir()):
                raise RuntimeError("missing or nonempty mountpoint")
            flags = ["-allow_other"] if container else []
            self.run(password, *flags, self.cipher, self.mount)
        if not self.mount.is_mount():
            raise RuntimeError("home is not mounted")
        self.check_mount()
        return self.mount

    def check_mount(self):
        current = json.loads(
            subprocess.check_output(
                [
                    "findmnt",
                    "--json",
                    "--mountpoint",
                    self.mount,
                    "--output",
                    "FSTYPE,SOURCE",
                ]
            )
        )["filesystems"]
        if current != [{"fstype": "fuse.gocryptfs", "source": str(self.cipher)}]:
            raise RuntimeError("unexpected filesystem at home mountpoint")

    def lock(self):
        if self.mount.is_mount():
            self.check_mount()
            subprocess.run(
                [
                    "fusermount3" if shutil.which("fusermount3") else "fusermount",
                    "-u",
                    self.mount,
                ],
                check=True,
            )

    def destroy(self):
        self.lock()
        if self.mount.is_mount():
            raise RuntimeError("refusing to remove a mounted home")
        self.wrapped.unlink(missing_ok=True)
        shutil.rmtree(self.path)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("operation", choices=["create", "unlock", "lock"])
    parser.add_argument("root", type=Path)
    parser.add_argument("name")
    args = parser.parse_args()
    volume = Volume(
        args.root, args.name, Path(os.environ["HX_WRAPPING_KEY_FILE"]).read_bytes()
    )
    if args.operation == "create":
        volume.create()
    elif args.operation == "unlock":
        print(volume.unlock())
    else:
        volume.lock()


if __name__ == "__main__":
    main()
