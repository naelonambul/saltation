from pathlib import Path
from tempfile import TemporaryDirectory

from saltation_ml.config import MlConfig
from saltation_ml.ids_baseline import _json_bytes, _publish


def publish(config: MlConfig, files: dict[str, bytes], summary: dict) -> None:
    root = config.output_dir
    root.mkdir(parents=True, exist_ok=True)
    target = root / config.model_version
    with TemporaryDirectory(dir=root) as temporary:
        stage = Path(temporary) / "bundle"
        stage.mkdir()
        for name, content in files.items():
            (stage / name).write_bytes(content)
        try:
            _publish(stage, target)
        except FileExistsError:
            if (
                target.is_symlink()
                or not target.is_dir()
                or {entry.name for entry in target.iterdir()} != files.keys()
                or any(
                    path.is_symlink() or not path.is_file() or path.read_bytes() != files[path.name]
                    for path in target.iterdir()
                )
            ):
                raise FileExistsError(f"Conflicting model version: {config.model_version}") from None
        pointer = Path(temporary) / "latest.json"
        pointer.write_bytes(_json_bytes(summary))
        pointer.replace(root / "latest.json")
