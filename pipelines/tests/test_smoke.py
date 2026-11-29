import os
from contextlib import contextmanager
from datetime import date
from unittest.mock import Mock, call
from urllib.error import HTTPError
from zlib import crc32

import pytest

from saltation_pipelines import cli, session, smoke
from saltation_pipelines.config import PipelineConfig
from saltation_pipelines.smoke import features_query, gold_query, silver_query


@pytest.fixture
def credentials():
    return {"RUSTFS_ACCESS_KEY": "test-key", "RUSTFS_SECRET_KEY": "test-secret"}


@pytest.mark.parametrize(
    "overrides",
    [
        {"RUSTFS_ACCESS_KEY": ""},
        {"RUSTFS_SECRET_KEY": ""},
        {"RUSTFS_ACCESS_KEY": " "},
    ],
)
def test_config_rejects_empty_credentials(credentials, overrides):
    with pytest.raises(ValueError, match="must both be non-empty"):
        PipelineConfig.from_args([], environ=credentials | overrides)


def test_config_rejects_missing_credentials():
    with pytest.raises(ValueError, match="must both be non-empty"):
        PipelineConfig.from_args([], environ={})


def test_config_defaults_and_cli_overrides(credentials):
    config = PipelineConfig.from_args([], environ=credentials)
    assert (config.lakekeeper_url, config.warehouse) == ("http://lakekeeper:8181", "saltation")
    assert (config.s3_endpoint, config.s3_region) == ("http://rustfs:9000", "us-east-1")
    assert config.sail_url is None
    assert "test-secret" not in repr(config)
    env = credentials | {
        "LAKEKEEPER_URL": "http://lake:8181",
        "LAKEKEEPER_WAREHOUSE": "warehouse",
        "RUSTFS_ENDPOINT": "https://objects",
        "RUSTFS_REGION": "test-region",
        "SAIL_URL": "sc://remote:50051",
    }
    assert PipelineConfig.from_args([], environ=env).sail_url == env["SAIL_URL"]
    config = PipelineConfig.from_args(["--sail-url", "sc://override:50051"], environ=env)
    assert (config.lakekeeper_url, config.warehouse) == ("http://lake:8181", "warehouse")
    assert (config.s3_endpoint, config.s3_region) == ("https://objects", "test-region")
    assert config.sail_url == "sc://override:50051"


def test_sail_server_configuration(credentials, monkeypatch):
    monkeypatch.setenv("AWS_SESSION_TOKEN", "ambient-token")
    config = PipelineConfig.from_args([], environ=credentials)
    with session._sail_environment(config):
        assert os.environ["TZ"] == "UTC"
        assert os.environ["AWS_ENDPOINT"] == config.s3_endpoint
        assert os.environ["AWS_VIRTUAL_HOSTED_STYLE_REQUEST"] == "false"
        assert os.environ["AWS_ALLOW_HTTP"] == "true"
        assert os.environ["AWS_ACCESS_KEY_ID"] == config.s3_access_key
        assert os.environ["AWS_SECRET_ACCESS_KEY"] == config.s3_secret_key
        assert "AWS_SESSION_TOKEN" not in os.environ
        assert os.environ["SAIL_CATALOG__LIST"] == (
            '[{name="saltation", type="iceberg-rest", uri="http://lakekeeper:8181/catalog", '
            'warehouse="saltation"}]'
        )
    assert os.environ["AWS_SESSION_TOKEN"] == "ambient-token"


def test_namespace_creation_and_snapshot_route(monkeypatch):
    request = Mock(
        side_effect=[
            {"defaults": {"prefix": "default"}, "overrides": {"prefix": "warehouse/id"}},
            {},
            {},
            {},
            {"overrides": {"prefix": "warehouse/id"}},
            {"metadata": {"current-snapshot-id": 7281910492253852732}},
        ]
    )
    monkeypatch.setattr(session, "_catalog_request", request)
    base = "http://lakekeeper:8181/catalog/v1"
    namespaces = f"{base}/warehouse%2Fid/namespaces"
    session.ensure_namespaces("http://lakekeeper:8181/", "my warehouse")
    assert session.get_table_snapshot_id(
        "http://lakekeeper:8181", "my warehouse", "ai_ready", "features"
    ) == (7281910492253852732)
    assert [call.args[0] for call in request.call_args_list] == [
        f"{base}/config?warehouse=my+warehouse",
        namespaces,
        namespaces,
        namespaces,
        f"{base}/config?warehouse=my+warehouse",
        f"{namespaces}/ai_ready/tables/features",
    ]
    assert [call.kwargs for call in request.call_args_list[1:4]] == [
        {"payload": {"namespace": [name]}, "allow_conflict": True}
        for name in ("silver", "gold_dw", "ai_ready")
    ]


