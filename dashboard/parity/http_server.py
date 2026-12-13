"""Raw responses of Python's BaseHTTPRequestHandler for tests/http_parity.rs.

The handler echoes what the dashboard's handler reads: command, path, the first and
all values of a few headers, and the body. Server and Date lines are dropped.
"""
import json
import socket
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread

OUT = Path(__file__).resolve().parents[1] / "tests" / "goldens" / "http.json"
NAMES = ("Host", "Origin", "Content-Type", "X-Forwarded-Host", "Sec-Fetch-Site")


class Echo(BaseHTTPRequestHandler):
    def _echo(self):
        body = b""
        if self.headers.get("Content-Length"):
            body = self.rfile.read(int(self.headers["Content-Length"]))
        payload = {"command": self.command, "path": self.path,
                   "get": {n: self.headers.get(n) for n in NAMES},
                   "all": {n: self.headers.get_all(n) for n in NAMES},
                   "body": body.decode("latin-1")}
        data = json.dumps(payload).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    do_GET = do_POST = _echo

    def log_message(self, *args):
        pass


REQUESTS = [
    "GET /api/startup HTTP/1.1\r\nHost: 127.0.0.1:8765\r\n\r\n",
    "GET //double//slash?x=1 HTTP/1.1\r\nHost: a\r\n\r\n",
    "POST /api/dock HTTP/1.1\r\nHost: 127.0.0.1:8765\r\nOrigin: http://127.0.0.1:8765\r\nContent-Type: application/json\r\nContent-Length: 13\r\n\r\n{\"a\": \"b\"}xyz",
    "POST /x HTTP/1.1\r\nHost: h\r\nOrigin: a\r\norigin: b\r\nContent-Type:   application/json  \r\nContent-Length: 0\r\n\r\n",
    "GET /folded HTTP/1.1\r\nHost: h\r\nOrigin: first\r\n second\r\n\r\n",
    "PUT /x HTTP/1.1\r\nHost: h\r\n\r\n",
    "HEAD /x HTTP/1.1\r\nHost: h\r\n\r\n",
    "GET /x HTTP/2.0\r\n\r\n",
    "GET /x HTTX/1.1\r\n\r\n",
    "GET /x HTTP/1.1 extra\r\n\r\n",
    "GET\r\n\r\n",
    "GET /nine\r\n",
    "POST /nine\r\n",
    "GET /x HTTP/1.a\r\n\r\n",
    "GET /x HTTP/1.1\r\n" + "".join(f"X-{i}: v\r\n" for i in range(101)) + "\r\n",
    "GET /<script> HTTP/1.1\r\nHost: h\r\n\r\n",
    "\r\n",
]


def raw(port, text):
    with socket.create_connection(("127.0.0.1", port)) as s:
        s.sendall(text.encode("latin-1"))
        s.shutdown(socket.SHUT_WR)
        chunks = []
        while True:
            data = s.recv(65536)
            if not data:
                break
            chunks.append(data)
    response = b"".join(chunks).decode("latin-1")
    return "".join(line for line in response.splitlines(keepends=True)
                   if not line.startswith(("Server: ", "Date: ")))


server = ThreadingHTTPServer(("127.0.0.1", 0), Echo)
Thread(target=server.serve_forever, daemon=True).start()
cases = [{"request": r, "response": raw(server.server_port, r)} for r in REQUESTS]
server.shutdown()
OUT.write_text(json.dumps(cases, indent=1), encoding="utf-8")
print(OUT, len(cases))
