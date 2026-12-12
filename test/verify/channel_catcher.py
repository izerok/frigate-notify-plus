#!/usr/bin/env python3
"""Mock ntfy/Gotify/Bark receiver for the action-buttons verify phase.

Records every request (method, path, headers, body) as one JSON line in
/tmp/channel-posts.jsonl and answers a body each of the three channels
accepts as success (Bark code 200, Gotify/ntfy a JSON object).
"""
import json
from http.server import BaseHTTPRequestHandler, HTTPServer

OUT = "/tmp/channel-posts.jsonl"


class Handler(BaseHTTPRequestHandler):
    def _record(self):
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length) if length else b""
        record = {
            "method": self.command,
            "path": self.path,
            "headers": {k: v for k, v in self.headers.items()},
            "body": body.decode("utf-8", "replace"),
        }
        with open(OUT, "a", encoding="utf-8") as fh:
            fh.write(json.dumps(record, ensure_ascii=False) + "\n")
        payload = b'{"code":200,"message":"success","id":1}'
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    do_GET = _record
    do_POST = _record
    do_PUT = _record
    do_DELETE = _record

    def log_message(self, *args):
        pass


if __name__ == "__main__":
    HTTPServer(("127.0.0.1", 18083), Handler).serve_forever()
