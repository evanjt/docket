#!/usr/bin/env python3
"""A logging proxy in front of a docket server: one JSON line per request, with an optional delay.

    python3 -I measure/requests.py LISTEN_PORT UPSTREAM_PORT LOG [DELAY_MS]

Each line holds the request's start and end (seconds since the proxy started), the client's port
(a new port is a new connection), the method, the path and query, the status, the bytes up and down
and the server's own time. DELAY_MS, when given, holds each request that long before it is passed
on, a round trip of a slow link; the connection setup is not delayed. Streams (`/changes`) are
passed through unlogged after their first line.
"""

import http.client
import json
import socket
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LISTEN, UPSTREAM, LOG = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
DELAY = float(sys.argv[4]) / 1000 if len(sys.argv) > 4 else 0.0
T0 = time.monotonic()
lock = threading.Lock()
out = open(LOG, "a", buffering=1)


class Proxy(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def setup(self):
        super().setup()
        self.connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)

    def log_message(self, *args):
        pass

    def relay(self):
        start = time.monotonic() - T0
        length = int(self.headers.get("content-length") or 0)
        body = self.rfile.read(length) if length else None
        if DELAY:
            time.sleep(DELAY)
        up = http.client.HTTPConnection("127.0.0.1", UPSTREAM, timeout=60)
        headers = {k: v for k, v in self.headers.items() if k.lower() not in ("host", "connection")}
        t = time.monotonic()
        up.request(self.command, self.path, body=body, headers=headers)
        resp = up.getresponse()
        if self.path.startswith("/changes"):
            self.send_response(resp.status)
            for k, v in resp.getheaders():
                self.send_header(k, v)
            self.end_headers()
            self.write_line(start, resp.status, length, 0, 0.0, stream=True)
            try:
                while chunk := resp.read1(65536):
                    self.wfile.write(chunk)
                    self.wfile.flush()
            except OSError:
                pass
            return
        data = resp.read()
        served = time.monotonic() - t
        self.send_response(resp.status)
        for k, v in resp.getheaders():
            if k.lower() not in ("transfer-encoding", "connection", "content-length"):
                self.send_header(k, v)
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)
        up.close()
        self.write_line(start, resp.status, length, len(data), served)

    def write_line(self, start, status, up, down, served, stream=False):
        line = {
            "start": round(start, 4),
            "end": round(time.monotonic() - T0, 4),
            "port": self.client_address[1],
            "method": self.command,
            "path": self.path,
            "status": status,
            "up": up,
            "down": down,
            "served_ms": round(served * 1000, 2),
        }
        if stream:
            line["stream"] = True
        with lock:
            out.write(json.dumps(line) + "\n")

    do_GET = relay
    do_POST = relay


ThreadingHTTPServer(("127.0.0.1", LISTEN), Proxy).serve_forever()
