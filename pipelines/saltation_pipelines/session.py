import json
import os
from collections.abc import Iterable, Iterator
from contextlib import ExitStack, contextmanager
from typing import TYPE_CHECKING
from urllib.error import HTTPError
from urllib.parse import quote, urlencode, urlsplit
from urllib.request import HTTPRedirectHandler, ProxyHandler, Request, build_opener

from .config import PipelineConfig

if TYPE_CHECKING:
    from pyspark.sql.connect.session import SparkSession


class RejectRedirects(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def _catalog_request(url: str, *, payload: dict | None = None, allow_conflict: bool = False) -> dict:
    body = None if payload is None else json.dumps(payload).encode()
    request = Request(url, data=body, headers={"Content-Type": "application/json"} if body else {})
    opener = build_opener(ProxyHandler({}), RejectRedirects())
    try:
        with opener.open(request, timeout=15) as response:
            content = response.read()
    except HTTPError as error:
        with error:
            if allow_conflict and error.code == 409:
                return {}
            raise
    document = json.loads(content) if content else {}
    if not isinstance(document, dict):
        raise ValueError("Expected a JSON object from Lakekeeper")
    return document


def _namespaces_url(lakekeeper_url: str, warehouse: str) -> str:
    catalog = f"{lakekeeper_url.rstrip('/')}/catalog/v1"
    config = _catalog_request(f"{catalog}/config?{urlencode({'warehouse': warehouse})}")
    prefix = config.get("overrides", {}).get("prefix", config.get("defaults", {}).get("prefix", warehouse))
    if not isinstance(prefix, str):
        raise ValueError("Lakekeeper returned an invalid catalog prefix")
    return f"{catalog}/{quote(prefix, safe='')}/namespaces" if prefix else f"{catalog}/namespaces"


def ensure_namespaces(
    lakekeeper_url: str, warehouse: str, namespaces: Iterable[str] = ("silver", "gold_dw", "ai_ready")
) -> None:
    url = _namespaces_url(lakekeeper_url, warehouse)
    for namespace in namespaces:
        _catalog_request(url, payload={"namespace": [namespace]}, allow_conflict=True)


def _table_url(lakekeeper_url: str, warehouse: str, namespace: str, table: str) -> str:
    namespaces = _namespaces_url(lakekeeper_url, warehouse)
    return f"{namespaces}/{quote(namespace, safe='')}/tables/{quote(table, safe='')}"


def get_table_snapshot_id(lakekeeper_url: str, warehouse: str, namespace: str, table: str) -> int:
    url = _table_url(lakekeeper_url, warehouse, namespace, table)
    metadata = _catalog_request(url).get("metadata")
    snapshot_id = metadata.get("current-snapshot-id") if isinstance(metadata, dict) else None
    if type(snapshot_id) is not int or snapshot_id == -1:
        raise ValueError(f"{namespace}.{table} has no committed Iceberg snapshot")
    return snapshot_id


def get_table_snapshot_state(
    lakekeeper_url: str, warehouse: str, namespace: str, table: str
) -> tuple[int | None, int | None]:
    url = _table_url(lakekeeper_url, warehouse, namespace, table)
    try:
        metadata = _catalog_request(url).get("metadata")
    except HTTPError as error:
        if error.code == 404:
            return None, None
        raise
    if not isinstance(metadata, dict):
        raise ValueError(f"{namespace}.{table} has invalid Iceberg metadata")
    snapshot_id = metadata.get("current-snapshot-id")
    if snapshot_id is None or type(snapshot_id) is int and snapshot_id == -1:
        return None, None
    if type(snapshot_id) is int:
        for snapshot in metadata.get("snapshots", []):
            if snapshot["snapshot-id"] == snapshot_id:
                parent_id = snapshot.get("parent-snapshot-id")
                if parent_id is None or type(parent_id) is int:
                    return snapshot_id, parent_id
                break
    raise ValueError(f"{namespace}.{table} has invalid Iceberg snapshot lineage")


@contextmanager
def _sail_environment(config: PipelineConfig) -> Iterator[None]:
    catalog_uri = json.dumps(f"{config.lakekeeper_url.rstrip('/')}/catalog", ensure_ascii=False)
    warehouse = json.dumps(config.warehouse, ensure_ascii=False)
    settings = {
        "TZ": "UTC",
        "SAIL_CATALOG__LIST": (
            f'[{{name="saltation", type="iceberg-rest", uri={catalog_uri}, warehouse={warehouse}}}]'
        ),
        "SAIL_CATALOG__DEFAULT_CATALOG": "saltation",
        "AWS_ENDPOINT": config.s3_endpoint,
        "AWS_ACCESS_KEY_ID": config.s3_access_key,
        "AWS_SECRET_ACCESS_KEY": config.s3_secret_key,
        "AWS_REGION": config.s3_region,
        "AWS_VIRTUAL_HOSTED_STYLE_REQUEST": "false",
        "AWS_ALLOW_HTTP": str(urlsplit(config.s3_endpoint).scheme == "http").lower(),
        "AWS_SKIP_SIGNATURE": "false",
    }
    previous = {name: os.environ.get(name) for name in (*settings, "AWS_SESSION_TOKEN")}
    try:
        os.environ.update(settings)
        os.environ.pop("AWS_SESSION_TOKEN", None)
        yield
    finally:
        for name, value in previous.items():
            if value is None:
                os.environ.pop(name, None)
            else:
                os.environ[name] = value


@contextmanager
def spark_session(config: PipelineConfig) -> Iterator[SparkSession]:
    from pyspark.sql.connect.session import SparkSession

    with ExitStack() as stack:
        url = config.sail_url or None
        if url is None:
            stack.enter_context(_sail_environment(config))
            from pysail.spark import SparkConnectServer

            server = SparkConnectServer(ip="127.0.0.1", port=0)
            server.start()
            stack.callback(server.stop)
            address = server.listening_address
            if address is None:
                raise RuntimeError("Sail did not bind a Spark Connect address")
            ip, port = address
            url = f"sc://{ip}:{port}"

        spark = SparkSession.builder.remote(url).config("spark.sql.session.timeZone", "UTC").create()
        stack.callback(spark.stop)
        yield spark
