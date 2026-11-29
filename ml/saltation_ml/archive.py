import hashlib
import hmac
import json
from datetime import UTC, datetime
from urllib.error import HTTPError
from urllib.parse import quote, urlsplit
from urllib.request import HTTPRedirectHandler, ProxyHandler, Request, build_opener

from saltation_ml.config import MlConfig


class RejectRedirects(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise HTTPError(req.full_url, code, msg, headers, fp)


def sign_put(
    config: MlConfig,
    url: str,
    body: bytes,
    now: datetime,
    *,
    if_none_match: bool = False,
) -> dict[str, str]:
    extra = {"if-none-match": "*"} if if_none_match else None
    return _sign_request(config, "PUT", url, body, now, extra_headers=extra)


def _sign_request(
    config: MlConfig,
    method: str,
    url: str,
    body: bytes,
    now: datetime,
    *,
    extra_headers: dict[str, str] | None = None,
) -> dict[str, str]:
    target = urlsplit(url)
    timestamp = now.astimezone(UTC).strftime("%Y%m%dT%H%M%SZ")
    date = timestamp[:8]
    payload_hash = hashlib.sha256(body).hexdigest()
    raw_headers = {
        "host": target.netloc,
        "x-amz-content-sha256": payload_hash,
        "x-amz-date": timestamp,
    }
    if extra_headers:
        for name, value in extra_headers.items():
            raw_headers[name.lower()] = value
    headers = dict(sorted(raw_headers.items()))
    signed_headers = ";".join(headers)
    canonical_headers = "".join(f"{name}:{value}\n" for name, value in headers.items())
    canonical_request = "\n".join((method, target.path, "", canonical_headers, signed_headers, payload_hash))
    scope = f"{date}/{config.s3_region}/s3/aws4_request"
    algorithm = "AWS4-HMAC-SHA256"
    string_to_sign = "\n".join(
        (algorithm, timestamp, scope, hashlib.sha256(canonical_request.encode()).hexdigest())
    )
    key = f"AWS4{config.s3_secret_key}".encode()
    for part in (date, config.s3_region, "s3", "aws4_request"):
        key = hmac.digest(key, part.encode(), "sha256")
    signature = hmac.digest(key, string_to_sign.encode(), "sha256").hex()
    headers["Authorization"] = (
        f"{algorithm} Credential={config.s3_access_key}/{scope}, "
        f"SignedHeaders={signed_headers}, Signature={signature}"
    )
    return headers


class S3Archive:
    def __init__(self, config: MlConfig) -> None:
        endpoint = urlsplit(config.s3_endpoint)
        if (
            endpoint.scheme not in {"http", "https"}
            or not endpoint.hostname
            or endpoint.username is not None
            or endpoint.query
            or endpoint.fragment
        ):
            raise ValueError("RustFS endpoint must be an HTTP(S) URL without credentials, query or fragment")
        self.config = config
        self.base_url = f"{endpoint.geturl().rstrip('/')}/{quote(config.bucket, safe='')}"
        self.opener = build_opener(ProxyHandler({}), RejectRedirects())

    def put(self, key: str, body: bytes, content_type: str, *, if_none_match: bool = False) -> None:
        url = f"{self.base_url}/{quote(key, safe='/')}"
        headers = sign_put(self.config, url, body, datetime.now(UTC), if_none_match=if_none_match)
        headers["Content-Type"] = content_type
        request = Request(url, data=body, headers=headers, method="PUT")
        try:
            with self.opener.open(request, timeout=15) as response:
                if not 200 <= response.status < 300:
                    raise HTTPError(url, response.status, response.reason, response.headers, None)
        except HTTPError as error:
            error.close()
            raise

    def put_json(self, key: str, value: dict, *, if_none_match: bool = False) -> None:
        body = json.dumps(value, sort_keys=True, allow_nan=False).encode()
        self.put(key, body, "application/json", if_none_match=if_none_match)


def get_object(config: MlConfig, key: str) -> bytes | None:
    archive = S3Archive(config)
    url = f"{archive.base_url}/{quote(key, safe='/')}"
    headers = _sign_request(config, "GET", url, b"", datetime.now(UTC))
    request = Request(url, headers=headers, method="GET")
    try:
        with archive.opener.open(request, timeout=15) as response:
            if not 200 <= response.status < 300:
                raise HTTPError(url, response.status, response.reason, response.headers, None)
            return response.read()
    except HTTPError as error:
        error.close()
        if error.code == 404:
            return None
        raise
