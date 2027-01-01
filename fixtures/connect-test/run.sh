#!/usr/bin/env bash
# Start the vendored connection mocks (stdlib Python only).
# Ports: frigate 15000, frigate-tls 18971 (needs cert args),
# channels 18080, proxy 18081, smtp 12525,
# broker 11883 (control 11884), late-broker 11886 (manual).
# The M0 spike client that drove these mocks is not vendored;
# R2's channel/MQTT tests drive them directly.
set -u
cd "$(dirname "$0")"
TMP="${TMPDIR:-/tmp}/fnp-connect-test"
mkdir -p "$TMP" logs
if [ ! -f "$TMP/cert.pem" ]; then
  openssl req -x509 -newkey rsa:2048 -nodes -days 2 \
    -keyout "$TMP/key.pem" -out "$TMP/cert.pem" \
    -subj "/CN=127.0.0.1" -addext "subjectAltName=IP:127.0.0.1" 2>/dev/null
fi
python3 mocks.py "$TMP/cert.pem" "$TMP/key.pem" > logs/mocks.log 2>&1 &
MOCKS=$!
python3 mini_broker.py 11883 > logs/broker.log 2>&1 &
BROKER=$!
trap 'kill $MOCKS $BROKER 2>/dev/null' EXIT INT TERM
sleep 1
curl -s --max-time 3 http://127.0.0.1:15000/api/version; echo " <- mock frigate up"
echo "mocks running (pids $MOCKS $BROKER); Ctrl-C to stop"
wait
