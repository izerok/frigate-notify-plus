#!/usr/bin/env python3
"""Mock Frigate HTTP + mock channels (Telegram/Bark/ntfy/Gotify/Discord/Webhook)
+ HTTP reverse proxy + forward proxy + minimal SMTP. Stdlib only.

Fault injection: header `X-Fault: <mode>` or query `?fault=<mode>` on any endpoint:
  401 403 400 404 429(retry-after:2) 500 503 slow3 slow12 hang malformed redirect
Snapshot: /api/events/<id>/snapshot.jpg 404s first N times if id startswith 'late' (N=2).
Auth: /api/login sets cookie frigate_session=ok; if header X-Need-Auth:1 on frigate
endpoints and no cookie -> 401 (simulates Frigate auth-on 8971-style).
Logs every request as JSON line to stdout.
"""
import json, socket, socketserver, ssl, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

LOCK = threading.Lock()
COUNTERS = {}
EVENTS = [{"id": "ev1", "camera": "front_door", "label": "person"}]

def log(**kw):
    kw["ts"] = round(time.time(), 3)
    with LOCK:
        print(json.dumps(kw, ensure_ascii=False), flush=True)

JPEG = bytes.fromhex("ffd8ffe000104a46494600010100000100010000ffdb004300") + b"\x08" * 64 + bytes.fromhex("ffd9")

