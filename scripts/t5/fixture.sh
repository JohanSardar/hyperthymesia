#!/bin/sh
# Disposable Linux VM only, run from the repo root. No test CA on the host.
set -eu
umask 077
: "${HX_SERVER:?set HX_SERVER to the Linux musl binary}"
mkdir auth
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -keyout auth/key \
  -out auth/cert.crt -subj /CN=synthetic -addext 'basicConstraints=critical,CA:TRUE' 2>/dev/null
openssl req -new -newkey rsa:2048 -nodes -keyout auth/leaf.key \
  -out auth/leaf.csr -subj /CN=synthetic 2>/dev/null
printf 'subjectAltName=IP:172.17.0.1\nbasicConstraints=critical,CA:FALSE\n' >auth/leaf.ext
openssl x509 -req -in auth/leaf.csr -CA auth/cert.crt -CAkey auth/key \
  -CAcreateserial -out auth/leaf.crt -days 2 -extfile auth/leaf.ext
context=$(mktemp -d)
trap 'rm -rf "$context"' EXIT
cp accounts/hosting/Dockerfile accounts/hosting/start.sh accounts/hosting/export.sh "$context/"
cp "$HX_SERVER" "$context/hx-server"
chmod 755 "$context/"*.sh "$context/hx-server"
cp auth/cert.crt "$context/test.crt"
cat >> "$context/Dockerfile" <<'DOCKER'
USER root
COPY test.crt /usr/local/share/ca-certificates/test.crt
RUN update-ca-certificates
USER 65534:65534
DOCKER
docker build -t hx-home:test "$context"
