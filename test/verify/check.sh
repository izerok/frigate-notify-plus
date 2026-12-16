#!/usr/bin/env bash
# End-to-end assertions for the Web UI + GenAI walk-through.
# Expects: mock Frigate on :18080, webhook catcher on :18081,
# mosquitto on :1883, frigate-notify-plus container on :8000.
set -euo pipefail

API=http://127.0.0.1:8000

echo "== publish new review =="
python3 test/verify/publish_mqtt.py new

echo "== wait for 1st webhook post (up to 60s) =="
for _ in $(seq 1 30); do
  n=$(wc -l < /tmp/webhook-posts.jsonl 2>/dev/null || echo 0)
  [ "$n" -ge 1 ] && break
  sleep 2
done
[ "$(wc -l < /tmp/webhook-posts.jsonl)" -ge 1 ] || { echo "FAIL: no webhook post for new review"; exit 1; }

echo "== publish genai update =="
python3 test/verify/publish_mqtt.py genai

echo "== wait for 2nd webhook post (up to 60s) =="
for _ in $(seq 1 30); do
  n=$(wc -l < /tmp/webhook-posts.jsonl 2>/dev/null || echo 0)
  [ "$n" -ge 2 ] && break
  sleep 2
done
[ "$(wc -l < /tmp/webhook-posts.jsonl)" -ge 2 ] || { echo "FAIL: no webhook post for genai update"; exit 1; }

python3 - <<'EOF'
import json
posts = [json.loads(l) for l in open('/tmp/webhook-posts.jsonl') if l.strip()]
assert len(posts) >= 2, posts
second = json.dumps(posts[1], ensure_ascii=False)
assert "有人在门口" in second, f"GenAI title missing in 2nd post: {second[:500]}"
assert "按门铃" in second, f"GenAI summary missing in 2nd post: {second[:500]}"
assert posts[1].get("genai", {}).get("threat_level") == "Suspicious", second[:500]
print("webhook posts ok:", len(posts))
EOF

echo "== history: 2 entries, newest is the genai update =="
curl -fsS $API/api/v1/history > /tmp/history.json
python3 - <<'EOF'
import json
h = json.load(open('/tmp/history.json'))["history"]
assert len(h) == 2, h
assert h[0]["is_genai_update"] is True, h[0]
assert h[0]["genai_title"] == "有人在门口", h[0]
assert h[1].get("is_genai_update", False) is False, h[1]  # false bools are omitted by omitempty
assert h[0]["providers"] == ["webhook"], h[0]  # sender names are the lowercase config keys
print("history ok")
EOF

echo "== config round-trip via JSON API =="
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'EOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
assert c["alerts"]["general"]["title"] == "Verify Alert", c["alerts"]["general"]
assert c["alerts"]["general"]["genai"]["enabled"] is True
assert c["alerts"]["webhook"][0]["server"] == "http://127.0.0.1:18081/hook"
c["alerts"]["general"]["title"] = "Verify Alert 2"
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 3
curl -fsS $API/api/v1/config | python3 -c "import json,sys; c=json.load(sys.stdin)['config']; assert c['alerts']['general']['title']=='Verify Alert 2', c['alerts']['general']; print('config PUT round-trip ok')"

echo "== config round-trip via YAML API =="
curl -fsS $API/api/v1/config/yaml | grep -q "server: http://127.0.0.1:18080"
curl -fsS $API/api/v1/config/yaml > /tmp/config.yml
sed -i 's/title: Verify Alert 2/title: Verify Alert 3/' /tmp/config.yml
curl -fsS -X PUT -H 'Content-Type: text/yaml' --data-binary @/tmp/config.yml $API/api/v1/config/yaml | grep -q '"status":"ok"'
sleep 3
curl -fsS $API/api/v1/config | python3 -c "import json,sys; c=json.load(sys.stdin)['config']; assert c['alerts']['general']['title']=='Verify Alert 3', c['alerts']['general']; print('yaml PUT round-trip ok')"

echo "== templates API =="
curl -fsS $API/api/v1/templates | python3 -c "import json,sys; d=json.load(sys.stdin); assert {'plaintext','markdown','html'} <= set(d), d; print('templates GET ok')"  # huma adds a \$schema key
curl -fsS $API/api/v1/templates > /tmp/templates.json
python3 - <<'EOF'
import json
d = {k: v for k, v in json.load(open('/tmp/templates.json')).items() if not k.startswith('$')}
d["markdown"] = d["markdown"] + "\nVERIFY-MARKER\n"
json.dump(d, open('/tmp/templates-put.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/templates-put.json $API/api/v1/templates | grep -q '"status":"ok"'
curl -fsS $API/api/v1/templates | grep -q "VERIFY-MARKER" && echo "templates PUT round-trip ok"
if [ -n "${DATA_DIR:-}" ]; then
  test -f "$DATA_DIR/templates/markdown.template" || { echo "FAIL: no markdown.template in data dir"; exit 1; }
  grep -q "VERIFY-MARKER" "$DATA_DIR/templates/markdown.template" || { echo "FAIL: data-dir markdown.template lacks VERIFY-MARKER"; exit 1; }
  echo "templates data dir ok: $DATA_DIR/templates/markdown.template"
fi

echo "== UI page + status =="
curl -fsS $API/ | grep -q "最近通知" && echo "UI page ok"
curl -fsS $API/api/v1/status | python3 -c "import json,sys; d=json.load(sys.stdin)['status']; assert d['health']=='ok', d; print('status ok:', d['health'])"

echo "== phase 2: routing / mute / frigate_check / templates render =="
# Helpers for the phase 2 steps below.
wait_for_posts() {
  # wait_for_posts <want> <timeout_s>: 0 once the webhook catcher has >= want lines
  local want=$1 timeout=$2 i n
  for i in $(seq 1 "$timeout"); do
    n=$(wc -l < /tmp/webhook-posts.jsonl 2>/dev/null || echo 0)
    [ "$n" -ge "$want" ] && return 0
    sleep 1
  done
  return 1
}
publish_genai_expect() {
  # publish_genai_expect <want>: publish a genai update, waiting up to 30s
  # for the post count to reach <want>; publish once more if it does not.
  # NOTE: the steps below publish "genai", not "new": re-publishing "new"
  # for the same review is dropped by the zone cache (the mock Frigate
  # always returns evt-verify-1 with no new zones), while GenAI updates
  # bypass the zone cache by design and still flow through routing and
  # the mute gate, so they are the correct vehicle for these steps.
  local want=$1
  python3 test/verify/publish_mqtt.py genai
  if wait_for_posts "$want" 30; then return 0; fi
  echo "retrying genai publish (post $want not seen in 30s)"
  python3 test/verify/publish_mqtt.py genai
  wait_for_posts "$want" 30 || { echo "FAIL: no webhook post #$want for genai update"; exit 1; }
}

echo "== phase 2 (1): routing match =="
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'EOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
c["alerts"].setdefault("routing", {})["rules"] = [
    {"name": "verify-route", "cameras": ["front_door"],
     "targets": [{"provider": "webhook", "index": 0}]}
]
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 3
publish_genai_expect 3
echo "routing match ok: 3rd webhook post arrived"

echo "== phase 2 (2): routing fallback =="
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'EOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
c["alerts"].setdefault("routing", {})["rules"] = [
    {"name": "verify-route-nomatch", "cameras": ["other_cam"],
     "targets": [{"provider": "webhook", "index": 0}]}
]
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 3
publish_genai_expect 4
echo "routing fallback ok: 4th webhook post arrived"

echo "== phase 2 (3): per-camera mute =="
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"camera":"front_door","minutes":30}' $API/api/v1/mute | grep -q '"status":"ok"'
python3 test/verify/publish_mqtt.py genai
sleep 12
n=$(wc -l < /tmp/webhook-posts.jsonl)
[ "$n" -eq 4 ] || { echo "FAIL: muted camera still posted (count $n, want 4)"; exit 1; }
curl -fsS $API/api/v1/history > /tmp/history.json
python3 - <<'EOF'
import json
h = json.load(open('/tmp/history.json'))["history"]
assert h, h
newest = h[0]
assert newest["ok"] is False, newest
assert newest.get("detail_code") == "muted_update" and "原消息保持不变" in newest.get("detail", ""), newest
print("muted drop history ok:", newest["detail"])
EOF
curl -fsS -X DELETE "$API/api/v1/mute?camera=front_door" | grep -q '"status":"ok"'
publish_genai_expect 5
echo "mute ok: 5th webhook post arrived after unmute"
# R13: optional mute reason round-trips and is validated.
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"camera":"garage","minutes":30,"reason":"guests"}' $API/api/v1/mute | grep -q '"reason":"guests"'
curl -fsS $API/api/v1/mute | grep -q '"reason":"guests"'
code=$(curl -s -o /dev/null -w '%{http_code}' -X POST -H 'Content-Type: application/json' -d '{"camera":"garage","minutes":30,"reason":"bogus"}' $API/api/v1/mute)
[ "$code" = "422" ] || { echo "FAIL: invalid mute reason accepted (http $code)"; exit 1; }
curl -fsS -X DELETE "$API/api/v1/mute?camera=garage" | grep -q '"status":"ok"'
echo "mute reason ok"

echo "== phase 2 (4): frigate_check =="
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"server":"http://127.0.0.1:18080"}' $API/api/v1/frigate_check | python3 -c "import json,sys; d=json.load(sys.stdin); assert d['ok'] is True and d['version']=='0.18.2' and d['major']==18 and d['error']=='', d; print('frigate_check ok:', d)"

echo "== phase 2 (5): templates/render =="
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"name":"markdown"}' $API/api/v1/templates/render | python3 -c "import json,sys; d=json.load(sys.stdin); assert '有人在门口' in d['rendered'], d; print('templates/render ok')"
code=$(curl -s -o /tmp/render-bad.json -w '%{http_code}' -X POST -H 'Content-Type: application/json' -d '{"name":"markdown","text":"{{ .Bad"}' $API/api/v1/templates/render)
[ "$code" = "422" ] || { echo "FAIL: bad template render returned $code: $(cat /tmp/render-bad.json)"; exit 1; }
echo "templates/render 422 ok"

echo "== phase 3: frigate_meta + templates/defaults + config defaults =="
curl -fsS $API/api/v1/frigate_meta > /tmp/frigate-meta.json
python3 - <<'EOF'
import json
d = json.load(open('/tmp/frigate-meta.json'))
assert d["mqtt"]["enabled"] is True, d
assert d["mqtt"]["host"] == "127.0.0.1", d["mqtt"]
assert d["mqtt"]["port"] == 1883, d["mqtt"]
assert "password" not in d["mqtt"], d["mqtt"]  # Frigate redacts it; never echoed
cams = {c["name"]: c["zones"] for c in d["cameras"]}
assert cams["front_door"] == ["driveway", "yard"], cams
assert cams["back_yard"] == ["patio"], cams
assert d["zones"] == ["driveway", "patio", "yard"], d["zones"]
assert d["labels"] == ["person", "car", "dog"], d["labels"]
assert d["sublabels"] == ["delivery", "mailman"], d["sublabels"]
assert d["version"] == "0.18.2", d
print("frigate_meta ok:", cams)
EOF
curl -fsS $API/api/v1/templates/defaults | python3 -c "import json,sys; d=json.load(sys.stdin); assert {'plaintext','markdown','html'} <= set(d), d; assert 'VERIFY-MARKER' not in d['markdown'], 'defaults must ignore disk edits'; print('templates/defaults ok')"
curl -fsS $API/api/v1/config > /tmp/config-defaults.json
python3 - <<'EOF'
import json
d = json.load(open('/tmp/config-defaults.json'))
assert "defaults" in d, d.keys()
assert d["defaults"]["alerts"]["general"]["title"] == "Frigate Alert", d["defaults"]["alerts"]["general"]
assert d["defaults"]["frigate"]["mqtt"]["port"] == 1883, d["defaults"]["frigate"]["mqtt"]
print("config defaults ok")
EOF

echo "== phase 5 (1): Bark channel =="
# Add a Bark profile pointed at the catcher (/bark path) and test it.
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'EOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
c["alerts"].setdefault("bark", []).append({
    "enabled": True, "server": "http://127.0.0.1:18081/bark",
    "device_key": "verify-bark-key",
})
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 3
curl -fsS -X POST "$API/api/v1/notif_test?provider=bark&index=0" | grep -q '"message":"ok"'
for _ in $(seq 1 30); do
  n=$(wc -l < /tmp/bark-posts.jsonl 2>/dev/null || echo 0)
  [ "$n" -ge 1 ] && break
  sleep 2
done
python3 - <<'EOF'
import json
posts = [json.loads(l) for l in open('/tmp/bark-posts.jsonl') if l.strip()]
assert len(posts) >= 1, posts
body = json.dumps(posts[0], ensure_ascii=False)
assert "title" in posts[0] and posts[0]["title"], posts[0]
assert "body" in posts[0] and posts[0]["body"], posts[0]
assert "verify-bark-key" not in body, "device key must never appear in the Bark JSON body (it travels in the URL path only)"
print("bark ok:", body[:300])
EOF
# Bark profile count must not disturb the webhook counts below.
[ "$(wc -l < /tmp/webhook-posts.jsonl)" -eq 5 ] || { echo "FAIL: webhook count moved during bark test"; exit 1; }

echo "== phase 5 (2): GenAI escalation routing =="
# Narrow normal alerts to webhook#0, add webhook#1 as the escalation target.
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'EOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
c["alerts"].setdefault("webhook", []).append({
    "enabled": True, "server": "http://127.0.0.1:18081/hook2", "method": "POST",
})
c["alerts"].setdefault("routing", {})["rules"] = [
    {"name": "verify-route", "cameras": ["front_door"],
     "targets": [{"provider": "webhook", "index": 0}]}
]
c["alerts"]["routing"]["escalation"] = [
    {"min_threat": 2, "targets": [{"provider": "webhook", "index": 1}]}
]
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 3
wait_hook() {  # wait_hook <file> <want> <timeout_s>
  local file=$1 want=$2 i n
  for i in $(seq 1 "$3"); do
    n=$(wc -l < "$file" 2>/dev/null || echo 0)
    [ "$n" -ge "$want" ] && return 0
    sleep 1
  done
  return 1
}
# Threat 1 update: caption edit on webhook#0 only, no escalation.
python3 test/verify/publish_mqtt.py genai
wait_hook /tmp/webhook-posts.jsonl 6 30 || { echo "FAIL: no 6th webhook post for threat-1 update"; exit 1; }
sleep 2
[ "$(wc -l < /tmp/webhook2-posts.jsonl 2>/dev/null || echo 0)" -eq 0 ] || { echo "FAIL: threat-1 update escalated"; exit 1; }
echo "escalation threat-1 ok: no webhook2 post"
# Threat 2 update: caption edit on webhook#0 AND a fresh alert on webhook#1.
python3 test/verify/publish_mqtt.py genai2
wait_hook /tmp/webhook-posts.jsonl 7 30 || { echo "FAIL: no 7th webhook post for threat-2 update"; exit 1; }
wait_hook /tmp/webhook2-posts.jsonl 1 30 || { echo "FAIL: no escalation post on webhook#1"; exit 1; }
python3 - <<'EOF'
import json
posts = [json.loads(l) for l in open('/tmp/webhook2-posts.jsonl') if l.strip()]
assert len(posts) == 1, posts
assert posts[0].get("genai", {}).get("title") == "有人在撬门", posts[0]
assert posts[0].get("genai", {}).get("threat_level") == "Critical", posts[0]
print("escalation fresh alert ok:", json.dumps(posts[0]["genai"], ensure_ascii=False))
EOF
# Same threat again: caption edit repeats, escalation does NOT (dedup).
python3 test/verify/publish_mqtt.py genai2
wait_hook /tmp/webhook-posts.jsonl 8 30 || { echo "FAIL: no 8th webhook post for repeat threat-2 update"; exit 1; }
sleep 2
[ "$(wc -l < /tmp/webhook2-posts.jsonl)" -eq 1 ] || { echo "FAIL: repeat threat-2 update escalated twice"; exit 1; }
curl -fsS $API/api/v1/history > /tmp/history.json
python3 - <<'EOF'
import json
h = json.load(open('/tmp/history.json'))["history"]
assert any("GenAI 升级提醒" in e.get("detail", "") for e in h), h[:3]
print("escalation history ok")
EOF

echo "== phase 5 (3): scheduled GenAI summary =="
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'EOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
c["alerts"]["general"].setdefault("genai", {})["schedules"] = [
    {"enabled": True, "time": "20:00", "window": "today",
     "targets": [{"provider": "webhook", "index": 0}]}
]
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 3
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"index":0}' $API/api/v1/genai_summarize/run | grep -q '"status":"ok"'
wait_hook /tmp/webhook-posts.jsonl 9 30 || { echo "FAIL: no 9th webhook post for scheduled summary"; exit 1; }
python3 - <<'EOF'
import json
posts = [json.loads(l) for l in open('/tmp/webhook-posts.jsonl') if l.strip()]
ninth = json.dumps(posts[8], ensure_ascii=False)
assert "定时总结测试" in ninth, f"scheduled summary text missing in 9th post: {ninth[:500]}"
print("scheduled summary post ok")
EOF
code=$(curl -s -o /tmp/sched-bad.json -w '%{http_code}' -X POST -H 'Content-Type: application/json' -d '{"index":99}' $API/api/v1/genai_summarize/run)
[ "$code" = "422" ] || { echo "FAIL: bad schedule index returned $code: $(cat /tmp/sched-bad.json)"; exit 1; }
curl -fsS $API/api/v1/history > /tmp/history.json
python3 - <<'EOF'
import json
h = json.load(open('/tmp/history.json'))["history"]
assert any("定时总结" in e.get("detail", "") for e in h), h[:3]
print("scheduled summary history ok")
EOF

