"""Run the native protocol adapters against local sing-box 1.14.9 inbounds."""

import base64
from collections import Counter, deque
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import select
import signal
import socket
import socketserver
import ssl
import subprocess
import sys
import tempfile
import threading


# These addresses exist only as DNS data. The isolated proxy rewrites
# all three to the local echo server, so a bad policy would return HTTP 200.
PUBLIC = "23.45.67.89"
PUBLIC6 = "2600:abcd:1234::1"
PRIVATE = "192.0.2.3"
rebound = set()
hits = []
questions = []


def dns_reply(query):
    question = query[12:]
    header = query[:2] + b"\x81\x80" + query[4:6]
    if question == bytes.fromhex("0000060001"):
        return header + query[6:]
    size = question[0]
    name = question[1:1 + size].decode("ascii")
    if question[1 + size:-4] != b"\x04test\0" or question[-2:] != b"\0\1":
        raise ValueError("unexpected DNS question")
    kind = int.from_bytes(question[-4:-2], "big")
    records = {"stream": [PRIVATE], "public": [PUBLIC], "six": [PUBLIC6],
               "mixed": [PUBLIC, PRIVATE], "dual": [PUBLIC, "fd00::1"], "empty": []}
    if name.startswith("rebind") and name[6:].isdecimal():
        records[name] = [PRIVATE if name in rebound else PUBLIC]
        if kind == 1:
            rebound.add(name)
    questions.append((name, kind))
    answers = []
    for address in map(ipaddress.ip_address, records[name]):
        if kind == (1 if address.version == 4 else 28):
            answers.append(b"\xc0\x0c" + question[-4:] + bytes(4) +
                           len(address.packed).to_bytes(2, "big") + address.packed)
    return header + len(answers).to_bytes(2, "big") + query[8:] + b"".join(answers)


class DNS(socketserver.BaseRequestHandler):
    def handle(self):
        query, udp = self.request
        udp.sendto(dns_reply(query), self.client_address)


class TCPDNS(socketserver.BaseRequestHandler):
    def handle(self):
        with self.request.makefile("rb") as stream:
            size = int.from_bytes(stream.read(2), "big")
            response = dns_reply(stream.read(size))
            self.request.sendall(len(response).to_bytes(2, "big") + response)


class SocksTLS(socketserver.BaseRequestHandler):
    # sing-box's SOCKS listener uses a separate TLS terminator.
    def handle(self):
        with self.server.context.wrap_socket(self.request, server_side=True) as client, \
                socket.create_connection(("127.0.0.1", self.server.port)) as backend:
            while True:
                ready, _, _ = select.select([client, backend], [], [], 8)
                if not ready:
                    return
                for source in ready:
                    data = source.recv(32768)
                    if not data:
                        return
                    (backend if source is client else client).sendall(data)


class Echo(socketserver.BaseRequestHandler):
    def handle(self):
        with self.request.makefile("rb") as stream:
            request = stream.readline(256)
            if request not in (b"GET /mock HTTP/1.1\r\n", b"GET /jump HTTP/1.1\r\n"):
                return
            headers = []
            while (line := stream.readline(4096)) and line != b"\r\n":
                headers.append(line.lower())
            host = next(h for h in headers if h.startswith(b"host: "))
            hits.append(host)
            if request.startswith(b"GET /jump "):
                self.request.sendall(b"HTTP/1.1 302 Found\r\nLocation: http://stream.test:8080/mock\r\n"
                                     b"Content-Length: 0\r\nConnection: close\r\n\r\n")
            else:
                self.request.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n"
                                     b"Connection: close\r\n\r\npatina")


class PeerControl(socketserver.BaseRequestHandler):
    """Only the test-owned child process is suspended, never the test network."""
    def handle(self):
        peer = self.server.peer
        if self.request.recv(1) != b"-":
            return
        peer.send_signal(signal.SIGSTOP)
        try:
            _, status = os.waitpid(peer.pid, os.WUNTRACED)
            if not os.WIFSTOPPED(status):
                return
            self.request.sendall(b"-")
            if self.request.recv(1) != b"+":
                return
        finally:
            peer.send_signal(signal.SIGCONT)
        self.request.sendall(b"+")


