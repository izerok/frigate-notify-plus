# connect-test mocks (R2 reuse, not run in R1)

M0 connection mocks (stdlib Python, kept outside this repo for now;
R2 vendors or re-implements them next to the MQTT adapter):

- Mock Frigate HTTP on :15000 (TLS variant :18971), mock channels
  (Telegram/Bark/ntfy/Gotify/Discord/Webhook) on :18080, forward/reverse
  proxy on :18081, minimal SMTP on :12525.
- Fault injection via `X-Fault` header or `?fault=`: 401/403/400/404/
  429 (Retry-After: 2)/500/503/slow3/slow12/hang/malformed/redirect.
- Snapshot endpoint 404s first N times for ids starting with `late`;
  `/api/login` sets a session cookie, `X-Need-Auth: 1` simulates
  Frigate auth-on (8971-style) 401s.
- Mini MQTT broker on :11883 with a line-protocol control port :11884
  (`clients | drop <cid> | mute <cid>`), tcp-proxy :11885, late-broker
  :11886 for reconnect/backfill scenarios.

R2 exit criteria use these for the 7/7 channel mock gate and the six
connection pitfalls (SPEC §4.3). R1 only records the inventory.