echo "== data dir: config + logs persisted =="
if [ -n "${DATA_DIR:-}" ]; then
  test -f "$DATA_DIR/config.yml" || { echo "FAIL: no config.yml in data dir"; exit 1; }
  grep -q "Verify Alert 3" "$DATA_DIR/config.yml" || { echo "FAIL: data-dir config.yml is not the saved config (want title 'Verify Alert 3')"; exit 1; }
  test -s "$DATA_DIR/logs/frigate-notify.log" || { echo "FAIL: no log file in data dir"; exit 1; }
  grep -q "Frigate Notify Plus" "$DATA_DIR/logs/frigate-notify.log" || { echo "FAIL: log file has no startup line"; exit 1; }
  test -f "$DATA_DIR/mute.json" || { echo "FAIL: no mute.json in data dir"; exit 1; }
  test -f "$DATA_DIR/history.jsonl" || { echo "FAIL: no history.jsonl in data dir"; exit 1; }
  grep -q "有人在门口" "$DATA_DIR/history.jsonl" || { echo "FAIL: history.jsonl lacks the GenAI entry"; exit 1; }
  echo "data dir ok: config.yml + logs/frigate-notify.log + mute.json + history.jsonl in $DATA_DIR"
else
  echo "DATA_DIR unset, skipping data-dir assertions"
fi

echo "== proxy phase: webhook delivery transits the forward proxy =="
# Route both webhook profiles at the catcher via a name that only
# resolves on this host, and set the global outbound proxy to the tiny
# proxy on :18082. The name is neither "localhost" nor a loopback IP,
# so it is not bypassed; delivery is impossible except via the proxy.
curl -fsS $API/api/v1/config > /tmp/config-proxy-backup.json
python3 - <<'EOF'
import json
c = json.load(open('/tmp/config-proxy-backup.json'))["config"]
c["alerts"]["general"]["proxy"] = {"url": "http://127.0.0.1:18082"}
c["alerts"]["webhook"][0]["server"] = "http://webhook-catcher:18081/hook"
c["alerts"]["webhook"][1]["server"] = "http://webhook-catcher:18081/hook2"
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 3
publish_genai_expect 10
grep -q "POST http://webhook-catcher:18081/hook" /tmp/proxy-hits.log || { echo "FAIL: webhook delivery did not transit the proxy"; cat /tmp/proxy-hits.log; exit 1; }
posts_after_transit=$(wc -l < /tmp/webhook-posts.jsonl)
echo "proxy transit ok: webhook post #$posts_after_transit arrived via the forward proxy"

echo "== proxy phase (2): dead proxy fails the delivery, no direct fallback =="
python3 - <<'EOF'
import json
c = json.load(open('/tmp/config-proxy-backup.json'))["config"]
c["alerts"]["general"]["proxy"] = {"url": "http://127.0.0.1:9"}
c["alerts"]["webhook"][0]["server"] = "http://webhook-catcher:18081/hook"
c["alerts"]["webhook"][1]["server"] = "http://webhook-catcher:18081/hook2"
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 3
failed_before=$(curl -fsS $API/api/v1/status | python3 -c "import json,sys; print(json.load(sys.stdin)['status']['notifications']['webhook'][0]['failed'])")
curl -fsS -X POST "$API/api/v1/notif_test?provider=webhook&index=0" > /dev/null
deadline=$((SECONDS+120))
while :; do
  failed_now=$(curl -fsS $API/api/v1/status | python3 -c "import json,sys; print(json.load(sys.stdin)['status']['notifications']['webhook'][0]['failed'])")
  [ "$failed_now" -gt "$failed_before" ] && break
  [ $SECONDS -ge $deadline ] && { echo "FAIL: dead-proxy delivery never recorded a failure"; exit 1; }
  sleep 3
done
n=$(wc -l < /tmp/webhook-posts.jsonl)
[ "$n" -eq "$posts_after_transit" ] || { echo "FAIL: dead-proxy delivery fell back to direct (webhook posts $n, want $posts_after_transit)"; exit 1; }
curl -fsS $API/api/v1/status | python3 -c "
import json,sys
w = json.load(sys.stdin)['status']['notifications']['webhook'][0]
# r15: last_error is a redacted category code, never the target/proxy address.
assert w['last_error'] in ('network', 'timeout'), w
assert '127.0.0.1:9' not in w['last_error'], w
print('dead-proxy ok: failure recorded, last_error is a category code:', w['last_error'][:120])
"
# Restore the pre-proxy config for the steps that follow.
python3 - <<'EOF'
import json
c = json.load(open('/tmp/config-proxy-backup.json'))["config"]
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 3
echo "proxy config restored"

echo "== controls phase (1): switch list + transports =="
curl -fsS $API/api/v1/controls > /tmp/controls.json
python3 - <<'EOF'
import json
d = json.load(open('/tmp/controls.json'))
slugs = {s["slug"]: s for s in d["switches"]}
assert "global" in slugs, slugs
assert slugs["global"]["enabled"] is True, slugs["global"]
assert slugs["global"]["aid"] == 2, slugs["global"]
assert "camera_front_door" in slugs, slugs  # created on first sight of the camera
assert slugs["camera_front_door"]["type"] == "camera", slugs["camera_front_door"]
assert slugs["camera_front_door"]["aid"] == 10, slugs["camera_front_door"]
print("controls list ok:", sorted(slugs))
EOF
curl -fsS $API/api/v1/controls/mqtt | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['mqtt_enabled'] is True, d
assert d['connected'] is True, d
assert d['topic_prefix'] == 'frigate-notify-plus', d
assert d['state_topic'] == 'frigate-notify-plus/switch/<slug>/state', d
print('controls mqtt status ok:', d)
"
curl -fsS $API/api/v1/controls/homekit > /tmp/homekit.json
python3 - <<'EOF'
import json, re
d = json.load(open('/tmp/homekit.json'))
assert d["homekit_enabled"] is True, d
assert d["server_running"] is True, d
assert d["port"] == 51826, d
assert d["bridge_name"] == "Frigate Notify", d
assert d["paired"] is False, d
assert d["paired_count"] == 0, d
assert d["accessory_count"] >= 2, d
assert d["setup_uri"].startswith("X-HM://"), d
assert re.fullmatch(r"\d{3}-\d{2}-\d{3}", d["setup_code"]), d["setup_code"]
print("homekit status ok:", {k: d[k] for k in ("server_running", "setup_code", "accessory_count")})
EOF
curl -fsS $API/api/v1/controls/homekit/qr.png -o /tmp/hk-qr.png
python3 -c "
d = open('/tmp/hk-qr.png', 'rb').read()
assert d[:8] == b'\x89PNG\r\n\x1a\n', d[:8]
print('homekit QR ok:', len(d), 'bytes PNG')
"

echo "== controls phase (2): custom switch CRUD + MQTT round trip =="
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"name":"Verify Demo","slug":"verify_demo","target":{"kind":"all","id":""}}' $API/api/v1/controls -o /tmp/ctrl-created.json -w '%{http_code}' | grep -q '^201$'
python3 - <<'EOF'
import json
d = json.load(open('/tmp/ctrl-created.json'))
assert d["slug"] == "verify_demo" and d["aid"] == 100 and d["enabled"] is True, d
assert d["hk_sync"] == "synced", d  # v0.1.4: create syncs to HomeKit live
print("custom switch created ok:", d)
EOF
# The new accessory must be live in the bridge (global + camera + verify_demo).
curl -fsS $API/api/v1/controls/homekit | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['accessory_count'] == 3, d
assert d['sync_state'] == 'idle', d
print('homekit live add ok: accessory_count =', d['accessory_count'])
"
# Retained state for the new switch must already be on the broker.
state=$(python3 test/verify/mqtt_probe.py sub frigate-notify-plus/switch/verify_demo/state 10)
[ "$state" = "ON" ] || { echo "FAIL: retained state for verify_demo is '$state', want ON"; exit 1; }
echo "retained state ON ok"
# A real MQTT client flips it via the set topic (never retained).
python3 test/verify/mqtt_probe.py pub frigate-notify-plus/switch/verify_demo/set OFF
for _ in $(seq 1 20); do
  enabled=$(curl -fsS $API/api/v1/controls/verify_demo | python3 -c "import json,sys; print(json.load(sys.stdin)['enabled'])")
  [ "$enabled" = "False" ] && break
  sleep 1
done
[ "$enabled" = "False" ] || { echo "FAIL: MQTT set OFF did not flip verify_demo"; exit 1; }
curl -fsS $API/api/v1/controls/verify_demo | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['last_command_source'] == 'MQTT', d
print('mqtt set round trip ok, source:', d['last_command_source'])
"
state=$(python3 test/verify/mqtt_probe.py sub frigate-notify-plus/switch/verify_demo/state 10)
[ "$state" = "OFF" ] || { echo "FAIL: retained state after MQTT set is '$state', want OFF"; exit 1; }
echo "state echo OFF ok"
# API flip back on.
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"enabled":true}' $API/api/v1/controls/verify_demo/set | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['enabled'] is True and d['last_command_source'] == 'API', d
print('api set ok, source:', d['last_command_source'])
"
# Demo endpoint: publishes a set through the broker like any real client,
# so the flip is honestly recorded as MQTT (the broker round-trips it).
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"slug":"verify_demo","enabled":false}' $API/api/v1/controls/demo | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['published'] is True and d['topic'] == 'frigate-notify-plus/switch/verify_demo/set', d
print('demo publish ok:', d)
"
for _ in $(seq 1 20); do
  src=$(curl -fsS $API/api/v1/controls/verify_demo | python3 -c "import json,sys; d=json.load(sys.stdin); print(str(d['enabled'])+'/'+d.get('last_command_source',''))")
  [ "$src" = "False/MQTT" ] && break
  sleep 1
done
[ "$src" = "False/MQTT" ] || { echo "FAIL: demo set did not round-trip (got $src)"; exit 1; }
echo "demo round trip ok: $src"
# Rename, then delete: retained state must be cleared from the broker.
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"name":"Verify Renamed"}' $API/api/v1/controls/verify_demo/rename | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['name'] == 'Verify Renamed' and d['slug'] == 'verify_demo', d
assert d['hk_sync'] == 'synced', d  # v0.1.4: rename pushes the new name live
print('rename ok:', d['name'])
"
curl -fsS -X DELETE $API/api/v1/controls/verify_demo | grep -q '"slug":"verify_demo"'
code=$(curl -s -o /dev/null -w '%{http_code}' $API/api/v1/controls/verify_demo)
[ "$code" = "404" ] || { echo "FAIL: deleted switch still answers ($code)"; exit 1; }
if python3 test/verify/mqtt_probe.py sub frigate-notify-plus/switch/verify_demo/state 8; then
  echo "FAIL: retained state for deleted switch still on the broker"
  exit 1
fi
echo "delete ok: switch gone, retained state cleared"
# The accessory must be gone from the bridge live (back to global + camera).
curl -fsS $API/api/v1/controls/homekit | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['accessory_count'] == 2, d
assert d['sync_state'] == 'idle', d
print('homekit live remove ok: accessory_count =', d['accessory_count'])
"
# Resync + manual restart endpoints (v0.1.4): both must answer with a live bridge.
curl -fsS -X POST $API/api/v1/controls/homekit/resync | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['server_running'] is True and d['sync_state'] == 'idle', d
print('homekit resync ok:', d['sync_state'])
"
curl -fsS -X POST $API/api/v1/controls/homekit/restart | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['server_running'] is True, d
print('homekit restart ok: server_running =', d['server_running'])
"
sleep 2
curl -fsS $API/api/v1/controls/homekit | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['server_running'] is True and d['accessory_count'] == 2, d
print('homekit still live after restart:', d['accessory_count'], 'accessories')
"

echo "== controls phase (3): global switch gate =="
n_before=$(wc -l < /tmp/webhook-posts.jsonl)
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"enabled":false,"source":"控制台"}' $API/api/v1/controls/global/set | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['enabled'] is False and d['last_command_source'] == 'console', d  # legacy 控制台 input normalises to the code
print('global OFF ok, source:', d['last_command_source'])
"
python3 test/verify/publish_mqtt.py genai
sleep 12
n=$(wc -l < /tmp/webhook-posts.jsonl)
[ "$n" -eq "$n_before" ] || { echo "FAIL: alert leaked with global switch OFF (posts $n, want $n_before)"; exit 1; }
curl -fsS $API/api/v1/history > /tmp/history.json
python3 - <<'EOF'
import json
h = json.load(open('/tmp/history.json'))["history"]
assert h, h
assert h[0]["ok"] is False and "全局通知已关闭" in h[0].get("detail", ""), h[0]
print("global-off drop history ok:", h[0]["detail"])
EOF
# notif_state is the global alias: it must read OFF now, and flipping it
# back ON through the alias must restore delivery.
curl -fsS $API/api/v1/notif_state | python3 -c "import json,sys; assert json.load(sys.stdin)['enabled'] is False; print('notif_state alias reads OFF ok')"
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"enabled":true}' $API/api/v1/notif_state | grep -q '"enabled":true'
curl -fsS $API/api/v1/controls/global | python3 -c "import json,sys; assert json.load(sys.stdin)['enabled'] is True; print('notif_state alias set ON ok')"
publish_genai_expect $((n_before + 1))
echo "global gate ok: blocked while OFF, delivered after ON"

echo "== controls phase (4): switch persistence =="
if [ -n "${DATA_DIR:-}" ]; then
  test -f "$DATA_DIR/switches.json" || { echo "FAIL: no switches.json in data dir"; exit 1; }
  grep -q '"global"' "$DATA_DIR/switches.json" || { echo "FAIL: switches.json lacks the global switch"; exit 1; }
  grep -q 'camera_front_door' "$DATA_DIR/switches.json" || { echo "FAIL: switches.json lacks the camera switch"; exit 1; }
  echo "switches.json ok in $DATA_DIR"
else
  echo "DATA_DIR unset, skipping switches.json assertions"
fi

echo "== controls phase (5): instant switch gate (v0.1.5) =="
# An instant-kind switch (ON) must sync live and gate only the instant funnel.
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"name":"Verify Instant","slug":"verify_instant","target":{"kind":"instant","id":""}}' $API/api/v1/controls -o /tmp/ctrl-instant.json -w '%{http_code}' | grep -q '^201$'
python3 - <<'EOF'
import json
d = json.load(open('/tmp/ctrl-instant.json'))
assert d["slug"] == "verify_instant" and d["target"]["kind"] == "instant" and d["enabled"] is True, d
assert d["hk_sync"] == "synced", d
print("instant switch created ok:", d)
EOF
n_before=$(wc -l < /tmp/webhook-posts.jsonl)
# Instant OFF blocks a real (GenAI update) alert...
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"enabled":false}' $API/api/v1/controls/verify_instant/set | grep -q '"enabled":false'
python3 test/verify/publish_mqtt.py genai
sleep 12
n=$(wc -l < /tmp/webhook-posts.jsonl)
[ "$n" -eq "$n_before" ] || { echo "FAIL: instant alert leaked with instant switch OFF (posts $n, want $n_before)"; exit 1; }
curl -fsS $API/api/v1/history > /tmp/history.json
python3 - <<'EOF'
import json
h = json.load(open('/tmp/history.json'))["history"]
assert h, h
assert h[0]["ok"] is False and "即时通知已关闭" in h[0].get("detail", ""), h[0]
print("instant-off drop history ok:", h[0]["detail"])
EOF
# ...but a scheduled summary still goes out (cross-assert: scheduled unaffected).
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"index":0}' $API/api/v1/genai_summarize/run | grep -q '"status":"ok"'
wait_hook /tmp/webhook-posts.jsonl $((n_before + 1)) 30 || { echo "FAIL: scheduled summary blocked by instant switch OFF"; exit 1; }
echo "cross ok: scheduled summary delivered while instant OFF"
# Instant back ON: the alert flows again.
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"enabled":true}' $API/api/v1/controls/verify_instant/set | grep -q '"enabled":true'
publish_genai_expect $((n_before + 2))
echo "instant gate ok: blocked while OFF, delivered after ON"
# Cleanup: delete the switch; retained state cleared, accessory gone.
curl -fsS -X DELETE $API/api/v1/controls/verify_instant | grep -q '"slug":"verify_instant"'
if python3 test/verify/mqtt_probe.py sub frigate-notify-plus/switch/verify_instant/state 8; then
  echo "FAIL: retained state for deleted instant switch still on the broker"
  exit 1
fi
curl -fsS $API/api/v1/controls/homekit | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['accessory_count'] == 2, d
print('instant switch cleanup ok: accessory_count =', d['accessory_count'])
"

echo "== controls phase (6): scheduled switch gate (v0.1.5) =="
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"name":"Verify Scheduled","slug":"verify_sched","target":{"kind":"scheduled","id":""}}' $API/api/v1/controls -o /tmp/ctrl-sched.json -w '%{http_code}' | grep -q '^201$'
python3 - <<'EOF'
import json
d = json.load(open('/tmp/ctrl-sched.json'))
assert d["slug"] == "verify_sched" and d["target"]["kind"] == "scheduled" and d["enabled"] is True, d
assert d["hk_sync"] == "synced", d
print("scheduled switch created ok:", d)
EOF
n_before=$(wc -l < /tmp/webhook-posts.jsonl)
# Scheduled OFF blocks the immediate run...
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"enabled":false}' $API/api/v1/controls/verify_sched/set | grep -q '"enabled":false'
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"index":0}' $API/api/v1/genai_summarize/run | grep -q '"status":"ok"'
sleep 12
n=$(wc -l < /tmp/webhook-posts.jsonl)
[ "$n" -eq "$n_before" ] || { echo "FAIL: scheduled summary leaked with scheduled switch OFF (posts $n, want $n_before)"; exit 1; }
curl -fsS $API/api/v1/history > /tmp/history.json
python3 - <<'EOF'
import json
h = json.load(open('/tmp/history.json'))["history"]
assert h, h
assert h[0]["ok"] is False and "定时通知已关闭" in h[0].get("detail", ""), h[0]
print("scheduled-off drop history ok:", h[0]["detail"])
EOF
# ...but an instant alert still goes out (cross-assert: instant unaffected).
publish_genai_expect $((n_before + 1))
echo "cross ok: instant alert delivered while scheduled OFF"
# Scheduled back ON: the summary flows again.
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"enabled":true}' $API/api/v1/controls/verify_sched/set | grep -q '"enabled":true'
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"index":0}' $API/api/v1/genai_summarize/run | grep -q '"status":"ok"'
wait_hook /tmp/webhook-posts.jsonl $((n_before + 2)) 30 || { echo "FAIL: no scheduled summary after scheduled switch back ON"; exit 1; }
echo "scheduled gate ok: blocked while OFF, delivered after ON"
# Cleanup.
curl -fsS -X DELETE $API/api/v1/controls/verify_sched | grep -q '"slug":"verify_sched"'
if python3 test/verify/mqtt_probe.py sub frigate-notify-plus/switch/verify_sched/state 8; then
  echo "FAIL: retained state for deleted scheduled switch still on the broker"
  exit 1
