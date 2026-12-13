#!/usr/bin/env python3
"""Tiny fake Anthropic upstream for the README demo recording.

Answers POST /v1/messages and /v1/messages/count_tokens with canned JSON so
the demo never calls a real provider and needs no API key.

    python3 docs/media/demo/mock_upstream.py 9911
"""
import json
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        length = int(self.headers.get("content-length", 0))
        body = json.loads(self.rfile.read(length) or b"{}")
        if self.path.endswith("/count_tokens"):
            out = {"input_tokens": 1200}
        else:
            out = {
                "id": "msg_demo",
                "type": "message",
                "role": "assistant",
                "model": body.get("model", "claude-opus-5-5"),
                "content": [{"type": "text", "text": "Refactor plan ready."}],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 1200, "output_tokens": 640},
            }
        data = json.dumps(out).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.send_response(404)
        self.end_headers()

    def log_message(self, *args):
        pass


if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 9911
    HTTPServer(("127.0.0.1", port), Handler).serve_forever()