@pytest.mark.parametrize("code", [302, 403, 409])
def test_catalog_request_accepts_only_namespace_conflict(monkeypatch, code):
    url = "http://lakekeeper:8181/catalog/v1/saltation/namespaces"
    opener = Mock()
    opener.open.side_effect = HTTPError(url, code, "test", {}, None)
    build = Mock(return_value=opener)
    monkeypatch.setattr(session, "build_opener", build)
    if code == 409:
        assert session._catalog_request(url, payload={"namespace": ["silver"]}, allow_conflict=True) == {}
    else:
        with pytest.raises(HTTPError) as error:
            session._catalog_request(url, payload={"namespace": ["silver"]}, allow_conflict=True)
        assert error.value.code == code
    redirect_handler = build.call_args.args[1]
    assert redirect_handler.redirect_request(None, None, 302, "test", {}, "http://elsewhere") is None
    assert opener.open.call_args.args[0].get_method() == "POST"


@pytest.mark.parametrize("invalid", [None, True, "42", -1])
def test_snapshot_must_be_committed_integer(monkeypatch, invalid):
    request = Mock(side_effect=[{}, {"metadata": {"current-snapshot-id": invalid}}])
    monkeypatch.setattr(session, "_catalog_request", request)
    with pytest.raises(ValueError, match="no committed Iceberg snapshot"):
        session.get_table_snapshot_id("http://lakekeeper:8181", "saltation", "ai_ready", "features")


@pytest.mark.parametrize(
    ("table_response", "expected"),
    [
        (HTTPError("http://lakekeeper:8181", 404, "Not Found", {}, None), (None, None)),
        ({"metadata": {"current-snapshot-id": -1}}, (None, None)),
        ({"metadata": {}}, (None, None)),
        ({"metadata": {"current-snapshot-id": 31, "snapshots": [{"snapshot-id": 31}]}}, (31, None)),
        (
            {
                "metadata": {
                    "current-snapshot-id": 47,
                    "snapshots": [{"snapshot-id": 47, "parent-snapshot-id": 31}, {"snapshot-id": 55}],
                }
            },
            (47, 31),
        ),
    ],
)
def test_table_snapshot_state(monkeypatch, table_response, expected):
    request = Mock(side_effect=[{}, table_response])
    monkeypatch.setattr(session, "_catalog_request", request)
    assert session.get_table_snapshot_state(
        "http://lakekeeper:8181", "saltation", "ai_ready", "features"
    ) == (expected)


def test_cli_emits_summary(credentials, monkeypatch, capsys):
    for name, value in credentials.items():
        monkeypatch.setenv(name, value)
    ensure = Mock()
    monkeypatch.setattr(cli, "ensure_namespaces", ensure)

    @contextmanager
    def fake_session(config):
        yield "spark"

    monkeypatch.setattr(cli, "spark_session", fake_session)
    run = Mock(return_value={"status": "ok", "ai_ready_snapshot_id": 99})
    monkeypatch.setattr(cli, "run_smoke", run)
    cli.main([])
    assert run.call_args.args[0] == "spark"
    ensure.assert_called_once_with(run.call_args.args[1].lakekeeper_url, run.call_args.args[1].warehouse)
    assert capsys.readouterr().out == '{"status": "ok", "ai_ready_snapshot_id": 99}\n'


@pytest.mark.parametrize("before_snapshot_id", [None, 39])
def test_smoke_summary_counts_the_feature_snapshot(credentials, monkeypatch, before_snapshot_id):
    config = PipelineConfig.from_args([], environ=credentials)
    monkeypatch.setattr(smoke, "get_table_snapshot_id", Mock(return_value=31))
    snapshots = Mock(side_effect=[(before_snapshot_id, None), (47, before_snapshot_id)])
    monkeypatch.setattr(smoke, "get_table_snapshot_state", snapshots)
    spark = Mock()
    spark.sql.return_value.first.side_effect = [(5,), (4,)]
    spark.table.return_value.count.side_effect = [4, 2]

    assert smoke.run_smoke(spark, config) == {
        "status": "ok",
        "bronze_rows": 5,
        "silver_rows": 4,
        "gold_rows": 2,
        "ai_ready_rows": 4,
        "ai_ready_snapshot_id": 47,
    }
    statements = [call.args[0] for call in spark.sql.call_args_list]
    assert statements[0] == f"SELECT COUNT(*) FROM {smoke.BRONZE} VERSION AS OF 31"
    merge = next(statement for statement in statements if "MERGE INTO" in statement)
    assert f"FROM {smoke.BRONZE} VERSION AS OF 31" in merge
    assert statements[-1] == f"SELECT COUNT(*) FROM {smoke.FEATURES} VERSION AS OF 47"


