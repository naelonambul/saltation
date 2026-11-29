import hashlib
import json
import socket
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
from datetime import UTC, datetime
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, HTTPServer
from threading import Barrier, Lock, Thread
from types import SimpleNamespace
from unittest.mock import Mock
from urllib.error import HTTPError

import pyarrow as pa
import pyarrow.parquet as pq
import pytest
from onnxruntime import InferenceSession

from saltation_ml import smoke
from saltation_ml.archive import S3Archive, get_object, sign_put
from saltation_ml.cli import main
from saltation_ml.config import MlConfig

FEATURES = ("channel_code", "event_type_code", "payload_len", "is_night_kst")


@pytest.fixture
def config():
    return MlConfig(s3_access_key="test-access", s3_secret_key="test-secret")


@pytest.fixture
def rows():
    return pa.table(
        {
            "channel_code": pa.array([3_100_200_500] * 20, type=pa.int64()),
            "event_type_code": pa.array([3_210_100_400, 3_800_100_600] * 10, type=pa.int64()),
            "payload_len": pa.array([15, 310] * 10, type=pa.int32()),
            "is_night_kst": pa.array([0, 1] * 10, type=pa.int32()),
            "label": pa.array([0, 1] * 10, type=pa.int32()),
        }
    )


@pytest.fixture
def catalog(monkeypatch, rows):
    catalog = Mock()
    table = catalog.load_table.return_value
    table.current_snapshot.return_value = SimpleNamespace(snapshot_id=9007199254740999)
    table.scan.return_value.to_arrow.return_value = rows
    loader = Mock(return_value=catalog)
    monkeypatch.setattr(smoke, "load_catalog", loader)
    return loader


@pytest.fixture
def s3(monkeypatch):
    requests = []
    responses = []
    objects = {}
    threads = []
    lock = Lock()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, format, *args):
            pass

        def respond(self):
            body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
            with lock:
                requests.append((self.path, self.headers, body))
                if self.command == "GET":
                    default_status = 404 if self.path not in objects else 200
                elif (
                    self.command == "PUT"
                    and self.headers.get("If-None-Match") == "*"
                    and self.path in objects
                ):
                    default_status = 412
                else:
                    default_status = 200
                status = responses.pop(0) if responses else default_status
                if 200 <= status < 300 and self.command == "PUT":
                    objects[self.path] = body
                response_body = objects[self.path] if 200 <= status < 300 and self.command == "GET" else b""
            self.send_response(status)
            if 300 <= status < 400:
                self.send_header("Location", "http://redirect.test/redirected")
            self.end_headers()
            if response_body:
                self.wfile.write(response_body)

        do_PUT = respond
        do_GET = respond

    with HTTPServer(("127.0.0.1", 9000), Handler, bind_and_activate=False) as server:

        def serve(peer):
            with peer:
                server.finish_request(peer, ("127.0.0.1", 0))

        def connect(connection):
            assert (connection.host, connection.port) == ("rustfs.test", 9000)
            connection.sock, peer = socket.socketpair()
            connection.sock.settimeout(connection.timeout)
            peer.settimeout(connection.timeout)
            worker = Thread(target=serve, args=(peer,))
            worker.start()
            threads.append(worker)

        monkeypatch.setattr(HTTPConnection, "connect", connect)
        monkeypatch.setenv("http_proxy", "http://proxy.test:3128")
        monkeypatch.setenv("no_proxy", "")
        yield "http://rustfs.test:9000", requests, responses, objects
        for worker in threads:
            worker.join(timeout=5)


@pytest.mark.parametrize(
    ("name", "value"),
    [
        ("RUSTFS_ACCESS_KEY", None),
        ("RUSTFS_SECRET_KEY", None),
        ("RUSTFS_ACCESS_KEY", ""),
        ("RUSTFS_SECRET_KEY", "  "),
    ],
)
def test_missing_credentials_fail_closed(monkeypatch, name, value):
    monkeypatch.setenv("RUSTFS_ACCESS_KEY", "access")
    monkeypatch.setenv("RUSTFS_SECRET_KEY", "secret")
    if value is None:
        monkeypatch.delenv(name)
    else:
        monkeypatch.setenv(name, value)
    with pytest.raises(ValueError, match="RUSTFS_ACCESS_KEY and RUSTFS_SECRET_KEY are required"):
        MlConfig.from_args([])


