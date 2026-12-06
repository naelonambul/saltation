import json

import pytest

from tests.generate_ids_fixtures import FIXTURES, generate


@pytest.mark.parametrize("variant", ["forest", "minimal"])
def test_frozen_reference(tmp_path, variant):
    first = tmp_path / "first"
    generate(first, variant)
    if FIXTURES.is_dir():
        reference = FIXTURES
    else:
        reference = tmp_path / "second"
        generate(reference, variant)
    for name in ("golden.json", "model.onnx", "manifest.json", "evaluation.json"):
        assert (first / variant / name).read_bytes() == (reference / variant / name).read_bytes(), name
    if variant == "minimal":
        expected = (reference / variant / "tie.onnx").read_bytes()
        assert (first / variant / "tie.onnx").read_bytes() == expected
    rows = json.loads((reference / variant / "golden.json").read_bytes())["rows"]
    for row in rows:
        onnx = row["onnx_probabilities"]
        sklearn = row["sklearn_probabilities"]
        assert len(onnx) == len(sklearn) == 2
        assert max(abs(a - b) for a, b in zip(onnx, sklearn, strict=True)) <= 1e-5
        assert row["onnx_label"] == row["sklearn_label"] == int(sklearn[1] > sklearn[0])
    assert {row["onnx_label"] for row in rows} == {0, 1}