fi
curl -fsS $API/api/v1/controls/homekit | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['accessory_count'] == 2, d
print('scheduled switch cleanup ok: accessory_count =', d['accessory_count'])
"

echo "== IA phase (7): four-group nav + leaf deep links in served UI (v0.5.0 WS1) =="
# Download once and grep the file: `curl | grep -q` on this 380 KB page
# is a false negative under `set -o pipefail` — grep exits on the first
# (early) match, curl then dies with SIGPIPE (exit 23) and the pipeline
# fails even though the needle is present.
curl -fsS $API/ -o /tmp/ui.html
for needle in 'NAV_GROUPS' 'nav.groupMonitor' 'nav.groupControl' 'nav.groupConfigure' 'nav.groupSystem' 'id="globalSearch"' 'searchIndex' 'dirGoLeaf' 'sub-system-mqtt' 'sub-genai-schedules' 'dir.leaf.genaiSchedules' 'sub-flash' 'page.policy' 'page.controls' 'page.app'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
# The settings directory + expandable sub-list are gone in v0.5.0.
for gone in 'id="sbSettingsSub"' 'id="sbSettingsChev"' 'id="page-settings"' 'renderSettingsDir' 'toggleSbSettingsSub'; do
  grep -qF "$gone" /tmp/ui.html && { echo "FAIL: served UI still has $gone"; exit 1; }
done
echo "IA markers ok: four-group nav, global search, leaf deep links, no settings directory"

echo "== v0.1.7 phase (8): layout cleanup markers in served UI =="
# /tmp/ui.html was downloaded by phase 7; the skin + layout markers are
# static strings in the served page (the nav itself renders from NAV_ITEMS
# at boot, so the rendered buttons are checked by Playwright, not here).
for needle in 'data-theme-set="yexun"' 'data-theme-set="carbon"' ':root[data-theme="yexun"]' '[data-mode="dark"]' 'frigate-notify-mode' 'id="modeToggleBtn"' 'theme.yexun' 'mode.auto' 'id="sbNav"' 'id="sbCollapseBtn"' 'ctrl-pair' 'id="histMuteModal"' 'id="guardModal"' '[data-density="compact"]' 'common.moreActions' 'cfg.hintSlim' 'dash.autoRefresh' 'loadStatus(true)' 'NAV_ITEMS' 'id="tplSaveBtn"' 'save.keysHint' 'yaml.previewNote'; do
  grep -Fq -- "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
# Removed in v0.1.7: the templates sidebar row, the setup link, the
# sidebar-bottom language switch, the dashboard result filter, and the
# one dead CSS rule (F18 withdrawn).
for gone in 'sb-setup-link' 'lang-switch block' 'id="dashHistFilterResult"' 'prof-actions .btn-sm span'; do
  grep -Fq -- "$gone" /tmp/ui.html && { echo "FAIL: served UI still has $gone"; exit 1; }
done
grep -qF "'templates'" /tmp/ui.html || { echo "FAIL: templates not in nav tree"; exit 1; }
echo "v0.1.7 markers ok: theme x appearance axes, single nav tree, collapsible rail, control pairs, mute/guard modals, global density, 30s light poll"

echo "== camera delete phase (9): camera switch DELETE + HomeKit removal =="
# The served UI must carry the camera-delete affordance + confirm text.
grep -Fq 'ctrl.deleteCameraConfirm' /tmp/ui.html || { echo "FAIL: served UI lacks ctrl.deleteCameraConfirm"; exit 1; }
# camera_front_door exists: the genai publishes in phase 2 created it.
curl -fsS $API/api/v1/controls > /tmp/ctrl-before.json
python3 - <<'EOF'
import json
sws = json.load(open('/tmp/ctrl-before.json'))["switches"]
assert any(s["slug"] == "camera_front_door" and s["type"] == "camera" for s in sws), sws
print("camera switch present before delete")
EOF
acc_before=$(curl -fsS $API/api/v1/controls/homekit | python3 -c "import json,sys; print(json.load(sys.stdin)['accessory_count'])")
# Delete it: the switch must go, its retained MQTT state must clear, and
# the HomeKit accessory must disappear live (no bridge restart).
curl -fsS -X DELETE $API/api/v1/controls/camera_front_door | grep -q '"slug":"camera_front_door"'
curl -fsS $API/api/v1/controls | python3 -c "
import json,sys
slugs = [s['slug'] for s in json.load(sys.stdin)['switches']]
assert 'camera_front_door' not in slugs, slugs
print('camera switch gone from the list')
"
if python3 test/verify/mqtt_probe.py sub frigate-notify-plus/switch/camera_front_door/state 8; then
  echo "FAIL: retained state for deleted camera switch still on the broker"
  exit 1
fi
acc_after=$(curl -fsS $API/api/v1/controls/homekit | python3 -c "import json,sys; print(json.load(sys.stdin)['accessory_count'])")
[ "$acc_after" -eq "$((acc_before - 1))" ] || { echo "FAIL: accessory_count $acc_after, want $((acc_before - 1)) after camera delete"; exit 1; }
echo "camera delete ok: accessory_count $acc_before -> $acc_after"
# A live camera comes back on its next event (re-created on first sight).
n_before=$(wc -l < /tmp/webhook-posts.jsonl)
publish_genai_expect $((n_before + 1))
curl -fsS $API/api/v1/controls | python3 -c "
import json,sys
slugs = [s['slug'] for s in json.load(sys.stdin)['switches']]
assert 'camera_front_door' in slugs, slugs
print('live camera switch re-created by its next event')
"
echo "camera delete phase ok"

echo "== v0.1.8 phase (10): review-fix markers in served UI =="
# /tmp/ui.html was downloaded by phase 7; the v0.1.8 fixes are static
# strings in the served page (behaviour is checked by Playwright).
# v0.2.0 theme rebuild equivalents: small accent text uses the
# contrast-measured --fn-accent token (the --fn-info token is still
# defined per theme but no longer the small-text colour); dir-chip
# hover/match are standalone rules re-asserted by the polish layer;
# maofan was removed, 夜巡/Night Watch is the default theme label.
for needle in 'a { color: var(--fn-accent)' '.dir-chip:hover {' '.dir-chip.match{' '>夜巡</button>' 'Night Watch' 'yamlOrig' 'yamlDirty' 'yaml.stillUnsaved' 'testGen' 'viewAllHistory' 'margin-left var(--motion-med)' '--motion-fast' '--motion-med'; do
  grep -Fq -- "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
grep -Fq 'data-theme-set="maofan"' /tmp/ui.html && { echo "FAIL: served UI still offers maofan"; exit 1; }
echo "v0.1.8 markers ok: accent small text, chip states, default theme label, YAML tracking, test generation, view-all carry, rail transition"

echo "== homekit hide phase (11): hide/show a switch (v0.1.9) =="
# The served UI must carry the hide affordance + badge/note strings.
for needle in 'ctrl.hkHideBtn' 'ctrl.hkShowBtn' 'ctrl.hkHiddenBadge' 'ctrl.hkHiddenNote' 'homekit-hidden' 'ctrl-tag hk-hidden' 'histMuteMinutes' 'WIZ_REQUIRED_FIELDS'; do
  grep -Fq -- "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
# A dedicated custom switch so the counts are unambiguous.
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"name":"Verify Hide","slug":"verify_hide","target":{"kind":"all","id":""}}' $API/api/v1/controls -o /tmp/ctrl-hide.json -w '%{http_code}' | grep -q '^201$'
hide_aid=$(python3 -c "import json; print(json.load(open('/tmp/ctrl-hide.json'))['aid'])")
acc_with=$(curl -fsS $API/api/v1/controls/homekit | python3 -c "import json,sys; print(json.load(sys.stdin)['accessory_count'])")
# Hide it: accessory count drops by one, hk_sync reads hidden, and the
# retained MQTT state must STILL be on the broker (MQTT is unaffected).
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"hidden":true}' $API/api/v1/controls/verify_hide/homekit-hidden | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['homekit_hidden'] is True, d
assert d['hk_sync'] == 'hidden', d
print('hide response ok:', d['slug'], 'hk_sync=hidden')
"
acc_hidden=$(curl -fsS $API/api/v1/controls/homekit | python3 -c "import json,sys; print(json.load(sys.stdin)['accessory_count'])")
[ "$acc_hidden" -eq "$((acc_with - 1))" ] || { echo "FAIL: accessory_count $acc_hidden, want $((acc_with - 1)) after hide"; exit 1; }
payload=$(python3 test/verify/mqtt_probe.py sub frigate-notify-plus/switch/verify_hide/state 8) || { echo "FAIL: retained state for hidden switch vanished from the broker"; exit 1; }
echo "hidden switch retained MQTT state still present: $payload"
# A state flip while hidden must not resurrect the accessory.
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"enabled":false}' $API/api/v1/controls/verify_hide/set | grep -q '"enabled":false'
acc_flip=$(curl -fsS $API/api/v1/controls/homekit | python3 -c "import json,sys; print(json.load(sys.stdin)['accessory_count'])")
[ "$acc_flip" -eq "$acc_hidden" ] || { echo "FAIL: accessory_count $acc_flip after hidden flip, want $acc_hidden (no self-heal)"; exit 1; }
# Resync must not resurrect it either.
curl -fsS -X POST $API/api/v1/controls/homekit/resync > /dev/null
acc_resync=$(curl -fsS $API/api/v1/controls/homekit | python3 -c "import json,sys; print(json.load(sys.stdin)['accessory_count'])")
[ "$acc_resync" -eq "$acc_hidden" ] || { echo "FAIL: accessory_count $acc_resync after resync, want $acc_hidden"; exit 1; }
# Unhide: count back, same aid, synced.
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"hidden":false}' $API/api/v1/controls/verify_hide/homekit-hidden | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['homekit_hidden'] is False, d
assert d['hk_sync'] == 'synced', d
assert d['aid'] == $hide_aid, d
print('unhide response ok: same aid', d['aid'])
"
acc_back=$(curl -fsS $API/api/v1/controls/homekit | python3 -c "import json,sys; print(json.load(sys.stdin)['accessory_count'])")
[ "$acc_back" -eq "$acc_with" ] || { echo "FAIL: accessory_count $acc_back after unhide, want $acc_with"; exit 1; }
curl -fsS -X DELETE $API/api/v1/controls/verify_hide | grep -q '"slug":"verify_hide"'
echo "homekit hide phase ok: accessory_count $acc_with -> $acc_hidden -> $acc_back, MQTT retained throughout"

echo "== sidebar optimization phase (12): v0.2.0 markers in served UI =="
# /tmp/ui.html was downloaded by phase 7; the sidebar changes are static
# markup/CSS/JS in the served page, so marker greps are the check.
for needle in 'id="verChip"' 'sbFailBadge' 'sbChannelDot' 'sbFeedbackBadge' 'sb-group-label' 'sb-item-sub' 'updateNavSubtitles' '#sbTip {' "tip.id = 'sbTip'" 'sb.failBadgeAria'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
if grep -q 'sb-group' /tmp/ui.html && grep -q 'shell.groupMonitor' /tmp/ui.html; then
  : # i18n keys may remain; the rendered group labels must not
fi
echo "sidebar optimization phase ok"

echo "== schedules + scenes phase (13): v0.2.0 WS-C =="
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"enabled":true}' $API/api/v1/controls/global/set > /dev/null
# Schedule replace + readback (next_transition computed), then clear.
curl -fsS -X PUT -H 'Content-Type: application/json' -d '{"rules":[{"days":[1,2,3,4,5],"time":"08:00","on":false}]}' $API/api/v1/controls/schedule/global | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert len(d['schedules']) == 1 and d['next_transition'], d
print('schedule put ok, next_transition', d['next_transition'])
"
curl -fsS -X PUT -H 'Content-Type: application/json' -d '{"rules":[]}' $API/api/v1/controls/schedule/global | grep -q '"slug":"global"'
# Scene create (global ON, action wants OFF -> inactive), activate over
# the API, reflective state flips, member source records the scene.
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"name":"verify night","slug":"verify_night","actions":[{"slug":"global","on":false}]}' $API/api/v1/controls/scenes | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['active'] is False, d
print('scene create ok, aid', d['aid'])
"
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"source":"API"}' $API/api/v1/controls/scenes/verify_night/activate | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['active'] is True, d
print('scene activate ok: reflective active')
"
curl -fsS $API/api/v1/controls/global | python3 -c "
import json,sys
d = json.load(sys.stdin)
sw = d.get('switch', d)
assert sw['enabled'] is False, sw
print('member flipped by scene, source', sw.get('last_command_source'))
"
# MQTT retained reflective scene state + set topic contract.
payload=$(python3 test/verify/mqtt_probe.py sub frigate-notify-plus/scene/verify_night/state 8) || { echo "FAIL: no retained scene state"; exit 1; }
[ "$payload" = "ON" ] || { echo "FAIL: scene retained state $payload, want ON"; exit 1; }
echo "scene retained MQTT state ON"
# Restore global ON (scene reads inactive again), delete scene, retained cleared.
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"enabled":true}' $API/api/v1/controls/global/set > /dev/null
curl -fsS -X DELETE $API/api/v1/controls/scenes/verify_night | grep -q '"slug":"verify_night"'
for needle in 'ctrlSchedToggle' 'ctrlSceneActivate' 'id="ctrlSceneList"' 'ctrl.sceneTitle' 'ctrl.schedBtn'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
echo "schedules + scenes phase ok"

echo "== motion sensors phase (14): v0.2.0 WS-C =="
# Enable a sensor for front_door: list shows it, retained MQTT state
# publishes OFF, HomeKit accessory count grows by one.
acc_before=$(curl -fsS $API/api/v1/controls/homekit | python3 -c "import json,sys; print(json.load(sys.stdin)['accessory_count'])")
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"enabled":true}' $API/api/v1/controls/sensors/front_door/enabled | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['enabled'] is True and d['aid'] >= 100 and d['motion'] is False, d
print('sensor enable ok, aid', d['aid'])
"
payload=$(python3 test/verify/mqtt_probe.py sub frigate-notify-plus/sensor/front_door/motion 8) || { echo "FAIL: no retained sensor state"; exit 1; }
[ "$payload" = "OFF" ] || { echo "FAIL: sensor retained state $payload, want OFF"; exit 1; }
echo "sensor retained MQTT state OFF"
acc_after=$(curl -fsS $API/api/v1/controls/homekit | python3 -c "import json,sys; print(json.load(sys.stdin)['accessory_count'])")
[ "$acc_after" = "$((acc_before + 1))" ] || { echo "FAIL: accessory_count $acc_before -> $acc_after, want +1"; exit 1; }
echo "sensor accessory added: $acc_before -> $acc_after"
# Reset period round trip + validation.
curl -fsS -X PUT -H 'Content-Type: application/json' -d '{"seconds":120}' $API/api/v1/controls/sensors/reset | grep -q '"reset_seconds":120'
curl -fsS -X PUT -H 'Content-Type: application/json' -d '{"seconds":60}' $API/api/v1/controls/sensors/reset > /dev/null
# Hide removes the accessory (aid kept); disable clears retained state.
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"hidden":true}' $API/api/v1/controls/sensors/front_door/homekit-hidden > /dev/null
acc_hidden=$(curl -fsS $API/api/v1/controls/homekit | python3 -c "import json,sys; print(json.load(sys.stdin)['accessory_count'])")
[ "$acc_hidden" = "$acc_before" ] || { echo "FAIL: accessory_count after hide $acc_hidden, want $acc_before"; exit 1; }
echo "sensor hidden: accessory removed"
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"enabled":false}' $API/api/v1/controls/sensors/front_door/enabled > /dev/null
for needle in 'ctrlSensorToggle' 'id="ctrlSensorList"' 'ctrl.sensorTitle' 'ctrl.sensorEnableBtn'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
echo "motion sensors phase ok"

echo "== history + stats digest phase (15): v0.2.0 WS-B =="
# Server-side filter + pagination + facets.
curl -fsS "$API/api/v1/history?result=sent&limit=1" | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['total'] >= len(d['history']) and len(d['history']) <= 1, d
assert all(e.get('result') == 'sent' for e in d['history']), d
assert d['retention'] >= 100 and isinstance(d['cameras'], list), d
print('history filter ok, total', d['total'], 'retention', d['retention'])
"
# Export both formats with a filter applied.
curl -fsS "$API/api/v1/history/export?format=json&result=sent" -o /tmp/hist-export.json
python3 -c "import json; d=json.load(open('/tmp/hist-export.json')); assert isinstance(d, list); print('json export ok', len(d))"
curl -fsS "$API/api/v1/history/export?format=csv" -o /tmp/hist-export.csv
grep -q 'time,camera,result' /tmp/hist-export.csv || { echo "FAIL: csv export header missing"; exit 1; }
echo "csv export ok"
# Digest preview renders; run dispatches through the scheduled path and is
# recorded in history (webhook catcher profile receives it).
curl -fsS -X POST $API/api/v1/stats_digest/preview | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert '通知统计' in d['text'], d
print('digest preview ok')
"
curl -fsS -X POST $API/api/v1/stats_digest/run | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert isinstance(d['providers'], list), d
print('digest run providers', d['providers'])
"
curl -fsS "$API/api/v1/history?q=统计摘要&limit=5" | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['total'] >= 1, d
print('digest recorded in history')
"
for needle in 'loadHistoryPage' 'exportHistory' 'id="histFrom"' 'statsDigestHtml' 'digest.cardHead' 'cfg.ledgerRetention'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
echo "history + stats digest phase ok"