def test_config_env_and_cli_precedence(monkeypatch, config):
    env_vars = {
        "RUSTFS_ACCESS_KEY": config.s3_access_key,
        "RUSTFS_SECRET_KEY": config.s3_secret_key,
    }
    for name in (
        "LAKEKEEPER_URL",
        "SALTATION_WAREHOUSE",
        "RUSTFS_ENDPOINT",
        "AWS_REGION",
        "SALTATION_LAKE_BUCKET",
        "ML_MODEL_VERSION",
        "ML_SNAPSHOT_ID",
        "ML_SEED",
    ):
        monkeypatch.delenv(name, raising=False)
    for name, value in env_vars.items():
        monkeypatch.setenv(name, value)
    assert MlConfig.from_args([]) == config
    monkeypatch.setenv("ML_MODEL_VERSION", "from-env")
    monkeypatch.setenv("ML_SNAPSHOT_ID", "9007199254740999")
    monkeypatch.setenv("ML_SEED", "17")
    parsed = MlConfig.from_args(["--model-version", "override", "--seed", "19"])
    assert (parsed.model_version, parsed.snapshot_id, parsed.seed) == ("override", 9007199254740999, 19)


def test_current_snapshot_is_pinned(config, rows, catalog):
    snapshot_id, result = smoke.load_snapshot(config)
    assert snapshot_id == 9007199254740999
    assert result.equals(rows)
    catalog.assert_called_once_with(
        "saltation",
        type="rest",
        uri="http://lakekeeper:8181/catalog",
        warehouse="saltation",
        **{
            "py-io-impl": "pyiceberg.io.pyarrow.PyArrowFileIO",
            "s3.endpoint": "http://rustfs:9000",
            "s3.access-key-id": "test-access",
            "s3.secret-access-key": "test-secret",
            "s3.region": "us-east-1",
            "s3.path-style-access": "true",
        },
    )
    catalog.return_value.load_table.assert_called_once_with("ai_ready.smoke_features")
    catalog.return_value.load_table.return_value.scan.assert_called_once_with(snapshot_id=snapshot_id)


def test_missing_current_snapshot_fails(config, catalog):
    table = catalog.return_value.load_table.return_value
    table.current_snapshot.return_value = None
    with pytest.raises(ValueError, match="has no current snapshot"):
        smoke.load_snapshot(config)
    table.scan.assert_not_called()


def test_training_and_onnx_parity(rows):
    assert smoke.FEATURE_NAMES == FEATURES
    first = smoke.train_and_verify(rows, seed=42)
    second = smoke.train_and_verify(rows.take(list(reversed(range(rows.num_rows)))), seed=42)
    assert first.onnx == second.onnx
    assert 0 <= first.max_abs_diff < 1e-4
    assert first.accuracy == 1
    (model_input,) = InferenceSession(first.onnx, providers=["CPUExecutionProvider"]).get_inputs()
    assert (model_input.name, model_input.shape, model_input.type) == ("features", [None, 4], "tensor(float)")


def test_sigv4_matches_repository_reference(config):
    headers = sign_put(
        config, "http://localhost:9000/saltation-lake", b"", datetime(2026, 5, 6, 7, 8, 9, tzinfo=UTC)
    )
    assert headers["Authorization"] == (
        "AWS4-HMAC-SHA256 Credential=test-access/20260506/us-east-1/s3/aws4_request, "
        "SignedHeaders=host;x-amz-content-sha256;x-amz-date, "
        "Signature=de25f8dbbce94e390fdd88a7dbbea4ce138c67acf3815c6e78ef25e24c8c18af"
    )


@pytest.mark.parametrize("status", [301, 302, 303, 307, 308])
def test_s3_put_rejects_redirects(config, s3, status):
    endpoint, requests, responses, _ = s3
    responses.append(status)
    with pytest.raises(HTTPError) as result:
        S3Archive(replace(config, s3_endpoint=endpoint)).put(
            "models/a b/model.onnx", b"model", "application/octet-stream"
        )
    assert result.value.code == status
    assert [path for path, _, _ in requests] == ["/saltation-lake/models/a%20b/model.onnx"]


