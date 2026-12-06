import json
from collections.abc import Sequence

from . import bronze_yarn
from .config import parse_args
from .session import spark_session


def main(argv: Sequence[str] | None = None) -> None:
    args = parse_args(argv)
    with spark_session(args.command) as spark:
        if args.command == "bank-snapshot-export":
            if args.format == "bronze-jsonl":
                bronze_yarn.read_snapshot(spark, args.snapshot_id, args.output)
                return
            from . import smoke

            summary = smoke.export_features(spark, args.snapshot_id, args.output)
        else:
            with bronze_yarn.writer_lock(spark):
                if args.command == "security-silver":
                    bronze_yarn.publish_security(spark, args)
                    return
                if args.command == "bank-transform":
                    from . import smoke

                    summary = smoke.bank_transform(spark, args.snapshot_id)
                else:
                    current = bronze_yarn.ingest(
                        spark, args.bootstrap_servers, args.topic, args.checkpoint, args.mode
                    )
                    print(f"BRONZE_SNAPSHOT_ID={json.dumps(current)}", flush=True)
                    return
        if summary is not None:
            print(json.dumps(summary), flush=True)