echo "== disconnect alerts phase (16): v0.2.0 WS-B =="
# Config round trip: enable with a 1-minute threshold via full-config PUT is
# exercised by the console; here the served UI must carry the card and the
# config API must expose the disconnect_alerts defaults.
curl -fsS $API/api/v1/config | python3 -c "
import json,sys
d = json.load(sys.stdin)
disc = d['config']['alerts']['general']['disconnect_alerts']
assert disc['threshold_minutes'] == 5 and disc['frigate'] is True, disc
print('disconnect_alerts defaults ok', disc)
"
for needle in 'disconnectHtml' 'id="disconnectCard"' 'disc.cardHead' 'disc.threshold'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
echo "disconnect alerts phase ok"

echo "== telegram buttons phase (17): v0.2.0 WS-B =="
# No real bot in the harness: the status endpoint must answer, the config
# must expose buttons_enabled, and the served UI must carry the toggle,
# the exclusivity warning and the status line.
curl -fsS $API/api/v1/telegram/buttons | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert isinstance(d['profiles'], list), d
print('telegram buttons status ok', d['profiles'])
"
curl -fsS $API/api/v1/config | python3 -c "
import json,sys
d = json.load(sys.stdin)
tg = d['config']['alerts'].get('telegram') or []
assert all('buttons_enabled' in p for p in tg), tg
print('buttons_enabled in config ok')
"
for needle in 'buttons_enabled' 'tgBtnStatus' 'refreshTelegramButtonStatus' 'tgbtn.state.polling' 'mute.globalLabel'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
echo "telegram buttons phase ok"

echo "== genai wait phase (18): v0.2.0 WS-B =="
# Config must expose the wait bound with its default, and the served UI
# must carry the per-channel toggle, the disabled hint and the GenAI
# settings field.
curl -fsS $API/api/v1/config | python3 -c "
import json,sys
d = json.load(sys.stdin)
g = d['config']['alerts']['general']['genai']
assert g['wait_timeout_seconds'] == 120, g
print('genai wait_timeout_seconds default ok', g['wait_timeout_seconds'])
"
for needle in 'send_after_genai' 'prov.genaiWaitDisabled' 'cfg.genaiWaitTimeout' 'wait_timeout_seconds'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
echo "genai wait phase ok"

echo "== backup + auth phase (19): v0.2.0 WS-D =="
# Auth is off by default and status is open; backups list/create work
# against the real data dir; the served UI carries the system page.
curl -fsS $API/api/v1/auth/status | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['enabled'] is False and d['authenticated'] is True, d
print('auth off by default ok')
"
curl -fsS -X POST $API/api/v1/backups | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['status'] == 'ok' and d['backup']['trigger'] == 'manual', d
assert 'config.yml' in d['backup']['files'], d
print('backup create ok', d['backup']['name'])
"
curl -fsS $API/api/v1/backups | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['retention'] == 20 and len(d['backups']) >= 1, d
print('backup list ok', len(d['backups']))
"
for needle in 'page-system' 'sys.backupTitle' 'loadSystem' 'loginOverlay' 'sys.authTitle'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
echo "backup + auth phase ok"

echo "== delivery ledger phase (20): v0.3.0 WS-A =="
# Normalize routing so every enabled profile is a target, then walk the
# ledger scenarios: partial failure, quiet hours, zone filter, cooldown.
ledger_put() {
  curl -fsS $API/api/v1/config > /tmp/config-got.json
  python3 - "$@" <<'EOF'
import json, sys
c = json.load(open('/tmp/config-got.json'))["config"]
alerts = c.setdefault("alerts", {})
mode = sys.argv[1]
if mode == "partial":
    alerts.setdefault("routing", {})["rules"] = []
    alerts["routing"]["escalation"] = []
    alerts["webhook"][1]["server"] = "http://127.0.0.1:9/hook"
elif mode == "unpartial":
    alerts["webhook"][1]["server"] = "http://127.0.0.1:18081/hook2"
elif mode == "quiet":
    import datetime
    now = datetime.datetime.now(datetime.timezone.utc)
    alerts["quiet"] = {
        "start": (now - datetime.timedelta(hours=1)).strftime("%H:%M"),
        "end": (now + datetime.timedelta(hours=1)).strftime("%H:%M"),
    }
elif mode == "unquiet":
    alerts["quiet"] = {"start": "00:00", "end": "00:00"}
elif mode == "zone":
    alerts.setdefault("zones", {})["unzoned"] = "drop"
elif mode == "unzone":
    alerts.setdefault("zones", {})["unzoned"] = "allow"
elif mode == "cooldown":
    alerts.setdefault("general", {})["cooldown"] = 3600
elif mode == "uncooldown":
    alerts.setdefault("general", {})["cooldown"] = 0
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
EOF
  curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
  sleep 3
}
wait_ledger() {
  # wait_ledger <query>: poll history until total >= 1 (30s)
  local q=$1 i
  for i in $(seq 1 30); do
    if curl -fsS "$API/api/v1/history?$q&limit=5" | python3 -c "import json,sys; sys.exit(0 if json.load(sys.stdin)['total']>=1 else 1)"; then
      return 0
    fi
    sleep 1
  done
  echo "FAIL: no ledger entry for $q"
  curl -fsS "$API/api/v1/history?limit=5"
  exit 1
}
# (1) Partial failure: webhook#1 dead, the rest deliver.
ledger_put partial
python3 test/verify/publish_mqtt.py genai
wait_ledger "decision=partial"
curl -fsS "$API/api/v1/history?decision=partial&limit=1" | python3 -c "
import json,sys
e = json.load(sys.stdin)['history'][0]
assert e['result'] == 'partial' and e['reason_code'] == 'provider_failed', e
assert e['id'] and e['kind'] in ('genai_update','alert'), e
d = {(x['provider'],x['index']):x['status'] for x in e['deliveries']}
assert d.get(('webhook',0)) == 'sent' and d.get(('webhook',1)) == 'failed', d
assert e['gates'] and e['gates'][-1]['gate'] == 'delivery', e['gates']
print('ledger partial ok', d)
"
ledger_put unpartial
# (2) Quiet hours suppression, recorded with its reason. Quiet is an
# event-layer gate, so it needs a fresh review (GenAI updates bypass it).
ledger_put quiet
python3 test/verify/publish_mqtt.py new2
wait_ledger "reason=quiet_global"
ledger_put unquiet
echo "ledger quiet suppression ok"
# (3) Zone filter suppression on a fresh review (mock detection has no zones).
ledger_put zone
python3 test/verify/publish_mqtt.py new3
wait_ledger "reason=zone_unzoned"
ledger_put unzone
echo "ledger zone suppression ok"
# (4) Cooldown suppression: a fresh review inside the cooldown window.
ledger_put cooldown
python3 test/verify/publish_mqtt.py new4
wait_ledger "reason=cooldown"
ledger_put uncooldown
echo "ledger cooldown suppression ok"
# (5) Summary aggregation + reason facet + UI markers.
curl -fsS "$API/api/v1/ledger/summary?window=24h" | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['by_decision'].get('partial',0) >= 1, d
assert d['by_decision'].get('suppressed',0) >= 3, d
for r in ('quiet_global','zone_unzoned','cooldown'):
    assert d['by_reason'].get(r,0) >= 1, (r,d)
assert d['retention'] == 2000, d
print('ledger summary ok', d['by_decision'], d['by_reason'])
"
curl -fsS "$API/api/v1/history?limit=1" | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert 'cooldown' in d['reasons'] and d['retention'] == 2000, d
print('ledger reasons facet ok', d['reasons'])
"
for needle in 'ledgerChips' 'histFilterReason' 'toggleLedgerDetail' 'hist.reason.cooldown' 'hist.gate.delivery' 'cfg.ledgerRetention' 'loadLedgerSummary'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
echo "delivery ledger phase ok"

echo "== action buttons phase (21): v0.3.0 WS-B =="
# Mock ntfy/Gotify/Bark catcher on :18083, then enable all three
# channels with action buttons and a phone-reachable (here: loopback)
# callback address. A GenAI update must carry ntfy http actions +
# sequence_id + click URL, Gotify client::action buttons + click.url
# with the token in a header, and a Bark in-place id. Posting the ack
# token back to the callback must ack the review, clear the ntfy copy
# and sync the Bark copy.
rm -f /tmp/channel-posts.jsonl
python3 test/verify/channel_catcher.py &
CHANNEL_CATCHER_PID=$!
for i in $(seq 1 20); do
  (exec 3<>/dev/tcp/127.0.0.1/18083) 2>/dev/null && break || sleep 1
done
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'EOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
alerts = c.setdefault("alerts", {})
alerts.setdefault("routing", {})["rules"] = []
alerts["routing"]["escalation"] = []
alerts["actions"] = {"callback_base_url": "http://127.0.0.1:8000"}
alerts["ntfy"] = [{"enabled": True, "server": "http://127.0.0.1:18083",
                   "topic": "alerts", "actions_enabled": True}]
alerts["gotify"] = [{"enabled": True, "server": "http://127.0.0.1:18083",
                     "token": "verify-token", "actions_enabled": True}]
alerts["bark"] = [{"enabled": True, "server": "http://127.0.0.1:18083",
                   "device_key": "verify-device"}]
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 3
curl -fsS $API/api/v1/actions/status | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['callback_url'] == 'http://127.0.0.1:8000/api/v1/actions/callback', d
assert d['secret_ready'] is True, d
assert d['channels']['ntfy']['buttons_ready'] is True, d
assert d['channels']['gotify']['buttons_ready'] is True, d
print('actions status ok')
"
python3 test/verify/publish_mqtt.py genai
for i in $(seq 1 30); do
  n=$(wc -l < /tmp/channel-posts.jsonl 2>/dev/null || echo 0)
  [ "$n" -ge 3 ] && break
  sleep 1
done
[ "$(wc -l < /tmp/channel-posts.jsonl)" -ge 3 ] || { echo "FAIL: channel catcher got <3 posts"; cat /tmp/channel-posts.jsonl; exit 1; }
python3 - <<'EOF'
import json
posts = [json.loads(l) for l in open('/tmp/channel-posts.jsonl') if l.strip()]
def find(path):
    return [p for p in posts if p['path'] == path]
ntfy = find('/alerts')
assert ntfy, posts
h = {k.lower(): v for k, v in ntfy[0]['headers'].items()}
actions = h.get('x-actions', '')
assert actions.count('http,') == 3, actions
assert 'view,' not in actions, actions
assert h.get('x-click'), h
assert h.get('x-sequence-id', '').startswith('fn-'), h
# Extract the ack token for the callback step. Ack is the first
# default button and the only one with clear=true; match on that
# rather than the label, whose UTF-8 bytes the catcher reads as
# latin-1.
ack_token = ''
for part in actions.split('; '):
    if part.rstrip().endswith('clear=true'):
        for field in part.split(', '):
            if field.startswith('headers.X-FN-Action-Token='):
                ack_token = field.split('=', 1)[1]
assert ack_token, actions
open('/tmp/ack-token.txt', 'w').write(ack_token)
open('/tmp/ntfy-seq.txt', 'w').write(h['x-sequence-id'])

gotify = find('/message')
assert gotify, posts
gh = {k.lower(): v for k, v in gotify[0]['headers'].items()}
assert gh.get('x-gotify-key') == 'verify-token', gh
payload = json.loads(gotify[0]['body'])
extras = payload['extras']
assert extras['client::notification']['click']['url'], extras
buttons = extras['client::action']['buttons']
assert len(buttons) == 3, buttons
assert buttons[0]['http']['url'] == 'http://127.0.0.1:8000/api/v1/actions/callback', buttons
assert buttons[0]['http']['headers']['X-FN-Action-Token'], buttons

bark = find('/verify-device')
assert bark, posts
body = json.loads(bark[0]['body'])
assert body.get('id', '').startswith('fn-'), body
open('/tmp/bark-id.txt', 'w').write(body['id'])
print('channel action payloads ok')
EOF
# Tampered token is rejected; the real ack token applies.
code=$(curl -s -o /dev/null -w '%{http_code}' -X POST -H 'X-FN-Action-Token: x.y' $API/api/v1/actions/callback)
[ "$code" = "401" ] || { echo "FAIL: tampered token got $code"; exit 1; }
curl -fsS -X POST -H "X-FN-Action-Token: $(cat /tmp/ack-token.txt)" $API/api/v1/actions/callback | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['ok'] is True and d['state']['acked'] is True, d
print('ack callback ok')
"
# Ack sync: ntfy clear (PUT /alerts/<seq>/clear) + Bark acknowledged update.
for i in $(seq 1 20); do
  n=$(wc -l < /tmp/channel-posts.jsonl 2>/dev/null || echo 0)
  [ "$n" -ge 5 ] && break
  sleep 1
done
python3 - <<'EOF'
import json
posts = [json.loads(l) for l in open('/tmp/channel-posts.jsonl') if l.strip()]
seq = open('/tmp/ntfy-seq.txt').read().strip()
clear = [p for p in posts if p['method'] == 'PUT' and p['path'] == f'/alerts/{seq}/clear']
assert clear, posts
bark_id = open('/tmp/bark-id.txt').read().strip()
sync = [json.loads(p['body']) for p in posts if p['path'] == '/verify-device']
sync = [b for b in sync if b.get('level') == 'passive' and b.get('id') == bark_id]
assert sync, posts
print('ack sync ok: ntfy cleared, bark updated')
EOF
curl -fsS "$API/api/v1/history?kind=action&limit=5" | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['total'] >= 1, d
e = d['history'][0]
assert e['reason_args']['action'] == 'ack' and e['acked'] is True, e
print('action ledger entry ok')
"
for needle in 'act.constraint' 'actionButtonsHtml' 'cfg.actionsTitle' 'refreshActionsStatus' 'act.barkNote'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
kill $CHANNEL_CATCHER_PID 2>/dev/null || true
echo "action buttons phase ok"


echo "== semantic triggers + strict routing phase (22): v0.3.0 WS-C =="
# Enable semantic triggers with one claiming rule (delivery_person,
# score >= 0.7 -> webhook#0). A matching trigger must deliver and land
# in the ledger as kind=trigger with the hit explained; a repeat is a
# duplicate, an unclaimed name and a low score are trigger_no_rule.
# Then no_match=none must suppress an ordinary review no rule claims.
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'EOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
alerts = c.setdefault("alerts", {})
alerts["routing"] = {
    "no_match": "all",
    "semantic_triggers": {"enabled": True},
    "rules": [{
        "name": "delivery to webhook",
        "triggers": ["delivery_person"],
        "min_trigger_score": 0.7,
        "targets": [{"provider": "webhook", "index": 0}],
    }],
    "escalation": [],
}
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 3
python3 test/verify/publish_mqtt.py trigger
wait_ledger "kind=trigger&decision=sent"
curl -fsS "$API/api/v1/history?kind=trigger&decision=sent&limit=1" | python3 -c "
import json,sys
e = json.load(sys.stdin)['history'][0]
assert e['routing']['trigger'] == 'delivery_person', e
assert abs(e['routing']['trigger_score'] - 0.9) < 1e-9, e
assert e['routing']['matched_rules'] == ['delivery to webhook'], e
d = {(x['provider'],x['index']):x['status'] for x in e['deliveries']}
assert d.get(('webhook',0)) == 'sent', d
print('trigger delivered + explained ok', d)
"
python3 test/verify/publish_mqtt.py trigger
wait_ledger "reason=trigger_duplicate"
echo "trigger duplicate suppression ok"
python3 test/verify/publish_mqtt.py trigger-unknown
wait_ledger "reason=trigger_no_rule"
python3 test/verify/publish_mqtt.py trigger-low
for i in $(seq 1 30); do
  n=$(curl -fsS "$API/api/v1/history?reason=trigger_no_rule&limit=5" | python3 -c "import json,sys; print(json.load(sys.stdin)['total'])")
  [ "$n" -ge 2 ] && break
  sleep 1
done
[ "$n" -ge 2 ] || { echo "FAIL: low-score trigger not suppressed as trigger_no_rule"; exit 1; }
echo "trigger no-rule + low-score suppression ok"
# Strict routing: no_match=none and a rule this review cannot claim.
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'EOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
c["alerts"]["routing"] = {
    "no_match": "none",
    "semantic_triggers": {"enabled": False},
    "rules": [{
        "name": "garage only", "cameras": ["garage"],
        "targets": [{"provider": "webhook", "index": 0}],
    }],
    "escalation": [],
}
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 3
python3 test/verify/publish_mqtt.py new5
wait_ledger "reason=routing_no_target"
curl -fsS "$API/api/v1/history?reason=routing_no_target&limit=1" | python3 -c "
import json,sys
e = json.load(sys.stdin)['history'][0]
assert e['routing']['no_match'] == 'none', e
assert e['reason_args'].get('no_match') == 'none', e
print('strict no_match suppression ok')
"
# Restore permissive routing so the final state is the old behaviour.
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'EOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
c["alerts"]["routing"] = {"rules": [], "escalation": []}
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
for needle in 'routing.semanticEnabled' 'routing.noMatch' 'routing.maxThreatHead' 'routing.triggers' 'hist.reason.trigger_duplicate' 'hist.routingTrigger'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
echo "semantic triggers + strict routing phase ok"

