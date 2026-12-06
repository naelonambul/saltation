import argparse
import json
import sys
from collections.abc import Sequence
from pathlib import Path

from saltation_ml.config import MlConfig


def main(argv: Sequence[str] | None = None) -> None:
    args = sys.argv[1:] if argv is None else argv
    if args and args[0] == "ids-baseline":
        from saltation_ml import ids_baseline

        ids_baseline.main(args[1:])
        return
    parser = argparse.ArgumentParser(prog="saltation-ml")
    commands = parser.add_subparsers(required=True)
    commands.add_parser("ids-baseline", help="Train the IDS baseline")
    bank = commands.add_parser("fds-baseline", help="Verify a bank feature export and publish its model")
    bank.add_argument("--snapshot-dir", required=True, type=Path)
    bank.add_argument("--model-version", required=True)
    bank.add_argument("--output-dir", required=True, type=Path)
    bank.add_argument("--seed", default=42, type=int)
    config = MlConfig(**vars(parser.parse_args(args)))
    from saltation_ml.smoke import run_smoke

    print(json.dumps(run_smoke(config), sort_keys=True, allow_nan=False))