def test_signed_object_put_uses_escaped_path_and_body(config, monkeypatch, s3):
    endpoint, requests, _, _ = s3
    clock = Mock(wraps=datetime)
    clock.now.return_value = datetime(2026, 5, 6, 7, 8, 9, tzinfo=UTC)
    monkeypatch.setattr("saltation_ml.archive.datetime", clock)
    S3Archive(replace(config, s3_endpoint=endpoint)).put(
        "models/a b/model.onnx", b"model", "application/octet-stream"
    )
    ((path, headers, body),) = requests
    assert path == "/saltation-lake/models/a%20b/model.onnx"
    assert body == b"model"
    assert headers["Authorization"].endswith(
        "Signature=64abc356e6ccbc15ba84de1b7c5c9d200c0238b08489e8d92626e5b4fd518c9c"
    )


@pytest.mark.parametrize("status", [302, 403, 503])
def test_get_object_rejects_redirects_and_other_errors(config, s3, status):
    endpoint, requests, responses, _ = s3
    responses.append(status)
    with pytest.raises(HTTPError) as result:
        get_object(replace(config, s3_endpoint=endpoint), "models/a b/metadata.json")
    assert result.value.code == status
    ((path, headers, body),) = requests
    assert path == "/saltation-lake/models/a%20b/metadata.json"
    assert body == b""
    assert headers["X-Amz-Content-Sha256"] == hashlib.sha256(b"").hexdigest()


def test_cli_archives_exact_snapshot_and_publishes_latest_last(monkeypatch, capsys, catalog, rows, s3):
    endpoint, requests, _, _ = s3
    monkeypatch.setenv("RUSTFS_ACCESS_KEY", "test-access")
    monkeypatch.setenv("RUSTFS_SECRET_KEY", "test-secret")
    snapshot_id = 9007199254740997
    main(["--s3-endpoint", endpoint, "--snapshot-id", str(snapshot_id), "--model-version", "candidate"])
    table = catalog.return_value.load_table.return_value
    table.current_snapshot.assert_not_called()
    table.scan.assert_called_once_with(snapshot_id=snapshot_id)

    prefix = f"archives/ai_ready/{snapshot_id}"
    expected_keys = [
        f"{prefix}/smoke_features.parquet",
        f"{prefix}/manifest.json",
        "models/candidate/model.onnx",
        "models/candidate/metadata.json",
        "models/latest.json",
    ]
    assert [path for path, _, _ in requests] == [
        f"/saltation-lake/{key}" for key in [expected_keys[3], *expected_keys]
    ]
    for _, headers, body in requests:
        assert headers["Host"] == "rustfs.test:9000"
        assert "Credential=test-access/" in headers["Authorization"]
        assert headers["X-Amz-Content-Sha256"] == hashlib.sha256(body).hexdigest()

    parquet, manifest_json, model, metadata_json, latest_json = (body for _, _, body in requests[1:])
    assert pq.read_table(pa.BufferReader(parquet)).equals(rows)
    assert json.loads(manifest_json) == {
        "snapshot_id": snapshot_id,
        "row_count": rows.num_rows,
        "parquet_sha256": hashlib.sha256(parquet).hexdigest(),
        "feature_names": list(FEATURES),
    }
    metadata = json.loads(metadata_json)
    assert metadata == {
        "model_version": "candidate",
        "ai_ready_snapshot_id": snapshot_id,
        "snapshot_archive_key": expected_keys[0],
        "feature_names": list(FEATURES),
        "model_sha256": hashlib.sha256(model).hexdigest(),
        "sha256": hashlib.sha256(model).hexdigest(),
        "max_abs_diff": pytest.approx(0, abs=1e-5),
        "row_count": rows.num_rows,
        "accuracy": 1.0,
    }
    latest = json.loads(latest_json)
    assert latest == {**metadata, "model_key": expected_keys[2], "metadata_key": expected_keys[3]}
    assert json.loads(capsys.readouterr().out) == latest


def test_failed_upload_does_not_publish_latest(config, catalog, s3):
    endpoint, requests, responses, _ = s3
    responses.extend([404, 200, 200, 200, 503])
    with pytest.raises(HTTPError) as result:
        smoke.run_smoke(replace(config, s3_endpoint=endpoint))
    assert result.value.code == 503
    assert len(requests) == 5
    assert requests[-1][0] == "/saltation-lake/models/smoke-v1/metadata.json"


