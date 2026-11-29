import argparse
import hashlib
import hmac
import json
import os
import sys
from datetime import UTC, datetime
from http.client import HTTPException
from urllib.error import HTTPError
from urllib.parse import quote, urlencode, urlsplit
from urllib.request import HTTPRedirectHandler, ProxyHandler, Request, build_opener
from xml.etree import ElementTree


MANAGEMENT = "/management/v1"
CATALOG = "/catalog/v1"
ENVELOPE = (
    ("schema", True),
    ("event_id", True),
    ("event_type", True),
    ("occurred_at", True),
    ("recorded_at", True),
    ("request_id", False),
    ("session_id", False),
    ("channel", True),
    ("payload", True),
    ("raw_json", True),
)


class BootstrapError(Exception):
    pass


class RejectRedirects(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def sign_s3(method, url, region, access_key, secret_key, now):
    target = urlsplit(url)
    timestamp = now.astimezone(UTC).strftime("%Y%m%dT%H%M%SZ")
    date = timestamp[:8]
    payload_hash = hashlib.sha256(b"").hexdigest()
    headers = {
        "host": target.netloc,
        "x-amz-content-sha256": payload_hash,
        "x-amz-date": timestamp,
    }
    signed_headers = ";".join(headers)
    canonical_headers = "".join(f"{name}:{value}\n" for name, value in headers.items())
    canonical_request = "\n".join(
        (method, target.path, "", canonical_headers, signed_headers, payload_hash)
    )
    scope = f"{date}/{region}/s3/aws4_request"
    algorithm = "AWS4-HMAC-SHA256"
    string_to_sign = "\n".join(
        (algorithm, timestamp, scope, hashlib.sha256(canonical_request.encode()).hexdigest())
    )
    key = f"AWS4{secret_key}".encode()
    for part in (date, region, "s3", "aws4_request"):
        key = hmac.digest(key, part.encode(), "sha256")
    signature = hmac.new(key, string_to_sign.encode(), "sha256").hexdigest()
    headers["Authorization"] = (
        f"{algorithm} Credential={access_key}/{scope}, "
        f"SignedHeaders={signed_headers}, Signature={signature}"
    )
    return headers


def request(opener, method, url, *, json_data=None, headers=None):
    headers = dict(headers or {})
    body = None
    if json_data is not None:
        body = json.dumps(json_data).encode()
        headers["Content-Type"] = "application/json"
    elif method == "PUT":
        body = b""

    req = Request(url, data=body, headers=headers, method=method)
    try:
        try:
            response = opener.open(req, timeout=15)
        except HTTPError as error:
            response = error
        with response:
            return response.code, response.read()
    except (HTTPException, OSError) as error:
        raise BootstrapError(f"{method} request failed to reach the service") from error


def require_status(status, operation, *expected):
    if status not in expected:
        raise BootstrapError(f"{operation} failed (HTTP {status})")


def as_object(value):
    if not isinstance(value, dict):
        raise BootstrapError("Expected a JSON object from Lakekeeper")
    return value


def json_object(body):
    try:
        return as_object(json.loads(body))
    except ValueError as error:
        raise BootstrapError("Lakekeeper returned invalid JSON") from error


def object_array(value):
    if not isinstance(value, list):
        raise BootstrapError("Expected a JSON array from Lakekeeper")
    return (as_object(entry) for entry in value)


def s3_error_code(body):
    try:
        return ElementTree.fromstring(body).findtext("{*}Code")
    except ElementTree.ParseError:
        return None


def create_bucket(opener, args):
    url = f"{args.s3_endpoint}/{quote(args.bucket, safe='')}"

    def signed_request(method):
        headers = sign_s3(
            method, url, args.s3_region, args.s3_access_key, args.s3_secret_key, datetime.now(UTC)
        )
        return request(opener, method, url, headers=headers)

    status, body = signed_request("PUT")
    if status != 409:
        require_status(status, "Create S3 bucket", 200, 201, 204)
        return
    if s3_error_code(body) != "BucketAlreadyOwnedByYou":
        raise BootstrapError("S3 bucket conflict did not confirm ownership (HTTP 409)")
    status, _ = signed_request("HEAD")
    require_status(status, "Verify S3 bucket access", 200)


def bootstrap_server(lakekeeper):
    status, _ = lakekeeper("POST", f"{MANAGEMENT}/bootstrap", {"accept-terms-of-use": True})
    if status not in (400, 409):
        require_status(status, "Bootstrap Lakekeeper", 200, 204)
        return
    status, body = lakekeeper("GET", f"{MANAGEMENT}/info")
    require_status(status, "Verify Lakekeeper bootstrap", 200)
    if json_object(body).get("bootstrapped") is not True:
        raise BootstrapError("Lakekeeper did not confirm its bootstrap state")


def is_warehouse_conflict(body):
    try:
        error = as_object(json_object(body).get("error", {}))
    except BootstrapError:
        return False
    if error.get("type") == "CreateWarehouseStorageProfileOverlap":
        return True
    for field in ("type", "message"):
        normalized = "".join(char for char in str(error.get(field, "")).lower() if char.isalnum())
        if "alreadyexists" in normalized:
            return True
    return False


def find_warehouse(lakekeeper, path, name):
    status, body = lakekeeper("GET", path)
    require_status(status, "List Lakekeeper warehouses", 200)
    listing = json_object(body)
    for warehouse in object_array(listing.get("warehouses", [])):
        if warehouse.get("name", warehouse.get("warehouse-name")) == name:
            return as_object(warehouse.get("storage-profile", {}))
    raise BootstrapError("Lakekeeper warehouse was missing after a create conflict")


def register_warehouse(lakekeeper, args):
    path = f"{MANAGEMENT}/warehouse"
    storage_profile = {
        "type": "s3",
        "bucket": args.bucket,
        "region": args.s3_region,
        "endpoint": args.warehouse_s3_endpoint,
        "path-style-access": True,
        "flavor": "s3-compat",
        "sts-enabled": False,
    }
    status, body = lakekeeper(
        "POST",
        path,
        {
            "warehouse-name": args.warehouse,
            "storage-profile": storage_profile,
            "storage-credential": {
                "type": "s3",
                "credential-type": "access-key",
                "aws-access-key-id": args.s3_access_key,
                "aws-secret-access-key": args.s3_secret_key,
            },
        },
    )
    if status != 409 and not (status == 400 and is_warehouse_conflict(body)):
        require_status(status, "Register Lakekeeper warehouse", 200, 201, 204)
        return
    profile = find_warehouse(lakekeeper, path, args.warehouse)
    endpoint = profile.get("endpoint")
    if isinstance(endpoint, str):
        profile = {**profile, "endpoint": endpoint.rstrip("/")}
    if (
        any(profile.get(key) != value for key, value in storage_profile.items())
        or profile.get("path-style-access") is not True
        or profile.get("sts-enabled") is not False
        or profile.get("key-prefix") not in (None, "")
    ):
        raise BootstrapError("Lakekeeper warehouse storage configuration drift")


def current_schema(load_response):
    metadata = as_object(load_response.get("metadata"))
    if "current-schema-id" not in metadata:
        return as_object(metadata.get("schema"))
    for schema in object_array(metadata.get("schemas", [])):
        if schema.get("schema-id") == metadata["current-schema-id"]:
            return schema
    raise BootstrapError("Iceberg table schema drift (current schema is missing)")


def create_catalog_objects(lakekeeper, args):
    query = urlencode({"warehouse": args.warehouse})
    status, body = lakekeeper("GET", f"{CATALOG}/config?{query}")
    require_status(status, "Discover Lakekeeper catalog prefix", 200)
    config = json_object(body)
    prefix = (
        as_object(config.get("overrides", {})).get("prefix")
        or as_object(config.get("defaults", {})).get("prefix")
        or args.warehouse
    )
    if not isinstance(prefix, str):
        raise BootstrapError("Lakekeeper returned an invalid catalog prefix")
    namespaces = f"{CATALOG}/{quote(prefix, safe='')}/namespaces"
    namespace = f"{namespaces}/{quote(args.namespace, safe='')}"
    status, _ = lakekeeper("POST", namespaces, {"namespace": [args.namespace]})
    if status == 409:
        status, _ = lakekeeper("GET", namespace)
        require_status(status, "Verify Iceberg namespace", 200)
    else:
        require_status(status, "Create Iceberg namespace", 200, 201, 204)

    tables = f"{namespace}/tables"
    fields = [
        {"id": field_id, "name": name, "type": "string", "required": required}
        for field_id, (name, required) in enumerate(ENVELOPE, start=1)
    ]
    status, _ = lakekeeper(
        "POST", tables, {"name": args.table, "schema": {"type": "struct", "fields": fields}}
    )
    if status != 409:
        require_status(status, "Create Iceberg table", 200, 201, 204)
        return
    status, body = lakekeeper("GET", f"{tables}/{quote(args.table, safe='')}")
    require_status(status, "Load Iceberg table", 200)
    schema = current_schema(json_object(body))
    columns = {
        field["name"]: field
        for field in object_array(schema.get("fields", []))
        if isinstance(field.get("name"), str)
    }
    mismatched = []
    for name, required in ENVELOPE:
        field = columns.get(name, {})
        if field.get("type") != "string" or field.get("required") is not required:
            mismatched.append(name)
    expected_names = {name for name, _ in ENVELOPE}
    mismatched.extend(
        name
        for name, field in columns.items()
        if name not in expected_names and field.get("required") is True
    )
    if mismatched:
        raise BootstrapError(f"Iceberg table schema drift for columns: {', '.join(mismatched)}")


def service_url(value):
    target = urlsplit(value)
    if (
        target.scheme not in ("http", "https")
        or not target.hostname
        or target.username is not None
        or target.query
        or target.fragment
    ):
        raise argparse.ArgumentTypeError("expected an HTTP(S) service URL without credentials, query, or fragment")
    return value.rstrip("/")


def main(argv=None):
    parser = argparse.ArgumentParser(description="Bootstrap the Saltation Bronze Lakehouse")
    parser.add_argument("--s3-endpoint", type=service_url, default=os.getenv("RUSTFS_ENDPOINT", "http://127.0.0.1:9000"))
    parser.add_argument(
        "--warehouse-s3-endpoint",
        type=lambda value: value and service_url(value),
        default=os.getenv("LAKEKEEPER_S3_ENDPOINT"),
        help="S3 URL for Lakekeeper (defaults to LAKEKEEPER_S3_ENDPOINT or --s3-endpoint)",
    )
    parser.add_argument("--s3-region", default=os.getenv("AWS_REGION", "us-east-1"))
    parser.add_argument("--s3-access-key", default=os.getenv("RUSTFS_ACCESS_KEY"))
    parser.add_argument("--s3-secret-key", default=os.getenv("RUSTFS_SECRET_KEY"))
    parser.add_argument("--bucket", default=os.getenv("SALTATION_LAKE_BUCKET", "saltation-lake"))
    parser.add_argument("--lakekeeper-url", type=service_url, default=os.getenv("LAKEKEEPER_URL", "http://127.0.0.1:8181"))
    parser.add_argument("--warehouse", default=os.getenv("SALTATION_WAREHOUSE", "saltation"))
    parser.add_argument("--namespace", default="bronze")
    parser.add_argument("--table", default="raw_bank_events")
    args = parser.parse_args(argv)
    args.warehouse_s3_endpoint = args.warehouse_s3_endpoint or args.s3_endpoint
    if not args.s3_access_key or not args.s3_secret_key:
        parser.error("S3 access key and secret key are required")

    opener = build_opener(ProxyHandler({}), RejectRedirects())

    def lakekeeper(method, path, data=None):
        return request(opener, method, args.lakekeeper_url + path, json_data=data)

    try:
        create_bucket(opener, args)
        bootstrap_server(lakekeeper)
        register_warehouse(lakekeeper, args)
        create_catalog_objects(lakekeeper, args)
    except BootstrapError as error:
        print(f"Lakehouse bootstrap failed: {error}", file=sys.stderr)
        return 1
    print("Lakehouse bootstrap complete")
    return 0


if __name__ == "__main__":
    sys.exit(main())
