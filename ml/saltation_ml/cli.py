import json
import sys
from collections.abc import Sequence

from saltation_ml.config import MlConfig
from saltation_ml.smoke import run_smoke


def main(argv: Sequence[str] | None = None) -> None:
    args = sys.argv[1:] if argv is None else argv
    if args and args[0] == "ids-baseline":
        from saltation_ml import ids_baseline

        ids_baseline.main(args[1:])
        return
    config = MlConfig.from_args(argv)
    print(json.dumps(run_smoke(config), sort_keys=True, allow_nan=False))
