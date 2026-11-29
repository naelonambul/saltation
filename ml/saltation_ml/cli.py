import json
from collections.abc import Sequence

from saltation_ml.config import MlConfig
from saltation_ml.smoke import run_smoke


def main(argv: Sequence[str] | None = None) -> None:
    config = MlConfig.from_args(argv)
    print(json.dumps(run_smoke(config), sort_keys=True, allow_nan=False))
