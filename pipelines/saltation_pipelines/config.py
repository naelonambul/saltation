import argparse
import os
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field


@dataclass(frozen=True, kw_only=True)
class PipelineConfig:
    s3_access_key: str = field(repr=False)
    s3_secret_key: str = field(repr=False)
    lakekeeper_url: str = "http://lakekeeper:8181"
    warehouse: str = "saltation"
    s3_endpoint: str = "http://rustfs:9000"
    s3_region: str = "us-east-1"
    sail_url: str | None = None

    def __post_init__(self) -> None:
        if not self.s3_access_key.strip() or not self.s3_secret_key.strip():
            raise ValueError("RUSTFS_ACCESS_KEY and RUSTFS_SECRET_KEY must both be non-empty")

    @classmethod
    def from_args(
        cls, argv: Sequence[str] | None = None, *, environ: Mapping[str, str] | None = None
    ) -> PipelineConfig:
        env = os.environ if environ is None else environ
        parser = argparse.ArgumentParser(description="Run the Saltation Medallion smoke pipeline")
        parser.add_argument("--lakekeeper-url", default=env.get("LAKEKEEPER_URL") or cls.lakekeeper_url)
        parser.add_argument("--warehouse", default=env.get("LAKEKEEPER_WAREHOUSE") or cls.warehouse)
        parser.add_argument("--s3-endpoint", default=env.get("RUSTFS_ENDPOINT") or cls.s3_endpoint)
        parser.add_argument("--s3-region", default=env.get("RUSTFS_REGION") or cls.s3_region)
        parser.add_argument(
            "--sail-url",
            default=env.get("SAIL_URL") or None,
            help="Spark Connect URL of a Sail server configured with the saltation catalog and RustFS access",
        )
        return cls(
            **vars(parser.parse_args(argv)),
            s3_access_key=env.get("RUSTFS_ACCESS_KEY", ""),
            s3_secret_key=env.get("RUSTFS_SECRET_KEY", ""),
        )