class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def _send(self, code, body=b"", ctype="application/json", extra=None):
        if isinstance(body, (dict, list)): body = json.dumps(body).encode()
        elif isinstance(body, str): body = body.encode()
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        for k, v in (extra or {}).items(): self.send_header(k, v)
        self.end_headers()
        if body: self.wfile.write(body)
    def _fault(self, q):
        fault = self.headers.get("X-Fault") or (q.get("fault") or [None])[0]
        # Allow ?fault=malformed/<path> so base-URL profiles
        # (bark/ntfy/gotify server prefix) can inject faults.
        return fault.split("/")[0] if fault else fault
    def _handle(self, method):
        u = urlparse(self.path); path, q = u.path, parse_qs(u.query)
        n = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(n) if n else b""
        fault = self._fault(q)
        log(srv=self.server.tag, method=method, path=path, fault=fault,
            headers={k: v for k, v in self.headers.items()
                     if k.lower() in ("x-gotify-key","x-title","x-message","x-priority",
                                      "x-sequence-id","authorization","cookie","x-proxied","content-type")},
            body_len=len(body), body_head=body[:200].decode("utf-8", "replace"))
        if fault == "hang": time.sleep(60); return
        if fault == "slow3": time.sleep(3)
        if fault == "slow12": time.sleep(12)
        if fault in ("400","401","403","404","500","503"):
            return self._send(int(fault), {"error": f"mock {fault}"})
        if fault == "429zero":
            return self._send(429, {"ok": False, "error_code": 429},
                              extra={"Retry-After": "0"})
        if fault == "429":
            return self._send(429, {"ok": False, "error_code": 429, "description": "Too Many Requests: retry after 2"},
                              extra={"Retry-After": "2"})
        if fault == "malformed":
            return self._send(200, b"{not json!!", "application/json")
        if fault == "redirect":
            return self._send(302, b"", extra={"Location": "/api/version"})
        tag = self.server.tag
        if tag == "frigate": return self.frigate(method, path, q, body)
        if tag == "channels": return self.channels(method, path, q, body)
        return self._send(404, {"error": "unknown server"})
    # ---- Frigate ----
    def frigate(self, method, path, q, body):
        if path == "/api/login" and method == "POST":
            try: cred = json.loads(body or b"{}")
            except Exception: cred = {}
            if cred.get("user") == "admin" and cred.get("password") == "secret":
                return self._send(200, {"message": "Login successful"},
                                  extra={"Set-Cookie": "frigate_session=ok; Path=/; HttpOnly"})
            return self._send(401, {"message": "Login failed"})
        if self.headers.get("X-Need-Auth") == "1" and "frigate_session=ok" not in (self.headers.get("Cookie") or ""):
            return self._send(401, {"message": "Unauthorized"})
        if path == "/api/version": return self._send(200, "0.18.2-mock", "text/plain")
        if path == "/api/config":
            return self._send(200, {"cameras": {"front_door": {}, "back_yard": {}}, "mqtt": {"enabled": True, "host": "mosquitto"}})
        if path == "/api/stats":
            return self._send(200, {"cameras": {"front_door": {"camera_fps": 5.0}}, "service": {"uptime": 1234}})
        if path.startswith("/api/events/") and path.endswith("/snapshot.jpg"):
            eid = path.split("/")[3]
            with LOCK:
                COUNTERS[eid] = COUNTERS.get(eid, 0) + 1; c = COUNTERS[eid]
            if eid.startswith("late") and c <= 2: return self._send(404, {"message": "not ready"})
            if eid == "missing": return self._send(404, {"message": "no snapshot"})
            return self._send(200, JPEG, "image/jpeg")
        if path.startswith("/api/events/"):
            eid = path.split("/")[3]
            score = 0.42 if eid.startswith("low") else 0.91
            return self._send(200, {"id": eid, "camera": "front_door", "label": "person",
                                    "has_snapshot": True, "has_clip": True, "top_score": score,
                                    "sub_label": ["Alice", 0.9], "zones": ["porch"],
                                    "data": {"top_score": score, "score": score}})
        if path == "/api/events":
            with LOCK: return self._send(200, list(EVENTS))
        if path == "/__inject" and method == "POST":
            with LOCK: EVENTS.append({"id": f"ev{len(EVENTS)+1}", "camera": "front_door", "label": "car"})
            return self._send(200, {"injected": True, "count": len(EVENTS)})
        return self._send(404, {"message": "not found"})
    # ---- Channels ----
    def channels(self, method, path, q, body):
        if path.startswith("/bot"):  # Telegram Bot API: /bot<token>/<method>
            m = path.rsplit("/", 1)[-1]
            if "BADTOKEN" in path:
                return self._send(401, {"ok": False, "error_code": 401, "description": "Unauthorized"})
            if m == "getUpdates": return self._send(200, {"ok": True, "result": []})
            return self._send(200, {"ok": True, "result": {"message_id": 42, "chat": {"id": 123}}})
        if path.startswith("/bark/"):  # Bark: POST /bark/<device_key>
            if path.endswith("/BADKEY"): return self._send(400, {"code": 400, "message": "device key invalid"})
            return self._send(200, {"code": 200, "message": "success", "timestamp": int(time.time())})
        if path.startswith("/ntfy/"):  # ntfy: POST /ntfy/<topic>, snapshot bytes as body
            return self._send(200, {"id": "ntfy1", "topic": path.split("/")[2], "event": "message"})
        if path == "/gotify/message":
            if self.headers.get("X-Gotify-Key") != "goodkey":
                return self._send(401, {"error": "Unauthorized", "errorCode": 401})
            return self._send(200, {"id": 7, "appid": 1, "message": "ok"})
        if path.startswith("/discord/api/webhooks/"):
            if path.endswith("/BADTOKEN"): return self._send(401, {"message": "Invalid Webhook Token", "code": 50027})
            return self._send(200, {"id": "999", "channel_id": "111"})
        if path.startswith("/webhook"):
            return self._send(200, {"received": True})
        return self._send(404, {"error": "no such mock channel"})
    do_GET = lambda s: s._handle("GET")
    do_POST = lambda s: s._handle("POST")
    do_PUT = lambda s: s._handle("PUT")

class ProxyH(BaseHTTPRequestHandler):
    """Reverse proxy: /frigate/* -> frigate upstream (strip prefix, add X-Proxied),
    /chan/* -> channels upstream. Absolute-URI form = forward proxy (reqwest proxy=)."""
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def _handle(self, method):
        n = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(n) if n else b""
        if self.path.startswith("http://"):  # forward-proxy form
            u = urlparse(self.path); host, port, path = u.hostname, u.port or 80, u.path + ("?" + u.query if u.query else "")
        elif self.path.startswith("/frigate/"):
            host, port, path = "127.0.0.1", self.server.frigate_port, self.path[len("/frigate"):]
        elif self.path.startswith("/chan/"):
            host, port, path = "127.0.0.1", self.server.chan_port, self.path[len("/chan"):]
        else:
            self.send_response(404); self.send_header("Content-Length", "0"); self.end_headers(); return
        if self.headers.get("X-Proxy-Latency"): time.sleep(float(self.headers["X-Proxy-Latency"]))
        log(srv="proxy", method=method, path=self.path, upstream=f"{host}:{port}{path}")
        import http.client
        conn = http.client.HTTPConnection(host, port, timeout=20)
        hdrs = {k: v for k, v in self.headers.items() if k.lower() not in ("host", "content-length", "proxy-connection")}
        hdrs["X-Proxied"] = "1"
        try:
            conn.request(method, path, body=body, headers=hdrs)
            r = conn.getresponse(); data = r.read()
            self.send_response(r.status)
            for k, v in r.getheaders():
                if k.lower() not in ("content-length", "transfer-encoding", "connection"): self.send_header(k, v)
            self.send_header("Content-Length", str(len(data))); self.end_headers()
            if data: self.wfile.write(data)
        except Exception as e:
            log(srv="proxy", error=str(e))
            try:
                self.send_response(502); self.send_header("Content-Length", "0"); self.end_headers()
            except Exception: pass
    do_GET = lambda s: s._handle("GET")
    do_POST = lambda s: s._handle("POST")
    do_PUT = lambda s: s._handle("PUT")