@pytest.mark.parametrize(
    "metadata_updates",
    [
        {"model_sha256": "different"},
        {"sha256": "different"},
        {"ai_ready_snapshot_id": 9007199254740997},
        {"accuracy": True},
        "drop_feature_names",
        None,
        {"accuracy": float("nan")},
    ],
)
def test_published_version_conflict_preserves_objects(config, catalog, s3, metadata_updates):
    endpoint, requests, _, objects = s3
    config = replace(config, s3_endpoint=endpoint)
    published = smoke.run_smoke(config)
    metadata_path = f"/saltation-lake/{published['metadata_key']}"
    metadata = json.loads(objects[metadata_path])
    if metadata_updates is None:
        objects[metadata_path] = b"{invalid"
    elif metadata_updates == "drop_feature_names":
        metadata.pop("feature_names")
        objects[metadata_path] = json.dumps(metadata).encode()
    else:
        objects[metadata_path] = json.dumps(metadata | metadata_updates).encode()
    preexisting = objects.copy()
    requests.clear()

    with pytest.raises(RuntimeError, match=f"[Mm]odel version {config.model_version}"):
        smoke.run_smoke(config)

    assert [(path, body) for path, _, body in requests] == [(metadata_path, b"")]
    assert objects == preexisting


@pytest.mark.parametrize("tamper", ["missing", "corrupt"])
def test_published_version_model_mismatch_preserves_objects(config, catalog, s3, tamper):
    endpoint, requests, _, objects = s3
    config = replace(config, s3_endpoint=endpoint)
    published = smoke.run_smoke(config)
    metadata_path = f"/saltation-lake/{published['metadata_key']}"
    model_path = f"/saltation-lake/{published['model_key']}"
    if tamper == "missing":
        del objects[model_path]
    else:
        objects[model_path] = b"tampered-onnx-bytes"
    preexisting = objects.copy()
    requests.clear()

    with pytest.raises(RuntimeError, match=f"[Mm]odel version {config.model_version}"):
        smoke.run_smoke(config)

    assert [(path, body) for path, _, body in requests] == [(metadata_path, b""), (model_path, b"")]
    assert objects == preexisting


def test_identical_published_version_retry_succeeds(config, catalog, s3):
    endpoint, _, _, objects = s3
    config = replace(config, s3_endpoint=endpoint)
    published = smoke.run_smoke(config)
    preexisting = objects.copy()

    assert smoke.run_smoke(config) == published
    assert objects == preexisting


def test_concurrent_conflicting_publishers_preserve_winning_version(monkeypatch, config, catalog, s3):
    endpoint, _, _, objects = s3
    barrier = Barrier(2)
    real_get = smoke.get_object

    def synchronized_get(cfg, key):
        result = real_get(cfg, key)
        if key == "models/smoke-v1/metadata.json" and result is None:
            barrier.wait(timeout=5)
        return result

    monkeypatch.setattr(smoke, "get_object", synchronized_get)
    cfg_a = replace(config, s3_endpoint=endpoint, seed=42)
    cfg_b = replace(config, s3_endpoint=endpoint, seed=99)

    def invoke(cfg):
        try:
            return ("ok", smoke.run_smoke(cfg))
        except RuntimeError as error:
            return ("err", str(error))

    with ThreadPoolExecutor(max_workers=2) as pool:
        outcomes = list(pool.map(invoke, (cfg_a, cfg_b)))

    statuses = sorted(kind for kind, _ in outcomes)
    assert statuses == ["err", "ok"], outcomes
    stored_model = objects["/saltation-lake/models/smoke-v1/model.onnx"]
    stored_metadata = json.loads(objects["/saltation-lake/models/smoke-v1/metadata.json"])
    stored_latest = json.loads(objects["/saltation-lake/models/latest.json"])
    model_hash = hashlib.sha256(stored_model).hexdigest()
    assert stored_metadata["model_sha256"] == model_hash
    assert stored_metadata["sha256"] == model_hash
    assert stored_latest["model_sha256"] == model_hash
    assert stored_latest["sha256"] == model_hash
