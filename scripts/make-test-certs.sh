#!/usr/bin/env bash
set -euo pipefail

out="${1:-target/test-certs}"
mkdir -p "$out"
cd "$out"

openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj "/CN=relate test CA" \
  -keyout ca.key -out ca.crt >/dev/null 2>&1
openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" \
  -keyout server.key -out server.csr >/dev/null 2>&1
printf "subjectAltName=DNS:localhost,IP:127.0.0.1\n" > san.ext
openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 3650 \
  -extfile san.ext -out server.crt >/dev/null 2>&1
openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj "/CN=untrusted" \
  -keyout other-ca.key -out other-ca.crt >/dev/null 2>&1
chmod 600 server.key
echo "certificates written to $(pwd)"