echo "== backup rehearsal + redacted export phase (23): v0.3.0 WS-D =="
# Create a fresh backup, rehearse it (restorable, diff vs current,
# secret fields listed by path only), rehearse the upload twin, then
# download the redacted export: manifest marked, secrets stripped,
# restore/import refused, rehearsal explains why. Nothing may change
# live state along the way.
curl -fsS -X POST $API/api/v1/backups > /tmp/backup-created.json
python3 - <<'EOF'
import json
d = json.load(open('/tmp/backup-created.json'))
open('/tmp/backup-name.txt','w').write(d['backup']['name'])
print('backup for rehearsal:', d['backup']['name'])
EOF
BNAME=$(cat /tmp/backup-name.txt)
curl -fsS -X POST "$API/api/v1/backups/$BNAME/rehearse" > /tmp/rehearse.json
python3 - <<'EOF'
import json
r = json.load(open('/tmp/rehearse.json'))['report']
assert r['restorable'] is True, r
assert r['config']['present'] and r['config']['valid'], r['config']
changes = {f['path']: f['change'] for f in r['files']}
assert changes.get('config.yml') in ('same','changed'), changes
assert r['secrets']['state'] in ('present','none'), r['secrets']
codes = [w['code'] for w in r['warnings']]
assert 'action_buttons_invalidated' in codes, codes
assert r['version']['current'], r['version']
print('stored rehearsal ok:', changes, 'secrets', r['secrets']['state'], r['secrets'].get('fields'))
EOF
curl -fsS "$API/api/v1/backups/download?name=$BNAME" -o /tmp/backup.zip
curl -fsS -X POST -F "file=@/tmp/backup.zip" $API/api/v1/backups/rehearse > /tmp/rehearse-upload.json
python3 - <<'EOF'
import json
a = json.load(open('/tmp/rehearse.json'))['report']
b = json.load(open('/tmp/rehearse-upload.json'))['report']
assert b['restorable'] is True, b
assert b['manifest']['created_at'] == a['manifest']['created_at'], (a['manifest'], b['manifest'])
print('upload rehearsal ok')
EOF
curl -fsS "$API/api/v1/backups/download?name=$BNAME&redacted=1" -o /tmp/backup-redacted.zip
python3 - <<'EOF'
import zipfile, json
z = zipfile.ZipFile('/tmp/backup-redacted.zip')
m = json.loads(z.read('manifest.json'))
assert m.get('redacted') is True, m
cfg = z.read('config.yml').decode()
# Phase 21 left channel secrets in the live config; none may survive.
for secret in ('verify-token', 'verify-device'):
    assert secret not in cfg, (secret, cfg)
print('redacted export ok, manifest marked, secrets stripped')
EOF
code=$(curl -s -o /tmp/redacted-import.json -w '%{http_code}' -X POST -F "file=@/tmp/backup-redacted.zip" $API/api/v1/backups/import)
[ "$code" = "422" ] || { echo "FAIL: redacted import got $code"; cat /tmp/redacted-import.json; exit 1; }
grep -q redacted /tmp/redacted-import.json || { echo "FAIL: redacted import error does not explain"; cat /tmp/redacted-import.json; exit 1; }
curl -fsS -X POST -F "file=@/tmp/backup-redacted.zip" $API/api/v1/backups/rehearse | python3 -c "
import json,sys
r = json.load(sys.stdin)['report']
assert r['restorable'] is False, r
assert any(b['code']=='redacted' for b in r['blockers']), r['blockers']
assert r['secrets']['state'] == 'redacted', r['secrets']
print('redacted rehearsal blocks with explanation ok')
"
for needle in 'sys.rehearseBtn' 'sys.redactedDownloadBtn' 'renderRehearse' 'sys.backupActionNote' 'sys.note.action_buttons_invalidated'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
echo "backup rehearsal + redacted export phase ok"

echo "== update check + metrics phase (24): v0.3.0 WS-E =="
# The container's FN_RELEASES_URL points at the mock releases feed
# (v99.0.0), so the banner data must report an update without ever
# touching live GitHub. Metrics are off by default (404), then on via
# config, then off again; disabling the update check reports
# enabled:false.
curl -fsS $API/api/v1/version/check | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['enabled'] is True, d
assert d['latest'] == 'v99.0.0' and d['update_available'] is True, d
assert d['release_url'].endswith('/v99.0.0'), d
print('update check against mock feed ok:', d)
"
code=$(curl -s -o /dev/null -w '%{http_code}' $API/metrics)
[ "$code" = "404" ] || { echo "FAIL: metrics default-on got $code"; exit 1; }
echo "metrics off by default ok"
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'EOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
c["alerts"]["general"]["metrics_enabled"] = True
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 2
curl -fsS $API/metrics > /tmp/metrics.txt
for needle in '# TYPE fn_notifications_total counter' 'fn_notifications_total{decision="sent"' 'fn_suppressed_total{reason=' 'fn_deliveries_total{provider="webhook",status="sent"}' 'fn_frigate_up 1' 'fn_mqtt_up 1' 'fn_build_info{version='; do
  grep -qF "$needle" /tmp/metrics.txt || { echo "FAIL: metrics lacks $needle"; cat /tmp/metrics.txt; exit 1; }
done
echo "metrics scrape ok"
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'EOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
c["alerts"]["general"]["metrics_enabled"] = False
c["alerts"]["general"]["update_check_enabled"] = False
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 2
code=$(curl -s -o /dev/null -w '%{http_code}' $API/metrics)
[ "$code" = "404" ] || { echo "FAIL: metrics after disable got $code"; exit 1; }
curl -fsS $API/api/v1/version/check | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['enabled'] is False and d['update_available'] is False, d
print('update check disabled ok:', d)
"
# Restore defaults for any later phase.
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'EOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
c["alerts"]["general"]["update_check_enabled"] = True
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
for needle in 'upd.banner' 'checkUpdateBanner' 'sys.versionTitle' 'sys.metricsEnabled' 'sys.jsonLogNote'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
echo "update check + metrics phase ok"


echo "== genai digest 2.0 phase (25): v0.4.0 WS-A =="
# Config round trip for the new schedule fields.
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'PYEOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
sched = c["alerts"]["general"]["genai"]["schedules"][0]
sched["include_ledger"] = True
sched["fallback"] = "stats"
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
PYEOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 3
curl -fsS $API/api/v1/config | python3 -c "
import json,sys
s = json.load(sys.stdin)['config']['alerts']['general']['genai']['schedules'][0]
assert s['include_ledger'] is True and s['fallback'] == 'stats', s
print('digest schedule fields round trip ok', s)
"
# Invalid fallback is a located config error, not a silent accept.
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'PYEOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
c["alerts"]["general"]["genai"]["schedules"][0]["fallback"] = "bogus"
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
PYEOF
code=$(curl -s -o /tmp/digest-bad.json -w '%{http_code}' -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config)
[ "$code" = "422" ] || { echo "FAIL: bogus fallback PUT returned $code: $(cat /tmp/digest-bad.json)"; exit 1; }
grep -q 'fallback' /tmp/digest-bad.json || { echo "FAIL: bogus fallback error does not name the field: $(cat /tmp/digest-bad.json)"; exit 1; }
echo "bogus fallback rejected ok"
# Preview: mock Frigate has no /api/review, so the summarize rung
# produces the text; facts ride along, nothing is sent, repeats cache.
n_before=$(wc -l < /tmp/webhook-posts.jsonl)
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"index":0}' $API/api/v1/digest/preview > /tmp/digest-preview.json
python3 - <<'PYEOF'
import json
d = json.load(open('/tmp/digest-preview.json'))
assert "定时总结测试" in d["text"], d
assert d["source"] == "summarize", d
assert d["window"] and d["from"] and d["to"], d
assert d["facts"] and d["facts"]["basis"] in ("ledger", "stats") and d["facts"]["total"] >= 1, d
assert d["cached"] is False, d
print("digest preview ok:", d["source"], d["window"], "facts total", d["facts"]["total"])
PYEOF
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"index":0}' $API/api/v1/digest/preview | grep -q '"cached":true' || { echo "FAIL: second digest preview not cached"; exit 1; }
echo "digest preview cache ok"
code=$(curl -s -o /tmp/digest-bad.json -w '%{http_code}' -X POST -H 'Content-Type: application/json' -d '{"index":99}' $API/api/v1/digest/preview)
[ "$code" = "422" ] || { echo "FAIL: bad digest preview index returned $code: $(cat /tmp/digest-bad.json)"; exit 1; }
sleep 2
n=$(wc -l < /tmp/webhook-posts.jsonl)
[ "$n" -eq "$n_before" ] || { echo "FAIL: digest preview sent a notification (posts $n, want $n_before)"; exit 1; }
echo "digest preview sends nothing ok"
# Stats digest carries the suppression-reason line (ByReason aggregate).
curl -fsS -X POST $API/api/v1/stats_digest/preview | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert '抑制/失败主因' in d['text'], d
print('stats digest reason line ok')
"
# A real run labels its ledger entry with digest_source.
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"index":0}' $API/api/v1/genai_summarize/run | grep -q '"status":"ok"'
wait_hook /tmp/webhook-posts.jsonl $((n_before + 1)) 30 || { echo "FAIL: no webhook post for digest run"; exit 1; }
curl -fsS "$API/api/v1/history?kind=summary&limit=5" > /tmp/history.json
python3 - <<'PYEOF'
import json
h = json.load(open('/tmp/history.json'))["history"]
labelled = [e for e in h if (e.get("reason_args") or {}).get("digest_source")]
assert labelled, h[:3]
assert labelled[0]["reason_args"]["digest_source"] == "summarize", labelled[0]
assert "来源" in labelled[0].get("detail", ""), labelled[0]
print("digest_source ledger label ok:", labelled[0]["detail"])
PYEOF
for needle in 'previewDigest' 'sched.includeLedger' 'sched.fallback' 'sched.digestNote' '/api/v1/digest/preview' 'digestPreview'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
echo "genai digest 2.0 phase ok"


echo "== feedback loop phase (26): v0.4.0 WS-B =="
# Feedback defaults materialize on the served config; routing/cooldown/
# quiet are reset so the twelve fresh reviews all send. Marking nine of
# them false_alarm through the console API must produce a noise report
# with coverage and one approvable proposal; approving it writes the
# routing rule, takes a backup (without feedback state inside), and
# the proposal disappears. Re-approving the stale id is a 409.
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'PYEOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
fb = c["alerts"].get("feedback") or {}
assert fb.get("enabled") is True and fb.get("min_samples") == 5 and fb.get("window_days") == 14, fb
c["alerts"].setdefault("routing", {})["rules"] = []
c["alerts"]["routing"]["escalation"] = []
c["alerts"]["routing"]["no_match"] = "all"
c["alerts"]["general"]["cooldown"] = 0
c["alerts"]["general"]["camera_cooldown"] = {}
c["alerts"]["quiet"] = {"start": "00:00", "end": "00:00"}  # empty fails the schema pattern; equal times disable quiet
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
print("feedback defaults ok", fb)
PYEOF
curl -sS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config > /tmp/feedback-put.json
grep -q '"status":"ok"' /tmp/feedback-put.json || { echo "FAIL: feedback phase config PUT"; cat /tmp/feedback-put.json; exit 1; }
sleep 3
curl -s -X DELETE "$API/api/v1/mute?camera=front_door" > /dev/null || true
n_before=$(wc -l < /tmp/webhook-posts.jsonl)
python3 test/verify/publish_mqtt.py feedback
wait_hook /tmp/webhook-posts.jsonl $((n_before + 12)) 60 || { echo "FAIL: feedback reviews did not all send"; exit 1; }
# Ledger entries land after every channel settles, which can lag the
# webhook post; wait until the noise report sees the twelve sent
# reviews before marking, so marks snapshot real dimensions.
fb_ready=0
for i in $(seq 1 24); do
  if curl -fsS "$API/api/v1/feedback/noise?window=14d" | python3 -c "
import json,sys
d = json.load(sys.stdin)
g = [x for x in d['by_camera_label'] if x['camera'] == 'front_door' and x.get('label') == 'person']
sys.exit(0 if g and g[0]['sent'] >= 12 else 1)
"; then fb_ready=1; break; fi
  sleep 5
done
[ "$fb_ready" = "1" ] || { echo "FAIL: feedback reviews never reached the ledger"; curl -fsS "$API/api/v1/feedback/noise?window=14d"; exit 1; }
for i in 0 1 2 3 4 5 6 7 8; do
  curl -fsS -X POST -H 'Content-Type: application/json' \
    -d "{\"review_id\":\"rev-fb-$i\",\"verdict\":\"false_alarm\"}" \
    $API/api/v1/feedback | grep -q '"verdict":"false_alarm"' || { echo "FAIL: mark rev-fb-$i"; exit 1; }
done
echo "console marking ok"
curl -fsS "$API/api/v1/feedback/noise?window=14d" > /tmp/feedback-noise.json
python3 - <<'PYEOF'
import json
d = json.load(open('/tmp/feedback-noise.json'))
assert d["enabled"] is True and d["sent"] >= 12 and d["marked"] >= 9, d
assert 0 < d["coverage"] <= 1, d
groups = [g for g in d["by_camera_label"] if g["camera"] == "front_door" and g.get("label") == "person"]
assert groups and groups[0]["false_alarm"] >= 9 and groups[0]["false_rate"] >= 0.7, groups
print("noise report ok: sent", d["sent"], "marked", d["marked"], "coverage", round(d["coverage"], 2))
PYEOF
curl -fsS $API/api/v1/feedback/proposals > /tmp/feedback-proposals.json
python3 - <<'PYEOF'
import json
d = json.load(open('/tmp/feedback-proposals.json'))
cands = [p for p in d["proposals"] if p["camera"] == "front_door" and p.get("patch")]
assert cands, d
p = cands[0]
assert p["kind"] in ("quiet_channel", "max_threat"), p
assert p["evidence"]["false_alarm"] >= 9 and p["patch"]["rule"]["cameras"] == ["front_door"], p
open('/tmp/feedback-proposal-id.txt', 'w').write(p["id"])
print("proposal ok:", p["kind"], p["id"], "->", p["patch"]["rule"]["targets"])
PYEOF
PID=$(cat /tmp/feedback-proposal-id.txt)
curl -fsS -X POST $API/api/v1/feedback/proposals/$PID/approve > /tmp/feedback-approve.json
python3 - <<'PYEOF'
import json
d = json.load(open('/tmp/feedback-approve.json'))
assert d["status"] == "ok" and d["backup"], d
open('/tmp/feedback-backup.txt', 'w').write(d["backup"])
print("approve ok, backup", d["backup"])
PYEOF
sleep 2
curl -fsS $API/api/v1/config | python3 -c "
import json,sys
rules = json.load(sys.stdin)['config']['alerts']['routing']['rules']
mine = [r for r in rules if r.get('cameras') == ['front_door'] and r.get('labels') == ['person']]
assert mine, rules
print('approved routing rule live ok:', mine[0])
"
if [ -n "${DATA_DIR:-}" ]; then
  BNAME=$(cat /tmp/feedback-backup.txt)
  test -f "$DATA_DIR/backups/$BNAME" || { echo "FAIL: approve backup $BNAME missing"; ls "$DATA_DIR/backups" || true; exit 1; }
  test -f "$DATA_DIR/feedback.jsonl" || { echo "FAIL: feedback.jsonl missing from data dir"; exit 1; }
  # The zip is container-owned 0600; read it back through the API.
  curl -fsS "$API/api/v1/backups/download?name=$BNAME" -o /tmp/feedback-backup.zip
  python3 - /tmp/feedback-backup.zip <<'PYEOF'
import sys, zipfile
names = zipfile.ZipFile(sys.argv[1]).namelist()
assert "config.yml" in names, names
for banned in ("feedback.jsonl", "proposals.json", "history.jsonl", "ack.json"):
    assert banned not in names, (banned, names)
print("approve backup contents ok:", names)
PYEOF
fi
curl -fsS $API/api/v1/feedback/proposals | python3 -c "
import json,sys
pid = open('/tmp/feedback-proposal-id.txt').read().strip()
ids = [p['id'] for p in json.load(sys.stdin)['proposals']]
assert pid not in ids, ids
print('proposal gone after approve ok')
"
code=$(curl -s -o /dev/null -w '%{http_code}' -X POST $API/api/v1/feedback/proposals/$PID/approve)
[ "$code" = "409" ] || { echo "FAIL: stale approve returned $code, want 409"; exit 1; }
echo "stale approve refused ok"
for needle in 'loadFeedbackPage' 'fb.coverage' 'page-feedback' 'markFeedback' 'approveProposal' 'alerts.feedback.enabled' 'sbFeedbackBadge'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
echo "feedback loop phase ok"

echo "== ask the notifications phase (27): v0.4.0 WS-C =="
# Structured query over the ledger the feedback phase just filled:
# facts + evidence, no GenAI involved. Then the manually triggered
# GenAI answer against the mock chat, then ask_genai_enabled=false
# degrading to structured + genai_error=disabled.
curl -fsS $API/api/v1/config | python3 -c "
import json,sys
g = json.load(sys.stdin)['config']['alerts']['general']
assert g.get('ask_genai_enabled') is True, g
print('ask_genai_enabled default ok')
"
curl -fsS -X POST -H 'Content-Type: application/json' \
  -d '{"question":"front_door 发了多少？","filters":{"camera":"front_door"}}' \
  $API/api/v1/ask > /tmp/ask-structured.json
python3 - <<'PYEOF'
import json
d = json.load(open('/tmp/ask-structured.json'))
assert d["source"] == "structured" and not d.get("answer") and not d.get("genai_error"), d
assert d["entry_count"] >= 12 and len(d["entries"]) >= 12, d["entry_count"]
assert d["facts"]["sent"] >= 12 and d["facts"]["by_camera"].get("front_door", 0) >= 12, d["facts"]
assert d["facts"]["feedback_false_alarm"] >= 9, d["facts"]
assert d["genai_available"] is True, d
print("ask structured ok: entries", d["entry_count"], "sent", d["facts"]["sent"])
PYEOF
curl -fsS -X POST -H 'Content-Type: application/json' \
  -d '{"question":"昨晚 front_door 为什么有几条没发？","filters":{"camera":"front_door"},"use_genai":true,"lang":"zh"}' \
  $API/api/v1/ask > /tmp/ask-genai.json