def check(tmp, dns, echo, socks):
    cert = tmp / "test.pem"
    key = tmp / "test.key"
    subprocess.run(["openssl", "req", "-x509", "-newkey", "ec",
                    "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes",
                    "-subj", "/CN=edge.test", "-addext", "subjectAltName=DNS:edge.test",
                    "-days", "1", "-keyout", key, "-out", cert], check=True)
    pin = hashlib.sha256(ssl.PEM_cert_to_DER_cert(cert.read_text())).hexdigest()
    config = {"inbounds": [], "outbounds": [{"type": "direct", "tag": "mock"}],
              "route": {"rules": [
                  {"ip_cidr": addresses, "port": remote, "action": "route",
                   "outbound": "mock", "override_address": "127.0.0.1",
                   "override_port": local.server_address[1]}
                  for addresses, remote, local in [
                      (["192.0.2.2/32"], 53, dns),
                      ([PRIVATE + "/32", PUBLIC + "/32", PUBLIC6 + "/128"], 8080, echo)]
              ] + [{"action": "reject"}]}}
    ports = []
    socks.context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    socks.context.load_cert_chain(cert, key)
    methods = {"aes-128-gcm": 0, "aes-256-gcm": 0, "chacha20-ietf-poly1305": 0,
               "2022-blake3-aes-128-gcm": 16, "2022-blake3-aes-256-gcm": 32,
               "2022-blake3-chacha20-poly1305": 32}
    for name in ("vmess", "vless", "hysteria2", "socks", "http", *methods):
        listen = 18100 + len(ports)
        inbound = {"type": name, "tag": name, "listen": "127.0.0.1", "listen_port": listen}
        if name in methods:
            length = methods[name]
            password = base64.b64encode(bytes([1]) * length).decode() if length else "generated-secret"
            inbound.update(type="shadowsocks", method=name, password=password)
        else:
            user = {"username": "generated", "password": "generated-secret"}
            if name in ("vmess", "vless"):
                user = {"uuid": "01234567-89ab-4cde-abcd-0123456789ab"}
            elif name == "hysteria2":
                user = {"password": "generated-secret"}
            inbound["users"] = [user]
            if name == "socks":
                socks.port = listen
                listen = socks.server_address[1]
            else:
                inbound["tls"] = {"enabled": True, "certificate_path": str(cert),
                                  "key_path": str(key)}
        ports.append(listen)
        config["inbounds"].append(inbound)
    path = tmp / "server.json"
    path.write_text(json.dumps(config))
    with subprocess.Popen(["sing-box", "run", "-c", path], stderr=subprocess.PIPE,
                          text=True) as proc:
        drain = None
        try:
            for line in proc.stderr:
                if "sing-box started" in line:
                    break
            else:
                raise RuntimeError("mock failed to start")
            # Continue draining the proxy log during the larger DNS matrix.
            drain = threading.Thread(target=deque, args=(proc.stderr, 0))
            drain.start()
            env = dict(os.environ, PATINA_TEST_PROXY_PIN=pin,
                       PATINA_TEST_PROXY_PORTS=",".join(map(str, ports)))
            with socketserver.TCPServer(("127.0.0.1", 18082), PeerControl) as control:
                control.peer = proc
                threading.Thread(target=control.serve_forever, daemon=True).start()
                try:
                    subprocess.run(["cargo", "test", "--offline", "--locked", "-p", "iptv-tunnel",
                                    "--lib", "--", "proxy_profiles", "--nocapture"],
                                   cwd=Path(__file__).resolve().parents[2], env=env, check=True)
                finally:
                    control.shutdown()
            expected = [f"host: {name}.test:8080\r\n".encode() for i in range(len(ports))
                        for name in ("stream", "public", "six", f"rebind{i}", "public")]
            expected.extend([b"host: stream.test:8080\r\n"] * len(ports))
            if hits != expected:
                raise RuntimeError("unexpected upstream request count or Host header")
            # A and AAAA are concurrent. Count by type without assuming
            # arrival order. The redirect must repeat both lookups.
            lookups = [name for i in range(len(ports))
                       for name in ("stream", "public", "six", "stream", "mixed", "dual",
                                    "empty", f"rebind{i}", f"rebind{i}", "public", "stream")]
            lookups.extend(["stream"] * len(ports))
            if Counter(questions) != Counter((name, kind) for name in lookups for kind in (1, 28)):
                raise RuntimeError("unexpected DNS question or missing policy check")
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
                raise
            finally:
                if drain is not None:
                    drain.join()


if __name__ == "__main__":
    # A private network namespace isolates concurrent runs. Keep every
    # port fixed inside it, with no bind-close-rebind discovery race.
    if sys.argv[1:] != ["--isolated"]:
        command = ["unshare", "--user", "--map-root-user", "--net",
                   sys.executable, __file__, "--isolated"]
        os.execvp(command[0], command)
    subprocess.run(["ip", "link", "set", "lo", "up"], check=True)
    with tempfile.TemporaryDirectory() as tmp, socketserver.UDPServer(
        ("127.0.0.1", 18053), DNS
    ) as dns, socketserver.TCPServer(("127.0.0.1", 18080), Echo) as echo, \
            socketserver.TCPServer(dns.server_address, TCPDNS) as tcp_dns, \
            socketserver.ThreadingTCPServer(("127.0.0.1", 18081), SocksTLS) as socks:
        for server in (dns, echo, tcp_dns, socks):
            threading.Thread(target=server.serve_forever, daemon=True).start()
        check(Path(tmp), dns, echo, socks)
