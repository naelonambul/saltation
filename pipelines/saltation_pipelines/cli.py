import json
from collections.abc import Sequence

from .config import PipelineConfig
from .session import ensure_namespaces, spark_session
from .smoke import run_smoke


def main(argv: Sequence[str] | None = None) -> None:
    config = PipelineConfig.from_args(argv)
    ensure_namespaces(config.lakekeeper_url, config.warehouse)
    with spark_session(config) as spark:
        summary = run_smoke(spark, config)
    print(json.dumps(summary))