def test_smoke_rejects_intervening_feature_commit(credentials, monkeypatch):
    config = PipelineConfig.from_args([], environ=credentials)
    monkeypatch.setattr(smoke, "get_table_snapshot_id", Mock(return_value=31))
    snapshots = Mock(side_effect=[(39, None), (47, 43)])
    monkeypatch.setattr(smoke, "get_table_snapshot_state", snapshots)
    spark = Mock()
    spark.attach_mock(snapshots, "feature_snapshot")
    spark.sql.return_value.first.return_value = (5,)

    with pytest.raises(RuntimeError, match=r"^Concurrent write detected on ai_ready\.smoke_features$"):
        smoke.run_smoke(spark, config)

    feature_args = (config.lakekeeper_url, config.warehouse, "ai_ready", "smoke_features")
    overwrite = f"INSERT OVERWRITE {smoke.FEATURES} {features_query(smoke.SILVER)}"
    assert spark.mock_calls[-6] == call.feature_snapshot(*feature_args)
    assert spark.mock_calls[-3:] == [
        call.sql(overwrite),
        call.sql().collect(),
        call.feature_snapshot(*feature_args),
    ]


def test_sail_smoke_transforms(credentials):
    config = PipelineConfig.from_args([], environ=credentials)
    with session.spark_session(config) as spark:
        spark.sql("""
            CREATE TEMP VIEW test_bronze AS
            SELECT * FROM VALUES
              ('a', '2026-11-29T14:59:59Z', '2026-11-29T15:00:00Z', 'APP', 'login.succeeded', 'r1', '{}'),
              ('a', '2026-11-29T15:00:00Z', '2026-11-29T15:01:00Z', 'ATM', 'transfer', 'r2', '{}'),
              ('b', '2026-11-30T00:00:00+09:00', '2026-11-29T15:01:00Z', 'APP',
                  'request.completed', 'r1', '{}'),
              ('c', '2026-11-29T15:01:00Z', '2026-11-29T15:02:00Z', 'APP', 'request.completed', 'r1',
                  '{"details":"long payload"}'),
              ('d', '2026-11-29T15:02:00Z', '2026-11-29T15:03:00Z', 'APP', 'login.succeeded', NULL, '{}')
            AS e(event_id, occurred_at, recorded_at, channel, event_type, request_id, payload)
        """).collect()
        spark.sql(f"CREATE TEMP VIEW test_silver AS {silver_query('test_bronze')}").collect()
        rows = spark.sql("""
            SELECT event_id, business_date, channel, event_type, request_id, payload_len,
                   HOUR(event_time) AS utc_hour
            FROM test_silver ORDER BY event_id
        """).collect()
        assert [tuple(row) for row in rows] == [
            ("a", date(2026, 11, 29), "APP", "login.succeeded", "r1", 2, 14),
            ("b", date(2026, 11, 30), "APP", "request.completed", "r1", 2, 15),
            ("c", date(2026, 11, 30), "APP", "request.completed", "r1", 26, 15),
            ("d", date(2026, 11, 30), "APP", "login.succeeded", None, 2, 15),
        ]
        gold = spark.sql(f"{gold_query('test_silver')} ORDER BY business_date").collect()
        assert [tuple(row) for row in gold] == [
            (date(2026, 11, 29), "APP", 1, 1),
            (date(2026, 11, 30), "APP", 3, 1),
        ]
        features = spark.sql(features_query("test_silver")).collect()
        assert sorted(tuple(row) for row in features) == sorted(
            [
                (crc32(b"APP"), crc32(b"login.succeeded"), 2, 0, 0),
                (crc32(b"APP"), crc32(b"request.completed"), 2, 1, 0),
                (crc32(b"APP"), crc32(b"request.completed"), 26, 1, 1),
                (crc32(b"APP"), crc32(b"login.succeeded"), 2, 1, 0),
            ]
        )
