import json
import re
import sys
from pathlib import Path


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def read(directory, name):
    return json.loads((directory / name).read_text())


def digest(ref):
    _, separator, value = ref.rpartition("@")
    require(
        separator and re.fullmatch(r"sha256:[a-f0-9]{64}", value),
        "candidate reference needs a manifest digest",
    )
    return value


def received_image(image, received):
    digests, stop = json.JSONDecoder().raw_decode(received)
    platform, identity = received[stop:].split()
    require(
        platform == "linux/arm64" and image in (digests or []),
        "candidate manifest digest is unavailable in the local ARM64 image store",
    )
    return {"ref": image, "id": identity}


def verify_image(image, received, mac):
    local = received_image(image, received)
    record = read(mac, "image.json")
    proofs = (mac / "bank-verifier.log").read_text().splitlines()
    require(
        all(
            f"test generator_lifecycle_{name} ... ok" in proofs
            for name in (
                "proof",
                "rotated_log_order",
                "rejects_reversed_switch_times",
                "rejects_equal_switch_times",
            )
        ),
        "Mac lifecycle fixture did not pass the independent Bank verifier",
    )
    require(
        digest(record["ref"]) == digest(local["ref"]),
        "locally received ARM64 manifest digest differs from the Mac proof",
    )


def scenario_counts(counts):
    return {key: value for key, value in counts.items() if not key.split("/")[1].startswith("normal_")}


def memory_bytes(sample):
    amount, unit = re.fullmatch(r"(\d+(?:\.\d+)?)\s*([A-Za-z]+)", sample.split("/")[0].strip()).groups()
    scale = {"B": 1, "kB": 1000, "MB": 1000**2, "GB": 1000**3, "KiB": 1024, "MiB": 1024**2, "GiB": 1024**3}
    return round(float(amount) * scale[unit])


def compare(mac, oci):
    image = read(oci, "image.json")
    received = (oci / "received-image.txt").read_text()
    require(
        digest(read(mac, "image.json")["ref"]) == digest(image["ref"])
        and image == received_image(image["ref"], received),
        "candidate image identity changed",
    )
    log = (oci / "verifier.log").read_text().splitlines()
    for name in ("proof", "rotated_log_order", "rejects_reversed_switch_times", "rejects_equal_switch_times"):
        require(
            f"test generator_lifecycle_{name} ... ok" in log,
            f"missing independent Bank verifier result: {name}",
        )
    baseline = read(mac, "lifecycle-reconciliation.json")
    candidate = read(oci, "lifecycle-reconciliation.json")
    for scope in ("config", "run", "seed", "credit", "planned_scenarios", "status", "fenced_restart"):
        require(baseline[scope] == candidate[scope], f"OCI lifecycle proof differs from Mac in {scope}")
    require(
        candidate["fenced_restart"] is True and candidate["status"] == "completed",
        "OCI lifecycle proof requires successful fenced restart and completion",
    )
    require(
        scenario_counts(baseline["operation_counts"]) == scenario_counts(candidate["operation_counts"]),
        "OCI scenario operation reconciliation differs from Mac",
    )
    resources = {}
    for name in ("run-backfill", "run-live"):
        records = [json.loads(path.read_text()) for path in sorted(oci.glob(f"??-{name}.json"))]
        successful = [record for record in records if record["state"]["ExitCode"] == 0]
        require(len(successful) == 1 and successful[0]["samples"], f"missing resource samples for {name}")
        record = successful[0]
        require(
            not record["state"]["OOMKilled"]
            and record["restart_count"] == 0
            and record["nano_cpus"] >= 0
            and record["memory_limit_bytes"] >= 0,
            f"invalid resource or restart evidence for {name}",
        )
        resources[name] = {
            "wall_seconds": record["wall_seconds"],
            "peak_sampled_cpu_percent": max(
                float(sample["CPUPerc"].removesuffix("%")) for sample in record["samples"]
            ),
            "peak_sampled_memory_bytes": max(
                memory_bytes(sample["MemUsage"]) for sample in record["samples"]
            ),
            "restart_count": record["restart_count"],
            "nano_cpus": record["nano_cpus"],
            "memory_limit_bytes": record["memory_limit_bytes"],
        }
    report = {
        "image": read(oci, "image.json"),
        "host": read(oci, "host.json"),
        "services": read(oci, "services.json"),
        "generator_resources": resources,
        "mac": baseline,
        "oci": candidate,
        "bank_verifier": "passed",
    }
    (oci / "comparison.json").write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    try:
        if sys.argv[1] == "verify-image":
            verify_image(sys.argv[2], sys.argv[3], Path(sys.argv[4]))
        else:
            compare(Path(sys.argv[2]), Path(sys.argv[3]))
    except (KeyError, OSError, RuntimeError, ValueError) as error:
        sys.exit(f"OCI candidate proof failed: {error}")