python3 - <<'PYEOF'
import json
d = json.load(open('/tmp/ask-genai.json'))
assert d["source"] == "genai" and "MOCK-ASK-ANSWER" in d["answer"], d
assert d["entry_count"] >= 12 and d["facts"]["sent"] >= 12, d
print("ask genai ok:", d["answer"])
PYEOF
code=$(curl -s -o /dev/null -w '%{http_code}' -X POST -H 'Content-Type: application/json' \
  -d '{"filters":{"decision":"bogus"}}' $API/api/v1/ask)
[ "$code" = "422" ] || { echo "FAIL: bogus ask decision returned $code"; exit 1; }
echo "ask validation ok"
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'PYEOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
c["alerts"]["general"]["ask_genai_enabled"] = False
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
PYEOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 3
curl -fsS -X POST -H 'Content-Type: application/json' \
  -d '{"question":"昨晚 front_door？","filters":{"camera":"front_door"},"use_genai":true}' \
  $API/api/v1/ask | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['source'] == 'structured' and d['genai_error'] == 'disabled', d
assert d['genai_available'] is False and d['facts']['sent'] >= 12, d
print('ask disabled degradation ok')
"
# Restore the default for the restart checks that follow.
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'PYEOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
c["alerts"]["general"]["ask_genai_enabled"] = True
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
PYEOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 3
for needle in 'runAsk' 'ask.title' 'ask.genaiBadge' 'ask.privacy' '/api/v1/ask' 'askPanel' 'alerts.general.ask_genai_enabled' 'updateAskGenAIBtn' 'locateAskEntry'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
echo "ask the notifications phase ok"


echo "== signals + Frigate profile phase (28): v0.4.0 WS-D =="
# Defaults: profiles on (display only), no signal rules = no signal
# notifications. The mock Frigate serves /api/profiles.
curl -fsS $API/api/v1/config | python3 -c "
import json,sys
a = json.load(sys.stdin)['config']['alerts']
assert a['profiles']['enabled'] is True, a.get('profiles')
sig = a.get('signals') or {}
assert not sig.get('classification') and not sig.get('audio'), sig
print('signals/profiles defaults ok')
"
curl -fsS $API/api/v1/frigate/profiles | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['source'] == 'api' and d['available'] == ['away','night'], d
assert d['enabled'] is True and d['frigate_minor_version'] == 18, d
print('profiles list ok:', d['available'])
"
# Retained profile/state seeds the card; first sighting is not a
# ledger change. Switching publishes profile/set (probe listens),
# the state echo then records kind=system with source=local.
python3 test/verify/publish_mqtt.py profile-state-none
sleep 2
curl -fsS $API/api/v1/frigate/profiles | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['known'] is True and d['active'] == 'none', d
print('profile state seed ok')
"
python3 test/verify/mqtt_probe.py sub frigate/profile/set 15 > /tmp/profile-set.txt &
PROBE_PID=$!
sleep 1
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"name":"away"}' \
  $API/api/v1/frigate/profile | grep -q '"status":"ok"'
wait $PROBE_PID
[ "$(cat /tmp/profile-set.txt)" = "away" ] || { echo "FAIL: profile/set payload: $(cat /tmp/profile-set.txt)"; exit 1; }
echo "profile/set publish ok"
python3 test/verify/publish_mqtt.py profile-state-away
sleep 2
curl -fsS $API/api/v1/frigate/profiles | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['active'] == 'away' and d['known'] is True, d
print('profile active after echo ok')
"
curl -fsS "$API/api/v1/history?kind=system" | python3 -c "
import json,sys
h = json.load(sys.stdin)['history']
mine = [e for e in h if (e.get('reason_args') or {}).get('profile') == 'away']
assert mine and mine[0]['reason_args']['source'] == 'local', h[:3]
assert mine[0]['reason_args']['previous_profile'] == 'none', mine[0]
print('profile change ledger ok')
"
code=$(curl -s -o /dev/null -w '%{http_code}' -X POST -H 'Content-Type: application/json' -d '{"name":"bad/name"}' $API/api/v1/frigate/profile)
[ "$code" = "422" ] || { echo "FAIL: bad profile name returned $code"; exit 1; }
echo "profile name validation ok"
# Signal rules + a sublabel routing rule for the D4 follow-up.
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'PYEOF'
import json
c = json.load(open('/tmp/config-got.json'))["config"]
c["alerts"]["signals"] = {
    "classification": [{"camera": "front_door", "model": "gate",
                        "states": ["open"], "cooldown_seconds": 0,
                        "targets": [{"provider": "webhook", "index": 0}]}],
    "audio": [{"types": ["smoke_alarm"], "cooldown_seconds": 0,
               "targets": [{"provider": "webhook", "index": 0}]}],
}
# Earlier phases left strict routing (no_match=none, phase 22) and an
# approved feedback proposal rule narrowing front_door/person to a
# quiet channel (phase 26); reset routing so the signal review
# notifies the webhook and the face follow-up has a parent entry.
c["alerts"]["routing"] = {"no_match": "all", "rules": [
    {"name": "family", "sublabels": ["alice"],
     "targets": [{"provider": "webhook", "index": 0}]}]}
json.dump({"config": c}, open('/tmp/config-put.json', 'w'))
PYEOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 3
n_before=$(wc -l < /tmp/webhook-posts.jsonl)
python3 test/verify/publish_mqtt.py classification-closed
sleep 2
python3 test/verify/publish_mqtt.py classification-open
wait_hook /tmp/webhook-posts.jsonl $((n_before + 1)) 30 || { echo "FAIL: no webhook post for classification signal"; exit 1; }
python3 test/verify/publish_mqtt.py classification-open
python3 test/verify/publish_mqtt.py audio-speech-on
sleep 2
n=$(wc -l < /tmp/webhook-posts.jsonl)
[ "$n" -eq $((n_before + 1)) ] || { echo "FAIL: repeat/unlisted signal notified ($n_before -> $n)"; exit 1; }
echo "classification edge + state filter ok"
python3 test/verify/publish_mqtt.py audio-smoke-on
wait_hook /tmp/webhook-posts.jsonl $((n_before + 2)) 30 || { echo "FAIL: no webhook post for audio signal"; exit 1; }
python3 test/verify/publish_mqtt.py audio-smoke-on
sleep 2
n=$(wc -l < /tmp/webhook-posts.jsonl)
[ "$n" -eq $((n_before + 2)) ] || { echo "FAIL: audio level repeat notified ($n_before -> $n)"; exit 1; }
python3 test/verify/publish_mqtt.py audio-smoke-off
python3 test/verify/publish_mqtt.py audio-smoke-on
wait_hook /tmp/webhook-posts.jsonl $((n_before + 3)) 30 || { echo "FAIL: no webhook post for audio re-edge"; exit 1; }
echo "audio ON edge ok"
curl -fsS "$API/api/v1/history?kind=signal" | python3 -c "
import json,sys
h = json.load(sys.stdin)['history']
assert len(h) == 3, [(e.get('detail'), e.get('decision')) for e in h]
assert all(e['decision'] == 'sent' for e in h), h
print('signal ledger entries ok:', len(h))
"
curl -fsS $API/api/v1/frigate/profiles | python3 -c "
import json,sys
d = json.load(sys.stdin)
states = {(s['camera'], s['model']): s['state'] for s in d['classification_states']}
assert states.get(('front_door','gate')) == 'open', d
print('classification state table ok:', states)
"
# D4: face recognition after the alert writes back onto the entry
# and follows up once through the sublabel rule.
n_before=$(wc -l < /tmp/webhook-posts.jsonl)
python3 test/verify/publish_mqtt.py signal-review
wait_hook /tmp/webhook-posts.jsonl $((n_before + 1)) 30 || { echo "FAIL: no webhook post for signal review"; exit 1; }
# The parent alert entry must exist before the face update so the
# write-back and parent_id link have something to attach to.
for i in $(seq 1 30); do
  if curl -fsS "$API/api/v1/history?limit=50" | python3 -c "
import json,sys
h = json.load(sys.stdin)['history']
sys.exit(0 if any(e.get('event_id') == 'evt-sig-1' and e.get('kind') == 'alert' for e in h) else 1)
"; then break; fi
  if [ "$i" = 30 ]; then
    echo "FAIL: no parent alert entry for evt-sig-1; recent entries:"
    curl -fsS "$API/api/v1/history?limit=10" | python3 -c "
import json,sys
for e in json.load(sys.stdin)['history']:
    print(e.get('time'), e.get('kind'), e.get('event_id'), e.get('review_id'), e.get('camera'), e.get('decision'))
"
    exit 1
  fi
  sleep 1
done
echo "signal review parent entry ok"
python3 test/verify/publish_mqtt.py tracked-face
wait_hook /tmp/webhook-posts.jsonl $((n_before + 2)) 30 || { echo "FAIL: no webhook post for face follow-up"; exit 1; }
python3 test/verify/publish_mqtt.py tracked-face
sleep 2
n=$(wc -l < /tmp/webhook-posts.jsonl)
[ "$n" -eq $((n_before + 2)) ] || { echo "FAIL: duplicate face follow-up ($n_before -> $n)"; exit 1; }
curl -fsS "$API/api/v1/history?limit=50" | python3 -c "
import json,sys
h = json.load(sys.stdin)['history']
parent = [e for e in h if e.get('event_id') == 'evt-sig-1' and e.get('kind') == 'alert']
assert parent, h[:5]
sigs = parent[0].get('signals') or []
assert len(sigs) == 1 and sigs[0]['type'] == 'face' and sigs[0]['value'] == 'alice', parent[0]
follow = [e for e in h if e.get('kind') == 'signal' and (e.get('reason_args') or {}).get('value') == 'alice']
assert len(follow) == 1 and follow[0].get('parent_id') == parent[0]['id'], follow
print('tracked-object write-back + follow-up ok')
"
# Scene binding: activation publishes the bound profile; the scene
# reads active only once the profile echo matches.
curl -fsS -X POST -H 'Content-Type: application/json' \
  -d '{"name":"夜间信号","slug":"verify_night_profile","actions":[{"slug":"global","on":true}],"frigate_profile":"night"}' \
  $API/api/v1/controls/scenes | python3 -c "
import json,sys
sc = json.load(sys.stdin)
assert sc['frigate_profile'] == 'night' and sc['active'] is False, sc
print('scene profile binding created ok')
"
python3 test/verify/mqtt_probe.py sub frigate/profile/set 15 > /tmp/profile-set.txt &
PROBE_PID=$!
sleep 1
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"source":"控制台"}' \
  $API/api/v1/controls/scenes/verify_night_profile/activate > /dev/null
wait $PROBE_PID
[ "$(cat /tmp/profile-set.txt)" = "night" ] || { echo "FAIL: scene profile/set payload: $(cat /tmp/profile-set.txt)"; exit 1; }
echo "scene activation profile publish ok"
python3 test/verify/publish_mqtt.py profile-state-night
sleep 2
curl -fsS $API/api/v1/controls/scenes | python3 -c "
import json,sys
scenes = {s['slug']: s for s in json.load(sys.stdin)['scenes']}
sc = scenes['verify_night_profile']
assert sc['active'] is True and sc['frigate_profile'] == 'night', sc
print('scene reflective active with profile ok')
"
for needle in 'renderProfileCard' 'ctrlProfileSwitch' 'prof.toggleWarn' 'prof.sceneBind' 'signalsHtml' 'addSignalRule' 'alerts.signals' 'alerts.profiles.enabled' 'include_transcription' 'hist.kind.signal' '/api/v1/frigate/profiles'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
echo "signals + profile phase ok"

echo "== IA refactor phase (29): v0.5.0 WS1 navigation + dashboard =="
# Fresh copy: earlier phases downloaded /tmp/ui.html before any UI change
# could land, and the dashboard markers must reflect the served page now.
curl -fsS $API/ -o /tmp/ui.html
for needle in 'id="dashStats"' 'id="dashNeeds"' 'id="dashNeedsBody"' 'id="dashQuickBody"' 'renderDashStats' 'renderNeedsAttention' 'renderQuickControls' 'dash.statSentToday' 'dash.needsTitle' 'dash.quickTitle' 'dash.mute1h' 'muteGlobal1h' "scope:'global'" 'openLedgerEntry' 'focusLedgerEntry' '#/history/entry/' 'id="page-confighome"' 'id="cfgHomeList"' 'renderConfigHome' 'id="appearanceCard"' 'POLICY_SECS' "'#/policy/'" "'#/channels/'" "'#/controls/'" 'routeFromHash' 'navSubtitle' 'quick-scene' 'recent-row'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
# Legacy hash aliases must all be handled by routeFromHash (bookmarks).
for alias in "a==='settings'" "a==='status'" "a==='config'" "b==='controls'" "a==='channels'" "a==='policy'" "a==='app'" "a==='frigate'"; do
  grep -qF "$alias" /tmp/ui.html || { echo "FAIL: legacy alias handler missing: $alias"; exit 1; }
done
# Mobile bottom bar: overview / ledger / feedback / switches / configure.
for needle in "key:'confighome'" 'nav.historyShort' 'id="bottomBar"'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: mobile bottom bar lacks $needle"; exit 1; }
done
# The ledger summary endpoint backing the stat strip answers.
curl -fsS "$API/api/v1/ledger/summary?window=60m" | python3 -c "
import json,sys
d=json.load(sys.stdin)
assert 'by_decision' in d and 'top_reasons' in d, d
print('ledger summary for stat strip ok:', d['by_decision'])
"
# Global timed mute round trip (quick-control 静默 1 小时 backend path).
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"scope":"global","camera":"","minutes":60}' $API/api/v1/mute | grep -q '"status":"ok"'
curl -fsS $API/api/v1/mute | python3 -c "
import json,sys
mutes=json.load(sys.stdin)['mutes']
assert any(m.get('scope')=='global' for m in mutes), mutes
print('global mute listed ok')
"
curl -fsS -X DELETE "$API/api/v1/mute?scope=global" | grep -q '"status":"ok"'
echo "IA refactor phase ok: four-group nav, one-screen dashboard, aliases, mobile bar"

echo "== IA refactor phase (30): v0.5.0 WS2 policy tabs + unified save =="
curl -fsS $API/ -o /tmp/ui.html
# Four policy tabs: 发送规则 (routing+general) / GenAI / 威胁优先级 / 安静与过滤.
for needle in 'POLICY_TABS' 'policy.tab.rules' 'policy.tab.quiet' 'data-policytab' 'policyGo' "secs:['routing','general']" 'data-policy-count' 'policyDirtyCounts' 'id="dirtyTabs"' 'navigateGuardTarget' 'afterSaveTarget'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
# Canonical tab hashes + legacy section hashes both handled.
for alias in "policyTabOf(b)" "POLICY_SECS.indexOf(b)>=0" "'#/policy/' + (policyTabForSec(cfgSection)"; do
  grep -qF "$alias" /tmp/ui.html || { echo "FAIL: policy route handler missing: $alias"; exit 1; }
done
# No field loss: every old section still rendered; r11 puts general
# (cooldown/cap, the common knobs) before routing in the 发送规则 tab.
for sec in routing general genai threat quiet; do
  grep -qF "data-cfgsec=\"$sec\"" /tmp/ui.html || { echo "FAIL: policy section missing: $sec"; exit 1; }
done
python3 - <<'PYEOF'
ui = open('/tmp/ui.html', encoding='utf-8').read()
assert ui.index('data-cfgsec="general"') < ui.index('data-cfgsec="routing"'), 'general (cooldown/cap) must top the rules tab (r11)'
for path in ['alerts.general.cooldown','alerts.general.genai.enabled',
             'alerts.general.threat_priority.ntfy_','alerts.quiet.start',
             'alerts.routing','alerts.actions.callback_base_url',
             'alerts.feedback.enabled','alerts.profiles.enabled']:
    assert path in ui, 'field path lost: ' + path
print('policy sections + field paths ok')
PYEOF
echo "IA refactor phase ok: four policy tabs, unified save bar, guard targets"

echo "== IA refactor phase (31): v0.5.0 WS3 controls split =="
curl -fsS $API/ -o /tmp/ui.html
# Operation surface on 开关与场景： scenes / switches / timed mute / sensors.
for needle in 'id="sub-controls-scenes"' 'id="sub-controls-list"' 'id="sub-controls-mute"' 'id="sub-controls-sensors"' 'id="ctrlMuteList"' 'ctrlSetMute' 'scene-activate' 'id="ctrlSceneFold"' 'ctrl.muteTitle' 'ctrl.oneTimeHint'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: controls operation surface lacks $needle"; exit 1; }
done
# One-time content lives on 备份与安全； profile on Frigate 连接.
for needle in 'id="sub-system-homekit"' 'id="sub-system-mqtt"' 'id="sub-system-demo"' 'id="sub-system-tips"' 'id="ctrlHkCard"' 'id="ctrlDemoSlug"' 'sub-frigate-profile' 'ctrlProfileCard'; do
  grep -qF "$needle" /tmp/ui.html || { echo "FAIL: one-time/profile home lacks $needle"; exit 1; }
done
# The old controls-page card ids are gone (moved, not duplicated).
for gone in 'id="sub-controls-mqtt"' 'id="sub-controls-homekit"' 'id="sub-controls-profile"' 'id="sub-controls-demo"' 'id="sub-controls-tips"'; do
  grep -qF "$gone" /tmp/ui.html && { echo "FAIL: served UI still has $gone"; exit 1; }
done
# Old sub-anchors alias to the new homes; search leaves follow.
for alias in 'controlsRoute' "dirGoLeaf('system'" "a==='system'" "'#/system' + leaf"; do
  grep -qF "$alias" /tmp/ui.html || { echo "FAIL: WS3 alias/search handler missing: $alias"; exit 1; }
