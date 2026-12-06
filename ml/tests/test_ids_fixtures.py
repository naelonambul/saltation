import json

import pytest

from tests.generate_ids_fixtures import FIXTURES, generate


@pytest.mark.parametrize("variant", ["forest", "singleton"])
def test_frozen_reference(tmp_path, variant):
    generate(tmp_path, variant)
    for name in ("golden.json", "model.onnx", "manifest.json", "evaluation.json"):
        assert (tmp_path / variant / name).read_bytes() == (FIXTURES / variant / name).read_bytes(), name
    rows = json.loads((FIXTURES / variant / "golden.json").read_bytes())["rows"]
    for row in rows:
        assert abs(row["onnx_score"] - row["sklearn_score"]) <= 1e-5
        assert row["onnx_label"] == row["sklearn_label"] == (-1 if row["onnx_score"] < 0 else 1)
    if variant == "singleton":
        assert all(row["onnx_score"] == row["sklearn_score"] == 0 for row in rows)
    else:
        assert {row["onnx_label"] for row in rows} == {-1, 1}
