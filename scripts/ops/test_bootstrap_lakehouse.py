import io
import json
import os
import socket
import threading
import unittest
from contextlib import redirect_stderr, redirect_stdout
from datetime import UTC, datetime
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, HTTPServer
from unittest.mock import patch

from scripts.ops.bootstrap_lakehouse import main, sign_s3


BUCKET = "/saltation-lake"
BOOTSTRAP = "/management/v1/bootstrap"
INFO = "/management/v1/info"
WAREHOUSE = "/management/v1/warehouse"
CONFIG = "/catalog/v1/config?warehouse=saltation"
PREFIX = "39bebbca-2a1c-4eca-8e2b-7b580fe20e17"
NAMESPACES = f"/catalog/v1/{PREFIX}/namespaces"
NAMESPACE = f"{NAMESPACES}/bronze"
TABLES = f"{NAMESPACE}/tables"
TABLE = f"{TABLES}/raw_bank_events"
EMPTY_HASH = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"


class MockLakehouse(BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass

    def respond(self):
        size = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(size) if size else b""
        self.server.requests.append(
            (self.command, self.path, dict(self.headers.items()), json.loads(body) if body else None)
        )
        if self.server.responses:
            status, payload, headers = self.server.responses.pop(0)
        else:
            status, payload, headers = 500, None, {}
        if isinstance(payload, dict):
            payload = json.dumps(payload).encode()
            headers = {**headers, "Content-Type": "application/json"}
        self.send_response(status)
        for key, value in headers.items():
            self.send_header(key, value)
        self.end_headers()
        if payload and self.command != "HEAD":
            self.wfile.write(payload)

    do_HEAD = respond
    do_GET = respond
    do_POST = respond
    do_PUT = respond


class SigV4Test(unittest.TestCase):
    def test_put_and_head_signatures(self):
        vectors = {
            "PUT": "de25f8dbbce94e390fdd88a7dbbea4ce138c67acf3815c6e78ef25e24c8c18af",
            "HEAD": "1b460c062b249284d2fe6da43602486cb115ee3cff9be44753c2a661718c14e3",
        }
        for method, signature in vectors.items():
            with self.subTest(method=method):
                args = (
                    method,
                    "http://localhost:9000/saltation-lake",
                    "us-east-1",
                    "test-access",
                    "test-secret",
                    datetime(2026, 5, 6, 7, 8, 9, tzinfo=UTC),
                )
                headers = sign_s3(*args)
                self.assertEqual(headers, sign_s3(*args))
                self.assertEqual(headers, {
                    "host": "localhost:9000",
                    "x-amz-content-sha256": EMPTY_HASH,
                    "x-amz-date": "20260506T070809Z",
                    "Authorization": (
                        "AWS4-HMAC-SHA256 Credential=test-access/20260506/us-east-1/s3/aws4_request, "
                        "SignedHeaders=host;x-amz-content-sha256;x-amz-date, "
                        f"Signature={signature}"
                    ),
                })


class BootstrapTest(unittest.TestCase):
    def setUp(self):
        server = HTTPServer(("127.0.0.1", 0), MockLakehouse, bind_and_activate=False)
        self.addCleanup(server.server_close)
        server.requests = []
        server.responses = []
        self.server = server
        try:
            server.server_bind()
        except PermissionError:
            server.server_port = 9000
            self.use_socket_pairs()
        else:
            server.server_activate()
            self.start_worker(server.serve_forever, poll_interval=0.01)
            self.addCleanup(server.shutdown)
        self.endpoint = f"http://127.0.0.1:{server.server_port}"
        self.env = {
            "RUSTFS_ENDPOINT": f"{self.endpoint}/",
            "LAKEKEEPER_URL": self.endpoint,
            "RUSTFS_ACCESS_KEY": "test-access",
            "RUSTFS_SECRET_KEY": "test-secret",
        }

    def start_worker(self, target, **kwargs):
        worker = threading.Thread(target=target, kwargs=kwargs)
        worker.start()
        self.addCleanup(worker.join)

    def use_socket_pairs(self):
        def serve(peer):
            with peer:
                self.server.finish_request(peer, ("127.0.0.1", 0))

        def connect(connection):
            self.assertEqual((connection.host, connection.port), ("127.0.0.1", 9000))
            connection.sock, peer = socket.socketpair()
            connection.sock.settimeout(connection.timeout)
            peer.settimeout(connection.timeout)
            self.start_worker(serve, peer=peer)

        self.enterContext(patch.object(HTTPConnection, "connect", connect))

    def queue(self, status, body=None, **headers):
        self.server.responses.append((status, body, headers))

    def invoke(self, argv=(), code=0, error=""):
        stdout, stderr = io.StringIO(), io.StringIO()
        with patch.dict(os.environ, self.env, clear=True), redirect_stdout(stdout), redirect_stderr(stderr):
            if code == 2:
                with self.assertRaises(SystemExit) as raised:
                    main(argv)
                self.assertEqual(raised.exception.code, code)
            else:
                self.assertEqual(main(argv), code, stderr.getvalue())
        if code:
            self.assertIn(error, stderr.getvalue())
            self.assertNotIn("test-secret", stderr.getvalue())
            self.assertEqual(stdout.getvalue(), "")
        else:
            self.assertEqual(stdout.getvalue().strip(), "Lakehouse bootstrap complete")
            self.assertEqual(stderr.getvalue(), "")
        self.assertEqual(self.server.responses, [])

    def assert_requests(self, *expected):
        self.assertEqual([(verb, path) for verb, path, _, _ in self.server.requests], list(expected))

    def queue_create(self, *, table_status=200, config=None):
        self.queue(200)
        self.queue(204)
        self.queue(201)
        self.queue(200, config if config is not None else {"overrides": {"prefix": PREFIX}})
        self.queue(200)
        self.queue(table_status)

    def queue_through_warehouse_conflict(self, *, bootstrap_status=409, warehouse_status=409):
        self.queue_owned_bucket_conflict()
        self.queue(200)
        self.queue(bootstrap_status)
        self.queue(200, {"bootstrapped": True})
        self.queue(warehouse_status, {"error": {"type": "WarehouseAlreadyExists"}})

    def queue_owned_bucket_conflict(self):
        self.queue(409, b"<Error><Code>BucketAlreadyOwnedByYou</Code></Error>")

    def existing_warehouse(self, **overrides):
        profile = {
            "type": "s3",
            "bucket": "saltation-lake",
            "region": "us-east-1",
            "endpoint": f"{self.endpoint}/",
            "path-style-access": True,
            "flavor": "s3-compat",
            "sts-enabled": False,
            **overrides,
        }
        return {"name": "saltation", "storage-profile": profile}

    def queue_catalog_conflicts(self):
        self.queue(200, {"overrides": {"prefix": PREFIX}})
        self.queue(409)
        self.queue(200)
        self.queue(409)

    def test_happy_path(self):
        self.queue_create(config={"overrides": {"prefix": PREFIX}, "defaults": {"prefix": "wrong"}})
        self.invoke()
        self.assert_requests(
            ("PUT", BUCKET), ("POST", BOOTSTRAP), ("POST", WAREHOUSE),
            ("GET", CONFIG), ("POST", NAMESPACES), ("POST", TABLES),
        )
        bucket, bootstrap, warehouse, _, namespace, table = self.server.requests
        self.assertRegex(bucket[2]["X-Amz-Date"], r"^\d{8}T\d{6}Z$")
        self.assertEqual(bucket[2]["Host"], f"127.0.0.1:{self.server.server_port}")
        self.assertEqual(bucket[2]["X-Amz-Content-Sha256"], EMPTY_HASH)
        self.assertRegex(bucket[2]["Authorization"], r"Signature=[0-9a-f]{64}$")
        self.assertEqual(bootstrap[3], {"accept-terms-of-use": True})
        self.assertEqual(warehouse[3], {
            "warehouse-name": "saltation",
            "storage-profile": {
                "type": "s3", "bucket": "saltation-lake", "region": "us-east-1",
                "endpoint": self.endpoint, "path-style-access": True,
                "flavor": "s3-compat", "sts-enabled": False,
            },
            "storage-credential": {
                "type": "s3", "credential-type": "access-key",
                "aws-access-key-id": "test-access", "aws-secret-access-key": "test-secret",
            },
        })
        self.assertEqual(namespace[3], {"namespace": ["bronze"]})
        self.assertEqual(table[3]["name"], "raw_bank_events")
        schema = table[3]["schema"]
        self.assertEqual(schema["type"], "struct")
        self.assertEqual([(f["id"], f["name"], f["type"], f["required"]) for f in schema["fields"]], [
            (1, "schema", "string", True),
            (2, "event_id", "string", True),
            (3, "event_type", "string", True),
            (4, "occurred_at", "string", True),
            (5, "recorded_at", "string", True),
            (6, "request_id", "string", False),
            (7, "session_id", "string", False),
            (8, "channel", "string", True),
            (9, "payload", "string", True),
            (10, "raw_json", "string", True),
        ])

    def test_idempotent_second_run(self):
        self.queue_create()
        self.invoke()
        schema = self.server.requests[-1][3]["schema"]
        self.server.requests.clear()

        self.queue_through_warehouse_conflict()
        other = {"name": "elsewhere", "storage-profile": {}}
        self.queue(200, {"warehouses": [other, self.existing_warehouse()]})
        self.queue_catalog_conflicts()
        self.queue(200, {"metadata": {
            "current-schema-id": 4,
            "schemas": [{"schema-id": 4, **schema}, {"schema-id": 3, "fields": []}],
        }})
        self.invoke()
        self.assert_requests(
            ("PUT", BUCKET), ("HEAD", BUCKET), ("POST", BOOTSTRAP), ("GET", INFO),
            ("POST", WAREHOUSE), ("GET", WAREHOUSE),
            ("GET", CONFIG), ("POST", NAMESPACES), ("GET", NAMESPACE), ("POST", TABLES), ("GET", TABLE),
        )
        self.assertIn("Credential=test-access/", self.server.requests[1][2]["Authorization"])

    def test_rejects_forbidden_bucket(self):
        self.queue_owned_bucket_conflict()
        self.queue(403)
        self.invoke(code=1, error="Verify S3 bucket access failed (HTTP 403)")
        self.assert_requests(("PUT", BUCKET), ("HEAD", BUCKET))

    def test_split_s3_endpoints_for_registration_and_conflict_verification(self):
        warehouse_endpoint = "http://rustfs:9000"
        self.env["RUSTFS_ENDPOINT"] = "http://unused-s3:9000"
        self.env["LAKEKEEPER_S3_ENDPOINT"] = "http://unused-warehouse-s3:9000"
        argv = ("--s3-endpoint", self.endpoint, "--warehouse-s3-endpoint", f"{warehouse_endpoint}/")
        bucket_host = f"127.0.0.1:{self.server.server_port}"

        self.queue_create()
        self.invoke(argv)
        self.assertEqual(self.server.requests[0][:2], ("PUT", BUCKET))
        self.assertEqual(self.server.requests[0][2]["Host"], bucket_host)
        self.assertEqual(self.server.requests[2][3]["storage-profile"]["endpoint"], warehouse_endpoint)
        self.server.requests.clear()

        self.queue_through_warehouse_conflict()
        self.queue(200, {"warehouses": [self.existing_warehouse(endpoint=f"{warehouse_endpoint}/")]})
        self.queue(200, {"overrides": {"prefix": PREFIX}})
        self.queue(200)
        self.queue(200)
        self.invoke(argv)
        self.assert_requests(
            ("PUT", BUCKET), ("HEAD", BUCKET), ("POST", BOOTSTRAP), ("GET", INFO),
            ("POST", WAREHOUSE), ("GET", WAREHOUSE),
            ("GET", CONFIG), ("POST", NAMESPACES), ("POST", TABLES),
        )
        for request in self.server.requests[:2]:
            self.assertEqual(request[2]["Host"], bucket_host)
        self.assertEqual(self.server.requests[4][3]["storage-profile"]["endpoint"], warehouse_endpoint)
        self.server.requests.clear()

        self.queue_through_warehouse_conflict()
        self.queue(200, {"warehouses": [self.existing_warehouse()]})
        self.invoke(argv, code=1, error="warehouse storage configuration drift")
        self.assert_requests(
            ("PUT", BUCKET), ("HEAD", BUCKET), ("POST", BOOTSTRAP), ("GET", INFO),
            ("POST", WAREHOUSE), ("GET", WAREHOUSE),
        )

    def test_warehouse_s3_endpoint_environment_and_empty_values(self):
        warehouse_endpoint = "http://rustfs:9000"
        for env_endpoint, argv, expected in (
            (f"{warehouse_endpoint}/", (), warehouse_endpoint),
            ("", (), self.endpoint),
            (warehouse_endpoint, ("--warehouse-s3-endpoint", ""), self.endpoint),
        ):
            with self.subTest(env_endpoint=env_endpoint, argv=argv):
                self.env["LAKEKEEPER_S3_ENDPOINT"] = env_endpoint
                self.queue_create()
                self.invoke(argv)
                self.assertEqual(self.server.requests[2][3]["storage-profile"]["endpoint"], expected)
                self.server.requests.clear()

    def test_rejects_bucket_conflict_without_ownership_confirmation(self):
        for body in (None, b"<Error><Code>Conflict</Code></Error>", b"<Error><Code>BucketAlreadyExists</Code></Error>"):
            with self.subTest(body=body):
                self.queue(409, body)
                self.invoke(code=1, error="S3 bucket conflict did not confirm ownership")
                self.assert_requests(("PUT", BUCKET))
                self.server.requests.clear()

    def test_rejects_unconfirmed_bootstrap(self):
        self.queue(200)
        self.queue(400)
        self.queue(200, {"bootstrapped": False})
        self.invoke(code=1, error="did not confirm its bootstrap state")
        self.assert_requests(("PUT", BUCKET), ("POST", BOOTSTRAP), ("GET", INFO))

    def test_rejects_warehouse_endpoint_drift(self):
        self.queue_through_warehouse_conflict()
        self.queue(200, {"warehouses": [self.existing_warehouse(endpoint="http://other:9000")]})
        self.invoke(code=1, error="warehouse storage configuration drift")
        self.assert_requests(
            ("PUT", BUCKET), ("HEAD", BUCKET), ("POST", BOOTSTRAP), ("GET", INFO),
            ("POST", WAREHOUSE), ("GET", WAREHOUSE),
        )

    def test_rejects_other_warehouse_profile_drift(self):
        for key, value in (
            ("type", "gcs"), ("bucket", "other"), ("region", "us-west-2"),
            ("flavor", "aws"), ("path-style-access", 1), ("sts-enabled", True), ("key-prefix", "other"),
        ):
            with self.subTest(key=key):
                self.queue_through_warehouse_conflict()
                self.queue(200, {"warehouses": [self.existing_warehouse(**{key: value})]})
                self.invoke(code=1, error="warehouse storage configuration drift")

    def test_rejects_drift_in_current_table_schema(self):
        self.queue_create()
        self.invoke()
        schema = self.server.requests[-1][3]["schema"]
        self.server.requests.clear()

        self.queue_through_warehouse_conflict()
        self.queue(200, {"warehouses": [self.existing_warehouse()]})
        self.queue_catalog_conflicts()
        fields = [
            field.copy()
            for field in schema["fields"]
            if field["name"] not in ("payload", "raw_json")
        ]
        next(field for field in fields if field["name"] == "event_id")["type"] = "long"
        next(field for field in fields if field["name"] == "session_id")["required"] = True
        next(field for field in fields if field["name"] == "channel")["required"] = False
        self.queue(200, {"metadata": {
            "current-schema-id": 4,
            "schemas": [{"schema-id": 3, **schema}, {"schema-id": 4, "fields": fields}],
        }})
        self.invoke(code=1, error="schema drift for columns: event_id, session_id, channel, payload, raw_json")

    def test_rejects_unexpected_required_table_column(self):
        self.queue_create()
        self.invoke()
        schema = self.server.requests[-1][3]["schema"]
        self.server.requests.clear()
        schema["fields"].append({"id": 100, "name": "extra_required", "type": "string", "required": True})

        self.queue_through_warehouse_conflict()
        self.queue(200, {"warehouses": [self.existing_warehouse()]})
        self.queue_catalog_conflicts()
        self.queue(200, {"metadata": {"current-schema-id": 4, "schemas": [{"schema-id": 4, **schema}]}})
        self.invoke(code=1, error="schema drift for columns: extra_required")

    def test_partial_failure_retry(self):
        self.queue_create(table_status=503)
        self.invoke(code=1, error="Create Iceberg table failed (HTTP 503)")
        self.server.requests.clear()

        self.queue_owned_bucket_conflict()
        self.queue(200)
        self.queue(400)
        self.queue(200, {"bootstrapped": True})
        self.queue(400, {"error": {"type": "CreateWarehouseStorageProfileOverlap"}})
        self.queue(200, {"warehouses": [self.existing_warehouse()]})
        self.queue(200, {"defaults": {"prefix": PREFIX}})
        self.queue(409)
        self.queue(200)
        self.queue(200)
        self.invoke()
        self.assert_requests(
            ("PUT", BUCKET), ("HEAD", BUCKET), ("POST", BOOTSTRAP), ("GET", INFO), ("POST", WAREHOUSE),
            ("GET", WAREHOUSE), ("GET", CONFIG), ("POST", NAMESPACES), ("GET", NAMESPACE),
            ("POST", TABLES),
        )

    def test_uses_warehouse_name_when_prefix_is_missing(self):
        self.queue_create(config={})
        self.invoke()
        self.assertEqual(self.server.requests[-2][1], "/catalog/v1/saltation/namespaces")
        self.assertEqual(self.server.requests[-1][1], "/catalog/v1/saltation/namespaces/bronze/tables")

    def test_rejects_redirects_without_following(self):
        for status in (302, 303):
            with self.subTest(status=status):
                self.queue(200)
                self.queue(204)
                self.queue(status, Location=f"{self.endpoint}/redirect-target")
                self.invoke(code=1, error=f"Register Lakekeeper warehouse failed (HTTP {status})")
                self.assert_requests(("PUT", BUCKET), ("POST", BOOTSTRAP), ("POST", WAREHOUSE))
                self.server.requests.clear()

    def test_s3_head_redirect_does_not_forward_signed_headers(self):
        self.queue_owned_bucket_conflict()
        self.queue(302, Location=f"{self.endpoint}/redirect-target")
        self.invoke(code=1, error="Verify S3 bucket access failed (HTTP 302)")
        self.assert_requests(("PUT", BUCKET), ("HEAD", BUCKET))

    def test_bootstrap_ignores_environment_proxies(self):
        self.env["http_proxy"] = "http://127.0.0.1:1"
        self.queue_create()
        with patch("urllib.request.proxy_bypass", return_value=False):
            self.invoke()

    def test_missing_or_empty_credentials_fail_before_http(self):
        del self.env["RUSTFS_ACCESS_KEY"]
        self.invoke(code=2, error="S3 access key and secret key are required")
        self.env["RUSTFS_ACCESS_KEY"] = "test-access"
        self.invoke(
            ("--s3-secret-key", ""), code=2, error="S3 access key and secret key are required"
        )
        self.assert_requests()


if __name__ == "__main__":
    unittest.main()