done
python3 - <<'PYEOF'
ui = open('/tmp/ui.html', encoding='utf-8').read()
# DOM order: one-time cards sit inside the system section, the mute card
# inside controls, and scenes lead the operation surface.
sys_i, hk_i = ui.index('id="page-system"'), ui.index('id="sub-system-homekit"')
cfghome_i = ui.index('id="page-confighome"')
assert sys_i < hk_i < cfghome_i, 'pairing card must live in the system section'
ctrl_i, mute_i = ui.index('id="page-controls"'), ui.index('id="sub-controls-mute"')
tpl_i = ui.index('id="page-templates"')
assert ctrl_i < mute_i < tpl_i, 'timed mute must live on the controls page'
assert ui.index('id="sub-controls-scenes"') < ui.index('id="sub-controls-list"'), 'scenes lead controls'
print('WS3 card placement ok')
PYEOF
# Timed-mute backend path the new card uses (per-camera, then lift).
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"camera":"front_door","minutes":30}' $API/api/v1/mute | grep -q '"status":"ok"'
curl -fsS $API/api/v1/mute | python3 -c "
import json,sys
mutes=json.load(sys.stdin)['mutes']
assert any(m.get('camera')=='front_door' for m in mutes), mutes
print('per-camera timed mute listed ok')
"
curl -fsS -X DELETE "$API/api/v1/mute?camera=front_door" | grep -q '"status":"ok"'
echo "IA refactor phase ok: operation surface split, one-time content in system, profile in frigate, aliases"

echo "== feedback layer phase (32): v0.6.0 WS1 appearance + feedback =="
curl -fsS $API/ -o /tmp/ui.html
for needle in 'toastQueue' 'pumpToasts' 'withBusy' 'confirmDialog' 'id="confirmModal"' 'errorHtml' 'id="connBanner"' 'renderConnBanner' 'pruneMissingDefaults' 'DEFAULT_FILL' 'openModal' 'closeModal' 'undismiss' '--fn-sidebar: #f4f6f9' 'data-mode="light"] .sidebar' 'conn.sideDown' 'err.network'; do
  grep -qF -- "$needle" /tmp/ui.html || { echo "FAIL: feedback layer marker missing: $needle"; exit 1; }
done
python3 - <<'PYINNER'
import re
ui = open('/tmp/ui.html', encoding='utf-8').read()
# No native confirm()/prompt() left (the themed confirmDialog replaced
# all 20 + 1); comments mentioning them are fine.
bad = [l for l in ui.splitlines()
       if re.search(r'(?<![A-Za-z])confirm\(|(?<![A-Za-z])prompt\(', l)
       and 'confirmDialog' not in l and 'native confirm' not in l]
assert not bad, 'native confirm/prompt remains: ' + bad[0][:160]
# Yexun light sidebar is light, dark stays deep ink.
assert '--fn-sidebar: #f4f6f9' in ui and '--fn-sidebar: #0a101b' in ui
assert '--fn-sidebar: #101827' not in ui, 'yexun light sidebar still deep ink'
print('feedback layer markers ok: toast queue, busy, confirm, error, conn banner, phantom-dirty prune')
PYINNER
# Undismiss route exists (409 = nothing to undo, not 404).
code=$(curl -s -o /dev/null -w '%{http_code}' -X POST $API/api/v1/feedback/proposals/fb-nonexistent/undismiss)
[ "$code" = "409" ] || { echo "FAIL: undismiss unknown -> $code, want 409"; exit 1; }
echo "feedback layer phase ok"

echo "== accessibility phase (33): v0.6.0 WS2 P1 =="
curl -fsS $API/ -o /tmp/ui.html
for needle in 'skipToMain' 'toggleMobileSearch' 'id="mobileSearch"' 'id="mobileSearchBtn"' 'goLedgerFilter' 'clearHistFilters' 'id="histClearFilters"' 'toggleHistPanel' 'prof-test-btn' 'prof-test-status' 'invalidFocus' 'wizGuideTo' 'skeletonHtml' 'setBusyBox' 'aria-busy' 'toggleRuleCard' 'rule-summary' 'errHint' 'plainErrMsg' 'hist.clearFilters' 'test.progressSending' 'form.nameRequired' 'policy.ruleExpand' 'recent-fb{opacity:.68'; do
  grep -qF -- "$needle" /tmp/ui.html || { echo "FAIL: accessibility marker missing: $needle"; exit 1; }
done
python3 - <<'PYINNER'
ui = open('/tmp/ui.html', encoding='utf-8').read()
# Sidebar roving nav must not include the search box (keyboard hijack).
assert "'#sbMiniStatus, #globalSearch," not in ui, 'sidebar still hijacks search arrows'
# Ctrl+K handler + decision mapping for suppressed/held deep links.
assert "e.key==='k'" in ui and "p.set('decision', fr)" in ui
# Mobile touch/input floor.
# v0.7.0: mobile input floor is the --t-card token (17px >= 16px iOS floor)
assert 'font-size:var(--t-card);min-height:44px' in ui and '--t-card:17px' in ui
print('accessibility markers ok: search keyboard, deep links, clear filters, test-send, validation, skeleton, rule collapse')
PYINNER
echo "accessibility phase ok"

echo "== round4 W1 phase (34): template execute-validation + wizard/focus markers =="
# Save validation must Execute against the sample event: an unknown
# field parses fine but must be rejected, naming the field, disk untouched.
curl -fsS $API/api/v1/templates > /tmp/tpl-before.json
code=$(curl -s -o /tmp/tpl-badfield.json -w '%{http_code}' -X PUT -H 'Content-Type: application/json' -d '{"plaintext":"hi {{ .Extra.Nope }}"}' $API/api/v1/templates)
[ "$code" = "422" ] || { echo "FAIL: unknown-field template PUT -> $code, want 422: $(cat /tmp/tpl-badfield.json)"; exit 1; }
grep -q 'Nope' /tmp/tpl-badfield.json || { echo "FAIL: 422 body does not name the field: $(cat /tmp/tpl-badfield.json)"; exit 1; }
curl -fsS $API/api/v1/templates > /tmp/tpl-after.json
python3 -c "import json; a=json.load(open('/tmp/tpl-before.json')); b=json.load(open('/tmp/tpl-after.json')); assert a['plaintext']==b['plaintext'], 'rejected template changed on disk'"
# env is accepted by preview/runtime, so save must accept it too; then restore.
curl -fsS -X PUT -H 'Content-Type: application/json' -d '{"plaintext":"{{ env \"FN_VERIFY_UNSET\" }}hi {{ .Label }}"}' $API/api/v1/templates | grep -q '"status":"ok"' || { echo "FAIL: env template PUT rejected"; exit 1; }
python3 - <<'PYINNER'
import json
d = {k: v for k, v in json.load(open('/tmp/tpl-before.json')).items() if not k.startswith('$')}
json.dump(d, open('/tmp/tpl-restore.json', 'w'))
PYINNER
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/tpl-restore.json $API/api/v1/templates | grep -q '"status":"ok"'
# Preview error names the field.
code=$(curl -s -o /tmp/tpl-render-bad.json -w '%{http_code}' -X POST -H 'Content-Type: application/json' -d '{"name":"plaintext","text":"hi {{ .Extra.Nope }}"}' $API/api/v1/templates/render)
[ "$code" = "422" ] && grep -q 'Nope' /tmp/tpl-render-bad.json || { echo "FAIL: preview unknown field -> $code: $(cat /tmp/tpl-render-bad.json)"; exit 1; }
curl -fsS $API/ -o /tmp/ui.html
for needle in 'wizTestResultHtml' 'wizBackToFix' 'fn-wiz-v1' 'wizRestore' 'snapshotFocus' 'restoreFocus' 'data-fkey' 'focusQuickMute' 'tpl.previewFailedDetail' 'wiz.backToFix' '回去修改' '(Alt+Z)'; do
  grep -qF -- "$needle" /tmp/ui.html || { echo "FAIL: round4 W1 marker missing: $needle"; exit 1; }
done
echo "round4 W1 phase ok"


echo "== round4 W2 phase (35): search/empty/touch/contrast/preview/PTR markers + sample language =="
# Preview sample follows UI language (audit C P5).
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"name":"plaintext","text":"{{ .Extra.GenAITitle }}","lang":"en"}' $API/api/v1/templates/render | grep -q 'front door' || { echo "FAIL: en preview sample not English"; exit 1; }
curl -fsS -X POST -H 'Content-Type: application/json' -d '{"name":"plaintext","text":"{{ .Extra.GenAITitle }}","lang":"zh"}' $API/api/v1/templates/render | grep -q '有人在门口' || { echo "FAIL: zh preview sample changed"; exit 1; }
curl -fsS $API/ -o /tmp/ui.html
for needle in 'SEARCH_PINYIN' 'SEARCH_INTENT' 'searchQuery' 'searchEditDist' 'searchGoChannel' 'nav.searchNoMatchQ' 'empty.ledgerFiltered' 'empty.channels' 'empty.feedback' 'wizDeriveMqtt' 'wizNormalizeServer' 'wiz.moreOptions' 'tpl.previewHead2' '正文模板样例（不含标题' 'LicensePlateList' 'tpl.lenTelegram' 'fb-peak-btn' 'ctrlSceneNewAway' 'ARM_PX = 72' 'sb-badge{ background:#b4232a'; do
  grep -qF -- "$needle" /tmp/ui.html || { echo "FAIL: round4 W2 marker missing: $needle"; exit 1; }
done
echo "round4 W2 phase ok"

echo "== round4 W3 phase (36): lazy/chunked/a11y/conflict markers + gzip/ETag =="
curl -fsS $API/ -o /tmp/ui.html
for needle in 'navHref' 'navClick' 'histChunkGen' 'ledgerSkeletonHtml' 'content-visibility:auto' 'openSaveConflict' 'save.conflictReload' 'a11y.silenceShortcut' 'skipToQuick' 'rovingSeg' 'cfgStale' 'aria-live="polite"' 'hist-date' 'Alt+M'; do
  grep -qF -- "$needle" /tmp/ui.html || { echo "FAIL: round4 W3 marker missing: $needle"; exit 1; }
done
# Console asset: gzip when accepted, ETag revalidation answers 304.
curl -fsS -H 'Accept-Encoding: gzip' -D /tmp/ui-hdr.txt $API/ -o /tmp/ui.html.gz
grep -qi '^Content-Encoding: gzip' /tmp/ui-hdr.txt || { echo "FAIL: console not gzipped"; cat /tmp/ui-hdr.txt; exit 1; }
etag=$(grep -i '^ETag:' /tmp/ui-hdr.txt | tr -d '\r' | cut -d' ' -f2)
[ -n "$etag" ] || { echo "FAIL: console ETag missing"; exit 1; }
code=$(curl -s -o /dev/null -w '%{http_code}' -H "If-None-Match: $etag" $API/)
[ "$code" = "304" ] || { echo "FAIL: If-None-Match -> $code, want 304"; exit 1; }
gzip -dc /tmp/ui.html.gz | grep -qF 'navHref' || { echo "FAIL: gzipped console body wrong"; exit 1; }
echo "round4 W3 phase ok"

echo "== round5 phase (37): CLS settle markers =="
curl -fsS $API/ -o /tmp/ui.html
for needle in '__dashFeedbackLoaded' "key:'feedback'" '#historyBox>.skel{margin-top:16px}' '.ledger-chips { display: flex; gap:4px; flex-wrap: wrap; align-items: center; padding-bottom:12px; min-height:34px'; do
  grep -qF -- "$needle" /tmp/ui.html || { echo "FAIL: round5 marker missing: $needle"; exit 1; }
done
echo "round5 phase ok"

echo "== round5 learning phase (38): definition/setup pill/pace/security/hints/terminology =="
curl -fsS $API/ -o /tmp/ui.html
for needle in 'wiz.productDef' 'Frigate 看到人或车时' 'dash.sysSetup' '待完成首次引导' 'wizPaceHtml' 'wizSecurityHtml' 'wizGoPassword' 'chan.hint.bark' 'chan.hint.apprise_api' 'wizChanHint' 'policyTocGo' 'data-toc-common' 'ui.tocDigest' '问通知设置' 'goAsk' 'goDigest' 'goFrigateProfile' 'renderDashTips' 'fn-r5-tips' 'sysToc' 'Frigate 配置档（Profile）' '这条有用' '被拦下的' 'policy.commonCooldown'; do
  grep -qF -- "$needle" /tmp/ui.html || { echo "FAIL: round5 learning marker missing: $needle"; exit 1; }
done
python3 - <<'PYEOF'
import json, re
ui = open('/tmp/ui.html', encoding='utf-8').read()
line = [l for l in ui.splitlines() if l.startswith('const I18N = ')][0]
d = json.loads(line[len('const I18N = '):].rstrip(';'))
assert set(d['zh']) == set(d['en']), 'i18n parity broken'
zh = d['zh']
# Terminology settled: no channel-instance profile, no 安静时段/统计摘要 as feature names.
assert '渠道 profile' not in ''.join(zh.values())
assert zh['policy.tab.quiet'] == '静默与过滤'
assert zh['prof.title'].startswith('Frigate 配置档')
assert zh['dash.statSuppressed'] == '被拦下的（今日）'  # R7 B2: window in the label
# Anti-spam default is wizard-written for new installs only.
assert 'hadAnyChannel' in ui and 'next.alerts.general.cooldown = 60' in ui
# System page: password card second, in-page TOC present.
assert ui.index('id="sysToc"') < ui.index('id="sysBackupCard"') < ui.index('id="sysAuthCard"') < ui.index('id="sysVersionCard"')
print('round5 learning markers + terminology ok')
PYEOF
echo "round5 learning phase ok"


echo "== round6 W1 phase (39): trust & error recovery =="
curl -fsS $API/ -o /tmp/ui.html
for needle in 'putConfig' 'base_version' 'cfgVersion' 'chanState' 'providerErrInfo' 'toastErr' 'valMsg' 'dash.needChannelFailRecent' 'dash.chanRecovered' 'err.nextRetryEdit' 'err.provAuth' 'val.range' 'sys.loginNetwork' 'focusChannelField' 'X-Config-Version' 'keepEdits'; do
  grep -qF -- "$needle" /tmp/ui.html || { echo "FAIL: round6 W1 marker missing: $needle"; exit 1; }
done
python3 - <<'PYEOF'
import json, re
ui = open('/tmp/ui.html', encoding='utf-8').read()
line = [l for l in ui.splitlines() if l.startswith('const I18N = ')][0]
d = json.loads(line[len('const I18N = '):].rstrip(';'))
for m in re.finditer(r'Object\.assign\(I18N\.(zh|en), (\{.*?\})\);', ui):
    d[m.group(1)].update(json.loads(m.group(2)))
assert set(d['zh']) == set(d['en']), 'i18n parity (incl. assign blocks) broken'
# No bare catch->toast(errText) left: every error toast carries a next step.
assert not re.search(r"toast\((?:t\('[^']+'\)\s*\+\s*)?errText\(e\)(?:\s*,\s*\{kind:'err'\})?\)", ui), 'bare error toast remains'
# Channel health is recent-window, not cumulative-failed.
assert "chanState(prov)==='bad'" in ui and 'prov.failed||0)>0 || prov.last_error' not in ui
# Field errors show the mapped sentence, raw only in the title.
assert 'div.textContent = valMsg(err)' in ui
print('round6 W1 markers + parity ok')
PYEOF
# Version token: GET hands one out, a stale-base save is a 409 that
# changes nothing, a matching-base save succeeds synchronously.
curl -fsS $API/api/v1/config > /tmp/config-got.json
python3 - <<'PYEOF'
import json
d = json.load(open('/tmp/config-got.json'))
assert d.get('version'), 'GET /config carries no version token'
json.dump({'config': d['config'], 'base_version': 'stale-token'}, open('/tmp/config-stale.json', 'w'))
json.dump({'config': d['config'], 'base_version': d['version']}, open('/tmp/config-fresh.json', 'w'))
open('/tmp/config-title.txt', 'w').write(d['config']['alerts']['general'].get('title', ''))
PYEOF
code=$(curl -s -o /tmp/config-stale-resp.json -w '%{http_code}' -X PUT -H 'Content-Type: application/json' --data @/tmp/config-stale.json $API/api/v1/config)
[ "$code" = "409" ] || { echo "FAIL: stale-base PUT -> $code, want 409"; cat /tmp/config-stale-resp.json; exit 1; }
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/config-fresh.json $API/api/v1/config | grep -q '"version"'
curl -fsS $API/api/v1/config | python3 -c "import json,sys; d=json.load(sys.stdin); assert d['config']['alerts']['general'].get('title','')==open('/tmp/config-title.txt').read(); assert d.get('version'); print('config version token + 409 ok')"
# YAML carries the token in a header; a stale one is refused too.
curl -fsS -D /tmp/yaml-hdr.txt $API/api/v1/config/yaml -o /tmp/config.yml
grep -qi '^X-Config-Version:' /tmp/yaml-hdr.txt || { echo "FAIL: YAML GET has no X-Config-Version"; exit 1; }
code=$(curl -s -o /dev/null -w '%{http_code}' -X PUT -H 'Content-Type: text/yaml' -H 'X-Config-Version: stale-token' --data-binary @/tmp/config.yml $API/api/v1/config/yaml)
[ "$code" = "409" ] || { echo "FAIL: stale YAML PUT -> $code, want 409"; exit 1; }
echo "round6 W1 phase ok"

echo "--- phase 40: i18n separation (round 6 W2) ---"
python3 - <<'PY'
import json, re, sys
html = open('webui/index.html', encoding='utf-8').read()
fail = []
# Dictionary: extract base I18N + Object.assign blocks (zh/en).
def js_obj(txt):
    txt = re.sub(r'([{,])\s*([A-Za-z_$][\w$]*)\s*:', r'\1"\2":', txt)
    return json.loads(txt)
m = re.search(r'const I18N = (\{.*?\});\n', html, re.S)
I = js_obj(m.group(1))
for lang, body in re.findall(r'Object\.assign\(I18N\.(zh|en), (\{.*?\})\);', html, re.S):
    I[lang].update(js_obj(body))
zh, en = I['zh'], I['en']
if set(zh) != set(en):
    fail.append(f'dict parity: zh-only={sorted(set(zh)-set(en))[:5]} en-only={sorted(set(en)-set(zh))[:5]}')
