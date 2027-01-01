#!/usr/bin/env python3
"""Minimal MQTT 3.1.1 broker for connect-test: CONNECT(auth frigate/secret if
credentials supplied, else anonymous; bad creds -> CONNACK rc4), SUBSCRIBE
(+/# wildcards, retained delivery), PUBLISH QoS0/1 forwarding + retained store,
PINGREQ, LWT on ungraceful drop, keepalive enforcement (1.5x).
Control port 11884 (line protocol): clients | drop <cid> | mute <cid> |
unmute <cid> | publish <topic> <payload...> | stats
mute = half-open simulation: socket stays open, broker swallows everything
(no PINGRESP, no forwarding) so client-side dead-connection detection is tested.
"""
import json, socket, struct, sys, threading, time

LOCK = threading.RLock()
LOG_LOCK = threading.Lock()
CLIENTS = {}      # cid -> Client
RETAINED = {}     # topic -> (payload, qos)
STATS = {"connects": 0, "publishes_in": 0, "forwards": 0, "pings": 0, "lwt": 0, "auth_fail": 0}

def log(**kw):
    kw["ts"] = round(time.time(), 3)
    with LOG_LOCK: print(json.dumps(kw, ensure_ascii=False), flush=True)

def enc_len(n):
    out = b""
    while True:
        b = n % 128; n //= 128
        out += bytes([b | (0x80 if n else 0)])
        if not n: return out

def enc_str(s):
    b = s.encode() if isinstance(s, str) else s
    return struct.pack("!H", len(b)) + b

def topic_match(flt, topic):
    fp, tp = flt.split("/"), topic.split("/")
    for i, f in enumerate(fp):
        if f == "#": return True
        if i >= len(tp): return False
        if f != "+" and f != tp[i]: return False
    return len(fp) == len(tp)

class Reader:
    def __init__(self, conn): self.conn, self.buf = conn, b""
    def exact(self, n):
        while len(self.buf) < n:
            d = self.conn.recv(65536)
            if not d: raise EOFError
            self.buf += d
        out, self.buf = self.buf[:n], self.buf[n:]
        return out
    def packet(self):
        b0 = self.exact(1)[0]
        mult, length = 1, 0
        while True:
            b = self.exact(1)[0]
            length += (b & 127) * mult; mult *= 128
            if not b & 128: break
        return b0, self.exact(length) if length else b""

def parse_str(data, off):
    n = struct.unpack("!H", data[off:off+2])[0]
    return data[off+2:off+2+n].decode("utf-8", "replace"), off + 2 + n

class Client:
    def __init__(self, conn, addr):
        self.conn, self.addr = conn, addr
        self.cid, self.subs, self.muted = None, [], False
        self.lwt, self.keepalive, self.last_rx, self.graceful = None, 0, time.time(), False
        self.send_lock = threading.Lock(); self.pid = 0
    def send(self, data):
        with self.send_lock: self.conn.sendall(data)
    def publish_pkt(self, topic, payload, qos, retain=False):
        self.pid = (self.pid + 1) % 65536 or 1
        vh = enc_str(topic) + (struct.pack("!H", self.pid) if qos else b"")
        flags = 0x30 | (qos << 1) | (1 if retain else 0)
        return bytes([flags]) + enc_len(len(vh) + len(payload)) + vh + payload

def forward(topic, payload, qos, retain=False, exclude=None):
    with LOCK: targets = list(CLIENTS.values())
    for c in targets:
        if c is exclude or c.muted: continue
        for flt, sq in c.subs:
            if topic_match(flt, topic):
                try:
                    c.send(c.publish_pkt(topic, payload, min(qos, sq), retain))
                    STATS["forwards"] += 1
                except Exception: pass
                break

