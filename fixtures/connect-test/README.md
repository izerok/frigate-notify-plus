# connect-test mocks (vendored, R2 reuse)

M0 connection mocks, now in-repo (stdlib Python, no dependencies):

- `mocks.py` — mock Frigate HTTP on :15000 (TLS variant :18971 when
  cert/key args are given), mock channels
  (Telegram/Bark/ntfy/Gotify/Discord/Webhook) on :18080,
  forward/reverse proxy on :18081, minimal SMTP on :12525.
- `mini_broker.py` — mini MQTT broker on :11883 with a line-protocol
  control port :11884 (`clients | drop <cid> | mute <cid> |
  publish <topic> <payload> | stats`); start a second instance on
  :11886 for late-broker reconnect/backfill scenarios.
- `run.sh` — starts both (generates a self-signed cert in $TMPDIR).

Fault injection via `X-Fault` header or `?fault=`: 401/403/400/404/
429 (Retry-After: 2)/500/503/slow3/slow12/hang/malformed/redirect.
Snapshot endpoint 404s first N times for ids starting with `late`;
`/api/login` sets a session cookie, `X-Need-Auth: 1` simulates
Frigate auth-on (8971-style) 401s.

R2 exit criteria use these for the 7/7 channel mock gate and the six
connection pitfalls (SPEC §4.3). The M0 spike client that originally
drove them is not vendored; R2 tests drive the mocks directly.
Mock credentials in the code (`admin`/`secret`) are test fixtures.
