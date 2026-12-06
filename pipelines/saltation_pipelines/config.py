import argparse
from collections.abc import Sequence

from . import bronze_yarn


def snapshot_id(value: str) -> int:
    number = int(value)
    if not 0 < number < 2**63:
        raise argparse.ArgumentTypeError("expected a positive signed 64-bit snapshot ID")
    return number


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Run Saltation Classic pipeline jobs")
    commands = parser.add_subparsers(dest="command", required=True)
    for mode in ("bank", "security"):
        job = commands.add_parser(f"{mode}-bronze")
        job.set_defaults(mode=mode, snapshot_id=None, output=None, start_time=None, end_time=None)
        job.add_argument("--bootstrap-servers", required=True)
        job.add_argument("--topic", required=True)
        job.add_argument("--checkpoint", required=True, type=bronze_yarn.hdfs_path)

    silver = commands.add_parser("security-silver")
    silver.set_defaults(
        mode="silver-security", bootstrap_servers=None, topic=None, checkpoint=None, output=None
    )
    silver.add_argument("--snapshot-id", type=snapshot_id)
    silver.add_argument("--start-time", type=bronze_yarn.utc_minute)
    silver.add_argument("--end-time", type=bronze_yarn.utc_minute)

    transform = commands.add_parser("bank-transform")
    transform.add_argument("--snapshot-id", required=True, type=snapshot_id)
    export = commands.add_parser("bank-snapshot-export")
    export.add_argument("--snapshot-id", required=True, type=snapshot_id)
    export.add_argument("--output", required=True, type=bronze_yarn.hdfs_path)
    export.add_argument("--format", choices=("bronze-jsonl", "feature-parquet"), default="bronze-jsonl")

    args = parser.parse_args(argv)
    if hasattr(args, "mode"):
        bronze_yarn.validate_args(parser, args)
    return args
