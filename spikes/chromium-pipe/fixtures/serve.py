"""Throwaway spike server: fixtures over HTTP on 127.0.0.1, and over HTTPS with a
self-signed certificate for the certificate probe. Run with `python3 -I serve.py`.

Routes: the fixture files; /fonts/display.ttf (a macOS system font, never copied);
/redirect?to=<url> (302); everything else 404.
"""
import http.server
import os
import ssl
import subprocess
import sys
import tempfile
import threading
import urllib.parse

ROOT = os.path.dirname(os.path.abspath(__file__))
FONT = "/System/Library/Fonts/Supplemental/Georgia.ttf"


class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=ROOT, **kwargs)

    def log_message(self, fmt, *args):
        pass

    def do_GET(self):
        url = urllib.parse.urlparse(self.path)
        if url.path == "/fonts/display.ttf":
            with open(FONT, "rb") as f:
                body = f.read()
            self.send_response(200)
            self.send_header("Content-Type", "font/ttf")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if url.path == "/redirect":
            target = urllib.parse.parse_qs(url.query).get("to", ["/"])[0]
            self.send_response(302)
            self.send_header("Location", target)
            self.end_headers()
            return
        super().do_GET()


def main():
    http_port = int(sys.argv[1])
    https_port = int(sys.argv[2])
    tmp = tempfile.mkdtemp(prefix="chromium-pipe-cert-")
    key, cert = os.path.join(tmp, "key.pem"), os.path.join(tmp, "cert.pem")
    subprocess.run(
        ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2",
         "-keyout", key, "-out", cert, "-subj", "/CN=localhost",
         "-addext", "subjectAltName=DNS:localhost,IP:127.0.0.1"],
        check=True, capture_output=True,
    )
    plain = http.server.ThreadingHTTPServer(("127.0.0.1", http_port), Handler)
    secure = http.server.ThreadingHTTPServer(("127.0.0.1", https_port), Handler)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    secure.socket = context.wrap_socket(secure.socket, server_side=True)
    threading.Thread(target=secure.serve_forever, daemon=True).start()
    print(f"http://127.0.0.1:{http_port}/ https://localhost:{https_port}/ cert in {tmp}", flush=True)
    plain.serve_forever()


if __name__ == "__main__":
    main()
