#!/usr/bin/env python3
"""Mock GitHub releases feed for webui-verify (WS-E update check).

Serves one fixed latest release so the update-check phase never
depends on live GitHub. Point FN_RELEASES_URL at
http://127.0.0.1:18083/releases/latest.
"""
import json
from http.server import BaseHTTPRequestHandler, HTTPServer

PAYLOAD = {
    "tag_name": "v99.0.0",
    "name": "v99.0.0",
    "html_url": "https://example.invalid/releases/v99.0.0",
    "draft": False,
    "prerelease": False,
}


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        body = json.dumps(PAYLOAD).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


if __name__ == "__main__":
    HTTPServer(("127.0.0.1", 18083), Handler).serve_forever()
