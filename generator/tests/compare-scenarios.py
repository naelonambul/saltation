import collections
import json
import sys
from pathlib import Path


def normalized(directory):
    directory = Path(directory)
    evidence = json.loads((directory / "scenario-truth.json").read_text())
    services = json.loads((directory / "services.json").read_text())
    manifest = evidence["manifest"]
    requests = evidence["requests"]
    operations = evidence["operations"]
    wire = json.loads((directory / "scenario-wire.json").read_text())
    stamps = {requests[op["request_id"]]: op["business_time"] for op in operations}
    waves = []
    for request in wire:
        stamp = stamps[request["operation"]]
        if not waves or stamp != waves[-1][0]:
            waves.append((stamp, []))
        waves[-1][1].append(request)
    for _, wave in waves:
        wave.sort(key=lambda request: request["operation"])
    labels = evidence["labels"]

    for operation in operations:
        original = operation["request_id"]
        operation["request_id"] = requests[original]
        if "credential_version" in operation.get("result", {}):
            if operation["result"]["credential_version"] != original:
                raise ValueError("reset credential version is not linked to its request")
            operation["result"]["credential_version"] = requests[original]
    for label in labels:
        label["request_id"] = requests[label["request_id"]]
    labels.sort(key=lambda label: (label["request_id"], label["subject_type"], label["subject_id"]))
    requests_by_operation = collections.defaultdict(list)
    for label in labels:
        requests_by_operation[label["request_id"]].append(label)
    for operation in operations:
        key = operation["request_id"]
        expected = [
            {k: (key if k == "request_id" else v) for k, v in label.items() if k != "run_id"}
            for label in operation.pop("labels")
        ]
        expected.sort(key=lambda label: (label["subject_type"], label["subject_id"]))
        if expected != requests_by_operation[key]:
            raise ValueError(f"persisted labels differ from the prepared operation for {key}")
        dependency = operation.get("dependency")
        if dependency:
            for field in ("opening_request_id", "lookup_request_id"):
                if field in dependency:
                    dependency[field] = requests[dependency[field]]

    summary = manifest["summary"]
    return {
        "inputs": {key: value for key, value in manifest["inputs"].items() if key != "journal_format"},
        "manifest": {
            key: summary[key]
            for key in (
                "status",
                "credit",
                "attempted",
                "operations",
                "planned_scenarios",
                "scenario_quotas",
                "operations_by_class_and_persona",
                "scenarios_by_window_class_and_persona",
            )
            if key in summary
        },
        "operations": operations,
        "wire": waves,
        "labels": labels,
        "images": {name: value["image"] for name, value in services.items()},
        "limits": {
            name: [value["nano_cpus"], value["memory_limit_bytes"]] for name, value in services.items()
        },
    }


def diff(left, right, path="root"):
    if isinstance(left, dict) and isinstance(right, dict):
        for key in sorted(left.keys() | right.keys()):
            if key not in left or key not in right:
                raise ValueError(f"key differs at {path}.{key}")
            diff(left[key], right[key], f"{path}.{key}")
    elif isinstance(left, list) and isinstance(right, list):
        if len(left) != len(right):
            raise ValueError(f"length differs at {path} ({len(left)} vs {len(right)})")
        for index, (a, b) in enumerate(zip(left, right, strict=True)):
            diff(a, b, f"{path}[{index}]")
    elif left != right:
        raise ValueError(f"value differs at {path}")


if __name__ == "__main__":
    reference, candidate = map(normalized, sys.argv[1:])
    diff(reference, candidate)
    print(
        json.dumps(
            {"result": "PASS", "operations": len(reference["operations"]), "labels": len(reference["labels"])}
        )
    )
