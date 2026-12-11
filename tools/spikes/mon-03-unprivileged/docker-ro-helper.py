#!/usr/bin/python3 -I
# MON-SPIKE-03 prototype, throw-away host only. A read-only gate in front of
# the Docker socket: started per connection by mon03-dockro.socket
# (Accept=yes, the connection is stdin/stdout), it accepts one HTTP GET whose
# path is on a fixed allow-list, sends a request of its own making to
# /run/docker.sock and relays the answer. Everything else gets 403.
#
# Written for this spike from the Docker Engine API reference; it is an idea
# check, not the helper that would ship (that one would be Rust, fuzzed, and
# reviewed on its own).
import os
import re
import socket
import sys

DOCKER = "/run/docker.sock"
MAX_HEAD = 8192
# Paths the agent needs. Container ids only (no names), optional /v1.NN prefix.
# Deliberately absent although they are GET: /containers/{id}/json (Config.Env),
# /containers/{id}/export and /archive (file contents), /containers/{id}/attach/ws
# (websocket attach, writes stdin), /images/{name}/get, /swarm/unlockkey,
# /secrets, /configs, /info.
ALLOW = re.compile(
    r"^(/v1\.[0-9]{2})?/(_ping|version|events|containers/json"
    r"|containers/[0-9a-f]{12,64}/(logs|stats))$"
)
QUERY = re.compile(r"^[A-Za-z0-9_.,:%=&{}\[\]\"+-]{0,1024}$")


def reply(code, text):
    body = (text + "\n").encode()
    os.write(1, b"HTTP/1.1 %d %s\r\nContent-Type: text/plain\r\nContent-Length: %d\r\n"
             b"Connection: close\r\n\r\n%s" % (code, text.encode(), len(body), body))
    sys.exit(0)


def main():
    head = b""
    while b"\r\n\r\n" not in head:
        chunk = os.read(0, 1024)
        if not chunk:
            sys.exit(0)
        head += chunk
        if len(head) > MAX_HEAD:
            reply(431, "Request Header Fields Too Large")
    lines = head.split(b"\r\n\r\n", 1)[0].split(b"\r\n")
    parts = lines[0].split(b" ")
    if len(parts) != 3 or parts[2] not in (b"HTTP/1.0", b"HTTP/1.1"):
        reply(400, "Bad Request")
    if parts[0] != b"GET":
        reply(403, "Forbidden")
    target = parts[1].decode("ascii", "replace")
    path, _, query = target.partition("?")
    if not ALLOW.match(path) or not QUERY.match(query):
        reply(403, "Forbidden")
    for h in lines[1:]:
        name = h.split(b":", 1)[0].strip().lower()
        if name in (b"upgrade", b"content-length", b"transfer-encoding"):
            reply(403, "Forbidden")
    # Client headers are dropped; the request sent on is our own.
    up = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    up.connect(DOCKER)
    up.sendall(("GET %s HTTP/1.1\r\nHost: docker\r\nConnection: close\r\n\r\n" % target).encode())
    while True:
        data = up.recv(65536)
        if not data:
            break
        try:
            os.write(1, data)
        except BrokenPipeError:
            break


if __name__ == "__main__":
    main()