# ---- Minimal SMTP (EHLO/AUTH PLAIN+LOGIN/MAIL/RCPT/DATA; user 'bad' -> 535) ----
class SMTPH(socketserver.StreamRequestHandler):
    def handle(self):
        w = lambda s: (self.wfile.write((s + "\r\n").encode()), self.wfile.flush())
        w("220 mock ESMTP ready"); authed = False
        while True:
            line = self.rfile.readline()
            if not line: return
            cmd = line.decode("utf-8", "replace").strip()
            log(srv="smtp", cmd=cmd[:60])
            up = cmd.upper()
            if up.startswith("EHLO") or up.startswith("HELO"):
                w("250-mock greets"); w("250-AUTH PLAIN LOGIN"); w("250 SIZE 10485760")
            elif up.startswith("AUTH PLAIN"):
                import base64
                parts = cmd.split()
                cred = base64.b64decode(parts[2]).decode("utf-8", "replace") if len(parts) > 2 else ""
                if "\x00bad\x00" in cred: w("535 5.7.8 authentication failed")
                else: authed = True; w("235 2.7.0 authenticated")
            elif up.startswith("AUTH LOGIN"):
                w("334 VXNlcm5hbWU6"); user = self.rfile.readline().decode().strip()
                w("334 UGFzc3dvcmQ6"); self.rfile.readline()
                import base64
                try: user = base64.b64decode(user).decode()
                except Exception: pass
                if user == "bad": w("535 5.7.8 authentication failed")
                else: authed = True; w("235 2.7.0 authenticated")
            elif up.startswith("MAIL FROM"): w("250 2.1.0 ok")
            elif up.startswith("RCPT TO"):
                w("550 5.1.1 no such user" if "nobody@" in cmd else "250 2.1.5 ok")
            elif up == "DATA":
                w("354 end with .")
                size = 0
                while True:
                    l = self.rfile.readline()
                    if not l or l.strip() == b".": break
                    size += len(l)
                log(srv="smtp", data_bytes=size, authed=authed)
                w("250 2.0.0 queued")
            elif up == "QUIT": w("221 bye"); return
            elif up in ("RSET", "NOOP"): w("250 ok")
            else: w("502 command not implemented")

def serve(tag, port, handler=H, tls_ctx=None, bind="0.0.0.0"):
    srv = ThreadingHTTPServer((bind, port), handler)
    srv.tag = tag; srv.daemon_threads = True
    if tls_ctx: srv.socket = tls_ctx.wrap_socket(srv.socket, server_side=True)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    log(srv="boot", tag=tag, port=port, tls=bool(tls_ctx))
    return srv

if __name__ == "__main__":
    # ports: frigate 15000, channels 18080, proxy 18081, frigate-tls 18971, smtp 12525
    serve("frigate", 15000)
    serve("channels", 18080)
    px = serve("proxy", 18081, ProxyH); px.frigate_port = 15000; px.chan_port = 18080
    if len(sys.argv) > 2:
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(sys.argv[1], sys.argv[2])
        serve("frigate", 18971, tls_ctx=ctx)
    smtp = socketserver.ThreadingTCPServer(("0.0.0.0", 12525), SMTPH)
    smtp.daemon_threads = True
    threading.Thread(target=smtp.serve_forever, daemon=True).start()
    log(srv="boot", tag="smtp", port=12525)
    threading.Event().wait()
