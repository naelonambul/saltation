import hashlib
import http.client
import json
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qsl, urlsplit

TRANSFER = "/v2.0/transfer/withdraw/fin_num"
MODE = "/internal/v1/mode/live"
ORIGIN_PORT = 8080
HOP_HEADERS = {
    "connection",
    "content-length",
    "expect",
    "host",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
}
bridge_lock = threading.Lock()


def event(record):
    with bridge_lock:
        print(json.dumps(record), flush=True)
        return json.loads(sys.stdin.readline())


GENERATED_OR_PRIVATE = {
    "bank_tran_id",
    "idempotency_key",
    "password",
    "new_password",
    "pin",
    "code",
    "client_secret",
}


def stable_payload(value):
    if isinstance(value, dict):
        return {key: stable_payload(item) for key, item in value.items() if key not in GENERATED_OR_PRIVATE}
    if isinstance(value, list):
        return [stable_payload(item) for item in value]
    return value


class Proxy(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def forward(self):
        origin = http.client.HTTPConnection("bank", ORIGIN_PORT, timeout=180)
        try:
            self.relay(origin)
        except Exception as error:
            self.close_connection = True
            event({"type": "error", "detail": type(error).__name__})
        finally:
            origin.close()

    def relay(self, origin):
        url = urlsplit(self.path)
        path = url.path
        body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        record = {"type": "request", "path": path, "id": self.headers["X-Request-Id"]}
        if path == TRANSFER:
            record["fingerprint"] = hashlib.sha256(body).hexdigest()
        if path == "/card/v1/authorize":
            record["amount"] = int(json.loads(body)["amount"])
        if path == "/internal/v1/seed/accounts":
            record["accounts"] = [
                {key: account[key] for key in ("account_no", "customer_no", "opening_balance")}
                for account in json.loads(body)["accounts"]
            ]

        if self.headers.get("X-Sim-Ip") and not path.startswith("/internal/v1/seed/"):
            record["wire"] = {
                "method": self.command,
                "path": path,
                "context": {
                    name: self.headers[f"X-Sim-{name.title()}"] for name in ("ip", "region", "device")
                },
                "query": stable_payload(dict(parse_qsl(url.query, keep_blank_values=True))),
                "body": stable_payload(json.loads(body))
                if body and self.headers.get("Content-Type", "").startswith("application/json")
                else None,
            }

        decision = event(record)
        if not decision["allow"]:
            self.send_error(502, "candidate proof rejected dispatch")
            return

        headers = {key: value for key, value in self.headers.items() if key.lower() not in HOP_HEADERS}
        origin.request(self.command, self.path, body, headers)
        response = origin.getresponse()
        payload = response.read()

        if decision["fault"]:
            result = json.loads(payload)
            if path == TRANSFER:
                committed = (result.get("rsp_code"), result.get("bank_rsp_code")) == ("A0000", "000")
                details = {}
            else:
                details = {key: result.get(key) for key in ("live_started_at", "business_time")}
                committed = result.get("mode") == "LIVE" and all(details.values())
            if response.status != 200 or not committed:
                raise RuntimeError("Bank did not commit the requested fault target")
            event({"type": "committed_response_discarded", "path": path, "id": record["id"], **details})
            self.close_connection = True
            return

        self.send_response_only(response.status, response.reason)
        for key, value in response.getheaders():
            if key.lower() not in HOP_HEADERS:
                self.send_header(key, value)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(payload)

    do_GET = do_POST = do_DELETE = do_PUT = do_PATCH = do_HEAD = forward


if __name__ == "__main__":
    with ThreadingHTTPServer(("0.0.0.0", 8080), Proxy) as server:
        event({"type": "ready"})
        server.serve_forever()
