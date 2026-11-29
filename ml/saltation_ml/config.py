from __future__ import annotations

import argparse
import os
from collections.abc import Sequence
from dataclasses import dataclass, field


@dataclass(frozen=True, kw_only=True)
class MlConfig:
    s3_access_key: str = field(repr=False)
    s3_secret_key: str = field(repr=False)
    lakekeeper_url: str = "http://lakekeeper:8181"
    warehouse: str = "saltation"
    s3_endpoint: str = "http://rustfs:9000"
    s3_region: str = "us-east-1"
    bucket: str = "saltation-lake"
    model_version: str = "smoke-v1"
    snapshot_id: int | None = None
    seed: int = 42

    def __post_init__(self) -> None:
        if not self.s3_access_key.strip() or not self.s3_secret_key.strip():
            raise ValueError("RUSTFS_ACCESS_KEY and RUSTFS_SECRET_KEY are required")
        if not self.model_version.strip() or "/" in self.model_version or self.model_version in {".", ".."}:
            raise ValueError("Model version must be a non-empty S3 key segment")

    @classmethod
    def from_args(cls, argv: Sequence[str] | None = None) -> MlConfig:
        parser = argparse.ArgumentParser(description="Train, verify and archive the Saltation smoke model")
        parser.add_argument("--lakekeeper-url", default=os.getenv("LAKEKEEPER_URL", cls.lakekeeper_url))
        parser.add_argument("--warehouse", default=os.getenv("LAKEKEEPER_WAREHOUSE", cls.warehouse))
        parser.add_argument("--s3-endpoint", default=os.getenv("RUSTFS_ENDPOINT", cls.s3_endpoint))
        parser.add_argument("--s3-region", default=os.getenv("RUSTFS_REGION", cls.s3_region))
        parser.add_argument("--bucket", default=os.getenv("RUSTFS_BUCKET", cls.bucket))
        parser.add_argument("--model-version", default=os.getenv("ML_MODEL_VERSION", cls.model_version))
        parser.add_argument("--snapshot-id", type=int, default=os.getenv("ML_SNAPSHOT_ID"))
        parser.add_argument("--seed", type=int, default=os.getenv("ML_SEED", cls.seed))
        return cls(
            **vars(parser.parse_args(argv)),
            s3_access_key=os.getenv("RUSTFS_ACCESS_KEY", ""),
            s3_secret_key=os.getenv("RUSTFS_SECRET_KEY", ""),
        )