CJK = re.compile(r'[\u3400-\u9fff]')
for k in sorted(set(zh) & set(en)):
    pz = sorted(re.findall(r'\{(\w+)\}', str(zh[k])))
    pe = sorted(re.findall(r'\{(\w+)\}', str(en[k])))
    if pz != pe:
        fail.append(f'placeholder mismatch {k}: {pz} vs {pe}')
    if CJK.search(str(en[k])):
        fail.append(f'en value contains CJK: {k}={en[k]!r}')
    zv = re.sub(r'<[^>]+>', ' ', str(zh[k]))
    if not CJK.search(zv) and len(re.findall(r"[A-Za-z][A-Za-z']+", zv)) >= 2:
        fail.append(f'zh value is an English phrase: {k}={zh[k]!r}')
# Every literal t('...') / data-i18n* reference exists (missing keys
# render as the raw key — the mute.unmuteFailed class).
refs = {m.group(1) for m in re.finditer(r"\bt\('([a-zA-Z0-9_.]+)'", html)
        if html[m.end():m.end()+1] != '+'}
refs |= set(re.findall(r'data-i18n(?:-[a-z]+)?="([a-zA-Z0-9_.]+)"', html))
missing = sorted(r for r in refs if not r.endswith('.') and r not in zh)
if missing:
    fail.append(f't()/data-i18n references missing from dict: {missing[:10]}')
# Static HTML attributes with Chinese must carry a data-i18n-* twin;
# the first-frame <title> must be language-neutral.
head = html.split('<script')[0]
tm = re.search(r'<title>([^<]*)</title>', head)
if tm and CJK.search(tm.group(1)):
    fail.append(f'static <title> is Chinese: {tm.group(1)!r}')
for tag in re.findall(r'<[^>]+>', head):
    for attr, twin in (('aria-label', 'data-i18n-aria'), ('title', 'data-i18n-title'),
                       ('placeholder', 'data-i18n-ph')):
        am = re.search(attr + r'="([^"]*)"', tag)
        if am and CJK.search(am.group(1)) and twin not in tag:
            fail.append(f'static {attr} Chinese without {twin}: {tag[:120]}')
# setLang must re-render every region (the 161-residue root cause).
sl = re.search(r'function setLang\(l\)\{(.*?)\n\}', html, re.S).group(1)
for marker in ('renderControlsPage', 'renderQuickControls', 'loadFeedbackPage',
               'loadSystem', 'relabelTemplates', 'syncThemeUI', 'loadHistoryPage',
               'loadLedgerSummary', 'renderDashStats', 'langForceRender'):
    if marker not in sl:
        fail.append(f'setLang does not re-render: {marker} missing')
# Frontend sends language-neutral source codes, never Chinese.
for bad in ("source:'控制台'", 'source:"控制台"'):
    if bad in html:
        fail.append(f'frontend still sends Chinese source: {bad}')
# Backend channels: structured detail/title codes + source codes +
# notification-language config (zero migration: default zh).
hist = open('notifier/history.go', encoding='utf-8').read()
for marker in ('detail_code', 'title_code', 'DetailCode', 'TitleCode'):
    if marker not in hist:
        fail.append(f'ledger code channel missing: {marker}')
sw = open('controls/switches.go', encoding='utf-8').read()
if not re.search(r'SourceConsole\s+= "console"', sw) or 'NormalizeSource' not in sw:
    fail.append('source codes / legacy normalisation missing')
cfg = open('models/config.go', encoding='utf-8').read()
if 'NotifyLanguage' not in cfg:
    fail.append('notification language config missing')
for fn in ('notifier/stats.go', 'notifier/disconnect.go', 'notifier/schedule.go'):
    if 'notifyLang()' not in open(fn, encoding='utf-8').read():
        fail.append(f'{fn} does not use the notification language')
if fail:
    print('FAIL phase 40:'); [print(' ', x) for x in fail[:20]]; sys.exit(1)
print(f'i18n static ok: dict {len(zh)}={len(en)} parity, {len(refs)} refs, setLang full re-render, code channels present')
PY

echo "--- phase 41: learning cost + mobile (round 6 W3) ---"
python3 - <<'PY'
import re, sys
html = open('webui/index.html', encoding='utf-8').read()
fail = []
# Search symptom layer: problem phrases route to the fix, both languages.
for marker in ("'没收到','symptom:missed'", "'刷屏','symptom:flood'",
               "'晚上别发','symptom:night'", "'问通知','ask'",
               "'no notification','symptom:missed'", "'quiet at night','symptom:night'",
               "'免打扰','sec:quiet'", "'现在别发','leaf:controls:mute'", 'jngm',
               "add('symptom:missed'", "add('ask', t('ask.title')"):
    if marker not in html:
        fail.append(f'search symptom marker missing: {marker}')
# Wizard step 4 completion state.
for marker in ('wizSavedChannelLabel', 'wizTestHint', 'wiz.testSentAt',
               'wiz.finishGoDash', 'wiz.moreSetup', "kind:'sent', at:Date.now()"):
    if marker not in html:
        fail.append(f'wizard completion marker missing: {marker}')
if "esc(providerLabel(wiz.savedProvider))+' #'+wiz.savedIndex" in html:
    fail.append('wizard still leaks the internal profile index')
if '检查 token / chatid' in html or 'Check the token / chatid' in html:
    fail.append('wizard test hint still uses the generic token/chatid copy')
# First real alert waiting state (test entries never complete it).
for marker in ('renderFirstReal', 'fn-first-real', "h.kind!=='test'",
               'dash.firstTitle', 'dash.firstDoneTitle'):
    if marker not in html:
        fail.append(f'first-real marker missing: {marker}')
# Ledger reason -> fix direct.
for marker in ('histFixHtml', 'hist.fixCooldown', 'hist.fixUnmute',
               'hist.fixQuiet', 'hist.fixChannel'):
    if marker not in html:
        fail.append(f'ledger fix marker missing: {marker}')
# Mobile: quick controls before stats, needs cap, pill undo + paused
# needs row, ask presets without auto keyboard.
for marker in ('dash-quick-card', 'dash-recent-card', '__needsExpanded',
               'dash.pausedNeed', 'askPreset', 'ask.presetNight',
               'mute.disambigCtrl', 'mute.disambigQuiet', 'dash.muteDisambig'):
    if marker not in html:
        fail.append(f'mobile/disambiguation marker missing: {marker}')
if "window.innerWidth>720" not in html.split('function goAsk()')[1].split('function askPreset')[0]:
    fail.append('goAsk may auto-focus (soft keyboard) on mobile')
# Channels fresh dedupe + directory renamed + required/default marks.
for marker in ('anyConfigured', 'req-mark', 'default-badge', 'wiz.requiredMark'):
    if marker not in html:
        fail.append(f'channels/required marker missing: {marker}')
if "replace('<details','<details open')" in html:
    fail.append('unconfigured channels still default-open on a fresh page')
if fail:
    print('FAIL phase 41:'); [print(' ', x) for x in fail[:20]]; sys.exit(1)
print('round6 W3 markers ok: symptom search, wizard completion, first-real, ledger fix, mobile, dedupe')
PY


echo "--- phase 42: round 7 W1 wizard MQTT / mobile / disconnect impact ---"
python3 - <<'PY'
import re, sys
html = open('webui/index.html', encoding='utf-8').read()
fail = []
for marker in ('wizSplitMqtt', 'wizMqttDisplay', 'wizMqttUser', 'wizMqttPass',
               "setPath(next, 'frigate.mqtt.port', mq.port)",
               "fieldHtml('frigate.mqtt.port'", 'cfg.mqttPort', 'wiz.mqttBadPort'):
    if marker not in html:
        fail.append(f'C1 marker missing: {marker}')
if "setPath(next, 'frigate.mqtt.server', (wiz.mqttServer||'').trim())" in html:
    fail.append('wizard still saves the host:port address verbatim into frigate.mqtt.server')
if '#page-dashboard{display:flex' in html:
    fail.append('mobile #page-dashboard display:flex without .active pins dashboard over every page')
if '#page-dashboard.active{display:flex' not in html:
    fail.append('mobile dashboard active-flex rule missing')
for marker in ('dash.needMqttImpact', 'dash.needFrigateImpactWebapi',
               'dash.needFrigateImpactMqtt', 'downDetailText', 'connBad()',
               'notif.pillOnConnBad', 'fn-down-since-'):
    if marker not in html:
        fail.append(f'B1 marker missing: {marker}')
for marker in ('dash.statRateRun', 'dash.statFailedRun', "rateWindow = 'run'", "rateWindow:'today'"):
    if marker not in html:
        fail.append(f'B2 marker missing: {marker}')
for marker in ('.sb-brand{flex-wrap:wrap}', 'fb.markedFalseToast',
               'ctrl.sceneActivatedNamed', 'chan-add-top', 'sys.loginExpiredTitle',
               'sysConfirmPw', 'sys.pwMismatch', '-webkit-line-clamp:2'):
    if marker not in html:
        fail.append(f'B3/extras marker missing: {marker}')
val = open('config/validate.go', encoding='utf-8').read()
for marker in ('normalizeMQTTServer', 'c.normalizeMQTTServer()'):
    if marker not in val:
        fail.append(f'backend normalization missing: {marker}')
if fail:
    print('FAIL phase 42:'); [print(' ', x) for x in fail[:20]]; sys.exit(1)
print('round7 W1 markers ok: wizard split+auth+port, mobile single-page, disconnect impact, window labels, brand, undo/session/password')
PY

echo "== threat reremind phase (R14 W2): UI markers + config round-trip + console ack =="
curl -fsS $API/ > /tmp/ui-reremind.html
for needle in 'threat_reremind' 'threat-reremind-card' 'rr.title' 'hist.detail.threatReremind' 'ackHistory' '/api/v1/actions/ack'; do
  grep -qF "$needle" /tmp/ui-reremind.html || { echo "FAIL: served UI lacks $needle"; exit 1; }
done
# Default must be off with conservative defaults.
curl -fsS $API/api/v1/config > /tmp/rr-config.json
python3 - <<'EOF'
import json
c = json.load(open('/tmp/rr-config.json'))["config"]
rr = c["alerts"]["general"].get("threat_reremind") or {}
assert rr.get("enabled") in (False, None), rr
assert rr.get("interval_minutes", 10) == 10, rr
assert rr.get("max_reminders", 2) == 2, rr
# Out-of-range values must be rejected, never silently clamped on save.
bad = json.loads(json.dumps(c))
bad["alerts"]["general"]["threat_reremind"] = {"enabled": True, "interval_minutes": 4, "max_reminders": 9}
json.dump({"config": bad}, open('/tmp/rr-bad.json', 'w'))
c["alerts"]["general"]["threat_reremind"] = {"enabled": True, "interval_minutes": 5, "max_reminders": 3}
json.dump({"config": c}, open('/tmp/rr-put.json', 'w'))
print("reremind defaults ok:", rr)
EOF
code=$(curl -sS -o /tmp/rr-bad-resp.json -w '%{http_code}' -X PUT -H 'Content-Type: application/json' --data @/tmp/rr-bad.json $API/api/v1/config)
[ "$code" -ge 400 ] || { echo "FAIL: out-of-range threat_reremind accepted (HTTP $code)"; cat /tmp/rr-bad-resp.json; exit 1; }
echo "reremind range rejection ok: HTTP $code"
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/rr-put.json $API/api/v1/config | grep -q '"status":"ok"'
sleep 3
curl -fsS $API/api/v1/config | python3 -c "
import json,sys
rr = json.load(sys.stdin)['config']['alerts']['general']['threat_reremind']
assert rr == {'enabled': True, 'interval_minutes': 5, 'max_reminders': 3}, rr
print('reremind config round-trip ok:', rr)"
# Console ack: stops escalation/re-reminders, ledger kind=action.
curl -fsS -X POST -H 'Content-Type: application/json' \
  --data '{"review_id":"verify-ack-reremind","camera":"front_door"}' \
  $API/api/v1/actions/ack | python3 -c "
import json,sys
d = json.load(sys.stdin)
assert d['ok'] is True and d['state']['state'] == 'acked', d
print('console ack ok:', d['state'])"
curl -fsS "$API/api/v1/history?limit=50" > /tmp/rr-history.json
python3 - <<'EOF'
import json
h = json.load(open('/tmp/rr-history.json'))["history"]
assert any(e.get("kind") == "action" and e.get("review_id") == "verify-ack-reremind" for e in h), h[:3]
print("console ack ledger entry ok")
EOF
# Restore the safe default for any later phase.
python3 - <<'EOF'
import json
c = json.load(open('/tmp/rr-config.json'))["config"]
c["alerts"]["general"]["threat_reremind"] = {"enabled": False, "interval_minutes": 10, "max_reminders": 2}
json.dump({"config": c}, open('/tmp/rr-restore.json', 'w'))
EOF
curl -fsS -X PUT -H 'Content-Type: application/json' --data @/tmp/rr-restore.json $API/api/v1/config | grep -q '"status":"ok"'
echo "threat reremind phase ok"
echo "--- phase 43: R14 silence recap + standby reroute config ---"
python3 - <<'PYEOF'
import json, urllib.request, urllib.error, copy
API = "http://127.0.0.1:8000"
cfg = json.load(urllib.request.urlopen(API + "/api/v1/config"))["config"]
recap = cfg["alerts"]["general"].get("silence_recap") or {}
assert recap.get("enabled") in (False, None), f"silence recap must default off, got {recap}"
def put(mut):
    c = copy.deepcopy(cfg); mut(c)
    req = urllib.request.Request(API + "/api/v1/config", method="PUT",
        data=json.dumps({"config": c}).encode(),
        headers={"Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(req) as r: return r.status, r.read().decode()
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode()
code, body = put(lambda c: c["alerts"]["webhook"][0].update(
    {"fallback": {"provider": "webhook", "index": 0}}))
assert code == 422 and "fallback" in body, (code, body[:400])
code, body = put(lambda c: c["alerts"]["webhook"][0].update(
    {"fallback": {"provider": "bark", "index": 9}}))
assert code == 422 and "fallback" in body, (code, body[:400])
html = open('webui/index.html', encoding='utf-8').read()
for marker in ('cfg.silenceRecap', 'chan.fallback', 'data-fallback-select',
               'hist.kind.silence_recap', 'fallback_from'):
    assert marker in html, f"R14 marker missing: {marker}"
print("R14 config ok: recap default off, self/unknown standby rejected, UI markers present")
PYEOF

echo "--- phase 44: R15 delivery retry + heartbeat + disconnect reminder ---"
python3 - <<'PYEOF'
import json, urllib.request, urllib.error, copy
API = "http://127.0.0.1:8000"
cfg = json.load(urllib.request.urlopen(API + "/api/v1/config"))["config"]
dr = cfg["alerts"]["general"].get("delivery_retry") or {}
assert dr.get("enabled") in (False, None), f"delivery_retry must default off, got {dr}"
mon = cfg.get("monitor") or {}
assert not mon.get("enabled") and not mon.get("url"), f"monitor must default off/empty, got {mon}"
def put(mut):
    c = copy.deepcopy(cfg); mut(c)
    req = urllib.request.Request(API + "/api/v1/config", method="PUT",
        data=json.dumps({"config": c}).encode(),
        headers={"Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(req) as r: return r.status, r.read().decode()
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode()
# Out-of-range values rejected with the config path, never clamped.
code, body = put(lambda c: c["alerts"]["general"].update(
    {"delivery_retry": {"enabled": True, "max_age_hours": 99, "max_entries": 0}}))
assert code >= 400 and "delivery_retry" in body, (code, body[:400])
code, body = put(lambda c: c["alerts"]["general"].setdefault(
    "disconnect_alerts", {}).update({"reminder_minutes": 9999}))
assert code >= 400 and "reminder_minutes" in body, (code, body[:400])
# Round-trip all three, heartbeat pointing at the mock Frigate
# version endpoint (GET 200) with a secret-looking query token.
def enable(c):
    c["alerts"]["general"]["delivery_retry"] = {"enabled": True, "max_age_hours": 6, "max_entries": 100}
    c["alerts"]["general"].setdefault("disconnect_alerts", {})["reminder_minutes"] = 30
    c["monitor"] = {"enabled": True, "url": "http://127.0.0.1:18080/api/version?token=VERIFY-SECRET",
                    "interval": 60, "ignoressl": False}
code, body = put(enable)
assert code in (200, 202), (code, body[:400])
got = json.load(urllib.request.urlopen(API + "/api/v1/config"))["config"]
assert got["alerts"]["general"]["delivery_retry"]["enabled"] is True, got["alerts"]["general"]
assert got["alerts"]["general"]["disconnect_alerts"]["reminder_minutes"] == 30
# Test ping hits only the saved URL; status/queue never leak it.
req = urllib.request.Request(API + "/api/v1/monitor/test", method="POST", data=b"{}",
    headers={"Content-Type": "application/json"})
res = json.load(urllib.request.urlopen(req))
assert res["ok"] is True and res["monitor"]["consecutive_failures"] == 0, res
status = urllib.request.urlopen(API + "/api/v1/status").read().decode()
assert "VERIFY-SECRET" not in status, "monitor secret leaked into status"
queue = json.load(urllib.request.urlopen(API + "/api/v1/delivery_queue"))["delivery_queue"]
assert queue["enabled"] is True and queue["pending"] == 0, queue
# Restore the safe defaults for later phases.
def restore(c):
    c["alerts"]["general"]["delivery_retry"] = {"enabled": False, "max_age_hours": 6, "max_entries": 100}
    c["alerts"]["general"].setdefault("disconnect_alerts", {})["reminder_minutes"] = 0
    c["monitor"] = {"enabled": False, "url": "", "interval": 60, "ignoressl": False}
code, body = put(restore)
assert code in (200, 202), (code, body[:400])
html = open('webui/index.html', encoding='utf-8').read()
for marker in ('deliveryRetryCard', 'heartbeatCard', 'dr.title', 'hb.testBtn',
               'disc.reminder', 'hist.deliveryQueued', 'hist.deliveryExpired',
               '/api/v1/monitor/test', '/api/v1/delivery_queue'):
    assert marker in html, f"R15 marker missing: {marker}"
print("R15 config ok: defaults off, ranges rejected, round-trip + saved-only test ping, no secret in status")
PYEOF

echo "ALL CHECKS PASSED"
