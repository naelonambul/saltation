from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True, kw_only=True)
class MlConfig:
    snapshot_dir: Path
    model_version: str
    output_dir: Path
    seed: int = 42

    def __post_init__(self) -> None:
        version = self.model_version
        if not version.strip() or Path(version).name != version or version in {".", "..", "latest.json"}:
            raise ValueError("model version must be one available path component")