def handle(conn, addr):
    c = Client(conn, addr); r = Reader(conn)
    try:
        while True:
            b0, data = r.packet()
            c.last_rx = time.time()
            if c.muted and (b0 >> 4) != 1:
                log(srv="broker", event="muted_swallow", cid=c.cid, ptype=b0 >> 4)
                continue
            ptype = b0 >> 4
            if ptype == 1:  # CONNECT
                proto, off = parse_str(data, 0)
                level, flags = data[off], data[off+1]
                c.keepalive = struct.unpack("!H", data[off+2:off+4])[0]; off += 4
                c.cid, off = parse_str(data, off)
                if flags & 0x04:  # will
                    wt, off = parse_str(data, off); wp, off = parse_str(data, off)
                    c.lwt = (wt, wp.encode(), (flags >> 3) & 3, bool(flags & 0x20))
                user = pw = None
                if flags & 0x80: user, off = parse_str(data, off)
                if flags & 0x40: pw, off = parse_str(data, off)
                STATS["connects"] += 1
                log(srv="broker", event="connect", cid=c.cid, proto=proto, level=level,
                    keepalive=c.keepalive, user=user, clean=bool(flags & 0x02))
                if user is not None and not (user == "frigate" and pw == "secret"):
                    STATS["auth_fail"] += 1
                    log(srv="broker", event="auth_fail", cid=c.cid)
                    c.send(b"\x20\x02\x00\x04"); return
                with LOCK:
                    old = CLIENTS.get(c.cid)
                    if old and old is not c:  # clientid takeover: kick old
                        log(srv="broker", event="takeover_kick", cid=c.cid)
                        try: old.conn.close()
                        except Exception: pass
                    CLIENTS[c.cid] = c
                c.send(b"\x20\x02\x00\x00")
            elif ptype == 8:  # SUBSCRIBE
                pid = struct.unpack("!H", data[:2])[0]; off, granted = 2, []
                while off < len(data):
                    flt, off = parse_str(data, off); q = data[off]; off += 1
                    c.subs.append((flt, q)); granted.append(128 if flt.startswith('reject/') else q)
                    log(srv="broker", event="subscribe", cid=c.cid, filter=flt, qos=q)
                c.send(b"\x90" + enc_len(2 + len(granted)) + struct.pack("!H", pid) + bytes(granted))
                with LOCK: retained = list(RETAINED.items())
                for topic, (payload, q) in retained:
                    if any(topic_match(f, topic) for f, _ in c.subs):
                        c.send(c.publish_pkt(topic, payload, q, retain=True))
            elif ptype == 3:  # PUBLISH
                qos = (b0 >> 1) & 3; retain = bool(b0 & 1)
                topic, off = parse_str(data, 0)
                pid = None
                if qos: pid = struct.unpack("!H", data[off:off+2])[0]; off += 2
                payload = data[off:]
                STATS["publishes_in"] += 1
                log(srv="broker", event="publish", cid=c.cid, topic=topic, qos=qos,
                    retain=retain, payload=payload[:120].decode("utf-8", "replace"))
                if retain:
                    with LOCK:
                        if payload: RETAINED[topic] = (payload, qos)
                        else: RETAINED.pop(topic, None)
                forward(topic, payload, qos, exclude=c)
                if qos == 1: c.send(b"\x40\x02" + struct.pack("!H", pid))
            elif ptype == 4: pass  # PUBACK
            elif ptype == 12:  # PINGREQ
                STATS["pings"] += 1; c.send(b"\xd0\x00")
            elif ptype == 14:  # DISCONNECT
                c.graceful = True; log(srv="broker", event="disconnect", cid=c.cid); return
            else:
                log(srv="broker", event="unknown_ptype", cid=c.cid, ptype=ptype)
    except Exception as e:
        log(srv="broker", event="conn_lost", cid=c.cid, err=type(e).__name__)
    finally:
        with LOCK:
            if c.cid and CLIENTS.get(c.cid) is c: del CLIENTS[c.cid]
        if c.lwt and not c.graceful:
            topic, payload, qos, retain = c.lwt
            STATS["lwt"] += 1
            log(srv="broker", event="lwt_publish", cid=c.cid, topic=topic)
            if retain:
                with LOCK: RETAINED[topic] = (payload, qos)
            forward(topic, payload, qos, exclude=c)
        try: conn.close()
        except Exception: pass

def keepalive_watch():
    while True:
        time.sleep(1)
        now = time.time()
        with LOCK: cs = list(CLIENTS.values())
        for c in cs:
            if c.keepalive and not c.muted and now - c.last_rx > c.keepalive * 1.5:
                log(srv="broker", event="keepalive_timeout_kick", cid=c.cid)
                try: c.conn.shutdown(socket.SHUT_RDWR)
                except Exception: pass

def control():
    srv = socket.socket(); srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", 11884)); srv.listen(5)
    while True:
        conn, _ = srv.accept()
        f = conn.makefile("rwb")
        for line in f:
            parts = line.decode().strip().split(" ", 2)
            cmd = parts[0] if parts else ""
            if cmd == "clients":
                with LOCK: out = [{"cid": c.cid, "subs": c.subs, "muted": c.muted} for c in CLIENTS.values()]
            elif cmd in ("drop", "mute", "unmute") and len(parts) > 1:
                with LOCK: c = CLIENTS.get(parts[1])
                if c:
                    if cmd == "drop":
                        try: c.conn.shutdown(socket.SHUT_RDWR); c.conn.close()
                        except Exception: pass
                    else: c.muted = (cmd == "mute")
                    log(srv="broker", event=f"control_{cmd}", cid=parts[1])
                out = {"ok": bool(c)}
            elif cmd == "publish" and len(parts) > 2:
                forward(parts[1], parts[2].encode(), 1)
                out = {"ok": True}
            elif cmd == "stats":
                out = dict(STATS, retained=list(RETAINED.keys()))
            else: out = {"error": "unknown command"}
            f.write((json.dumps(out) + "\n").encode()); f.flush()

if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 11883
    srv = socket.socket(); srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("0.0.0.0", port)); srv.listen(50)
    threading.Thread(target=control, daemon=True).start()
    threading.Thread(target=keepalive_watch, daemon=True).start()
    log(srv="boot", tag="broker", port=port, control=11884)
    while True:
        conn, addr = srv.accept()
        threading.Thread(target=handle, args=(conn, addr), daemon=True).start()
