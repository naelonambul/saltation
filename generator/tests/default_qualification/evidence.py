import json
import os
import subprocess
import sys
import time
from datetime import UTC, date, datetime, timedelta
from fractions import Fraction
from itertools import pairwise
from pathlib import Path
from re import fullmatch
from urllib.request import ProxyHandler, build_opener


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def output(*args, **options):
    return subprocess.check_output(args, text=True, **options)


def write(path, filename, value):
    (path / filename).write_text(json.dumps(value, indent=2) + "\n")


def preflight(image, directory, topology, *commands):
    path = Path(directory)
    pivot = commands.index("--")
    reference, candidate = commands[:pivot], commands[pivot + 1 :]
    repo_digests, platform, image_id, user = (
        output(
            "docker",
            "image",
            "inspect",
            "-f",
            "{{json .RepoDigests}} {{.Os}}/{{.Architecture}} {{.Id}} {{.Config.User}}",
            image,
        )
        .strip()
        .rsplit(" ", 3)
    )
    require(image in json.loads(repo_digests), "local image does not match pinned digest")
    require(platform == "linux/arm64" and user == "10001:10001", "unexpected image platform or user")
    expected = json.loads(output(*reference, "config", "--format", "json"))
    rendered = json.loads(output(*candidate, "config", "--format", "json"))
    for config in (expected, rendered):
        for name, service in config["services"].items():
            ports = service.get("ports", [])
            require(
                not ports and service.get("network_mode") != "host"
                if topology == "classic"
                else all(port.get("host_ip") == "127.0.0.1" for port in ports),
                f"unexpected published port on {name}",
            )
        for name, volume in config["volumes"].items():
            require(
                volume.get("name") == f"{config['name']}_{name}" and not volume.get("external"),
                "qualification requires project-owned volumes",
            )
    base = expected["services"].pop("generator")
    rust = rendered["services"].pop("generator")
    require(expected == rendered, "generator overlay changed the server stack")
    if topology == "classic":
        services = rendered["services"]
        bank = services["bank"]
        require(
            "kafka" in services
            and "classic_data" in bank["networks"]
            and "internal" in bank["networks"]
            and "classic_data" in services["kafka"]["networks"]
            and bank["environment"].get("KAFKA_BOOTSTRAP_SERVERS") == "kafka:9092"
            and bank["environment"].get("KAFKA_TOPIC") == "bank_events",
            "Bank does not resolve to the dedicated Classic topic",
        )
    require(
        rust["image"] == image and rust["platform"] == platform and "build" not in rust,
        "overlay does not select the immutable Rust runtime",
    )
    limits = rust["deploy"]["resources"]["limits"]
    require(limits == base["deploy"]["resources"]["limits"], "overlay changed generator resource limits")
    require(
        rust["environment"]["SALTATION_MAINTENANCE_MINUTES"]
        == rendered["services"]["bank"]["environment"]["SALTATION_MAINTENANCE_MINUTES"],
        "Bank and generator maintenance settings differ",
    )
    write(
        path,
        "image.json",
        {
            "ref": image,
            "platform": platform,
            "id": image_id,
            "user": user,
            "limits": limits,
            "topology": topology,
        },
    )
    print("qualification preflight passed")


def inventory(project, connector, mode):
    for kind in ("container", "network", "volume"):
        extra = ["-a"] if kind == "container" else []
        require(
            not output(
                "docker", kind, "ls", *extra, "-q", "--filter", f"label=com.docker.compose.project={project}"
            ).strip(),
            f"project already owns {kind} resources",
        )
    if mode != "smoke":
        running = set(output("docker", "ps", "--format", "{{.Names}}").splitlines())
        require(
            running == {connector},
            f"OCI inventory differs from the isolated connector-only window: {sorted(running)}",
        )


def normalize_cpu(directory, project, *compose):
    services = json.loads(output(*compose, "config", "--format", "json"))["services"]
    container_ids = output("docker", "ps", "-q", "--filter", f"label=com.docker.compose.project={project}")
    for container in container_ids.splitlines():
        service, cpu, pid = output(
            "docker",
            "inspect",
            "-f",
            '{{index .Config.Labels "com.docker.compose.service"}} {{.HostConfig.NanoCpus}} {{.State.Pid}}',
            container,
        ).split()
        declared = Fraction(str(services[service]["deploy"]["resources"]["limits"]["cpus"]))
        configured = Fraction(int(cpu), 10**9)
        (relative,) = [
            line[4:]
            for line in Path(f"/proc/{pid}/cgroup").read_text().splitlines()
            if line.startswith("0::/")
        ]
        cpu_max = Path("/sys/fs/cgroup") / relative / "cpu.max"
        quota, period = cpu_max.read_text().split()
        require(
            Fraction(int(quota), int(period)) == declared,
            f"{service} effective CPU differs from Compose limits",
        )
        if configured == declared:
            continue
        require(
            abs(configured - declared) < Fraction(1, 10**6),
            f"{service} configured CPU differs from Compose limits",
        )
        exact = str(services[service]["deploy"]["resources"]["limits"]["cpus"])
        subprocess.run(["docker", "update", "--cpus", exact, container], check=True)
        updated = output("docker", "inspect", "-f", "{{.HostConfig.NanoCpus}}", container).strip()
        require(Fraction(int(updated), 10**9) == declared, f"{service} CPU normalization failed")
        new_quota, new_period = cpu_max.read_text().split()
        require(Fraction(int(new_quota), int(new_period)) == declared, f"{service} kernel quota changed")
        with (Path(directory) / "cpu-normalization.jsonl").open("a") as report:
            print(
                json.dumps(
                    {
                        "service": service,
                        "previous_nano_cpus": int(cpu),
                        "nano_cpus": int(updated),
                        "cpu_max": [int(quota), int(period)],
                    }
                ),
                file=report,
            )


def journal_progress(run_id, command):
    js = """
const pwd = encodeURIComponent(process.env.MONGO_GENERATOR_PASSWORD);
const truth = new Mongo(`mongodb://generator:${pwd}@127.0.0.1:27017/truth`).getDB("truth");
const run = truth.runs.findOne({_id: process.env.QUALIFICATION_RUN}, {_id: 0, progress: 1});
print(JSON.stringify(run?.progress ?? {}));
"""
    return json.loads(
        output(*command, "env", f"QUALIFICATION_RUN={run_id}", "mongosh", "--nodb", "--quiet", "--eval", js)
    )


def monitor(directory, endpoint, project, connector, driver):
    path = Path(directory)
    opener = build_opener(ProxyHandler({}))
    opener.addheaders = [
        ("X-Sim-Token", os.environ["SALTATION_SIM_TOKEN"]),
        ("X-Internal-Token", os.environ["SALTATION_INTERNAL_TOKEN"]),
    ]
    connector_id = (
        output("docker", "inspect", "-f", "{{.Id}}", connector).strip() if connector != "-" else None
    )
    command = ["docker", "ps", "-q", "--no-trunc", "--filter", f"label=com.docker.compose.project={project}"]
    mongo = output(
        "docker",
        "ps",
        "-q",
        "--filter",
        f"label=com.docker.compose.project={project}",
        "--filter",
        "label=com.docker.compose.service=mongo",
    ).strip()
    require(len(mongo.splitlines()) == 1, "isolated truth container missing")
    seeded = False
    failures = 0
    with (path / "samples.jsonl").open("w", buffering=1) as samples:
        while True:
            try:
                state = json.loads(output("docker", "inspect", "-f", "{{json .State}}", driver))
                ids = output(*command).splitlines()
                if connector_id:
                    ids.append(connector_id)
                stats = output("docker", "stats", "--no-stream", "--format", "{{json .}}", *ids)
                sample = {
                    "at": datetime.now(UTC).isoformat(),
                    "containers": [json.loads(line) for line in stats.splitlines()],
                    "driver_running": state["Running"],
                }
                with opener.open(f"http://{endpoint}/internal/v1/outbox", timeout=10) as response:
                    sample["outbox"] = json.load(response)
                with opener.open(f"http://{endpoint}/internal/v1/clock", timeout=10) as response:
                    sample["clock"] = json.load(response)
                if not seeded:
                    progress = journal_progress(project, ["docker", "exec", mongo])
                    seeded = progress.get("seed_state") == "seeded" and progress.get("status") in {
                        "running",
                        "completed",
                    }
                sample["seeded"] = seeded
                if Path("/proc/meminfo").is_file():
                    sample["host_mem_available"] = next(
                        line
                        for line in Path("/proc/meminfo").read_text().splitlines()
                        if line.startswith("MemAvailable:")
                    )
                    sample["host_load"] = Path("/proc/loadavg").read_text().strip()
                print(json.dumps(sample), file=samples)
                failures = 0
                if not state["Running"]:
                    break
                time.sleep(10)
            except (OSError, subprocess.SubprocessError) as error:
                failures += 1
                key = "sample_error" if failures == 3 else "sample_retry"
                print(json.dumps({"at": datetime.now(UTC).isoformat(), key: str(error)}), file=samples)
                if failures == 3:
                    raise
                time.sleep(5)


def events(source, destination):
    with Path(destination).open("w") as report:
        for line in Path(source).read_text().splitlines():
            event = json.loads(line)
            fields = {key: event[key] for key in ("Type", "Action", "timeNano") if key in event}
            actor = event["Actor"]
            fields["id"] = actor["ID"]
            fields["service"] = actor["Attributes"].get("com.docker.compose.service")
            print(json.dumps(fields), file=report)


def read(path, filename):
    return json.loads((path / filename).read_text())


def inputs(directory, mode, run_id, first, days, customers, quotas):
    first_day = date.fromisoformat(first)
    write(
        Path(directory),
        "workload.json",
        {
            "mode": mode,
            "run_id": run_id,
            "first": first_day.isoformat(),
            "days": int(days),
            "end": (first_day + timedelta(days=int(days))).isoformat(),
            "customers": int(customers),
            "quotas": json.loads(quotas),
            "started": datetime.now(UTC).isoformat(),
        },
    )


def oracle(directory, *compose):
    path = Path(directory)
    parameters = read(path, "workload.json")
    values = [date.fromisoformat(parameters[key]).isoformat() for key in ("first", "end")] + [
        datetime.fromisoformat(parameters["started"]).astimezone(UTC).isoformat(timespec="microseconds"),
        datetime.now(UTC).isoformat(timespec="microseconds"),
    ]
    sql = Path(__file__).with_name("oracle.sql").read_text()
    for index, value in enumerate(values, 1):
        sql = sql.replace(f"&{index}", value)
    report = output(
        *compose,
        "exec",
        "-T",
        "-e",
        "ORACLE_SID=ORCLCDB",
        "oracle",
        "sqlplus",
        "-s",
        "-L",
        "/",
        "as",
        "sysdba",
        input=sql,
    )
    (path / "oracle.txt").write_text(report)


def fault(directory, endpoint, driver, run_id, *compose):
    path = Path(directory)
    opener = build_opener(ProxyHandler({}))
    opener.addheaders = [
        ("X-Sim-Token", os.environ["SALTATION_SIM_TOKEN"]),
        ("X-Internal-Token", os.environ["SALTATION_INTERNAL_TOKEN"]),
    ]
    read_journal = [*compose, "exec", "-T", "mongo"]

    def observe():
        require(
            output("docker", "inspect", "-f", "{{.State.Running}}", driver).strip() == "true",
            "generator exited before demonstrating outbox pause",
        )
        progress = journal_progress(run_id, read_journal)
        with opener.open(f"http://{endpoint}/internal/v1/outbox", timeout=10) as response:
            backlog = json.load(response)["undelivered"]
        with opener.open(f"http://{endpoint}/internal/v1/clock", timeout=10) as response:
            clock = json.load(response)["business_time"]
        value = {
            "at": datetime.now(UTC).isoformat(),
            "undelivered": backlog,
            "progress": progress,
            "clock": clock,
        }
        with (path / "fault-samples.jsonl").open("a") as report:
            print(json.dumps(value), file=report)
        return value

    def wait_for(predicate, label, timeout):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            value = observe()
            if predicate(value):
                return value
            time.sleep(5)
        raise RuntimeError(f"timed out waiting for {label}")

    wait_for(lambda s: s["progress"].get("status") == "running", "cold provisioning", 2 * 3600)
    try:
        subprocess.run([*compose, "stop", "relay-mongo"], check=True)
        paused = wait_for(
            lambda s: s["progress"].get("paused") and s["undelivered"] > 50000,
            "backlog buildup and durable pause",
            4 * 3600,
        )
        time.sleep(10)
        still_paused = observe()
        require(
            still_paused["progress"].get("paused")
            and still_paused["progress"].get("current") == paused["progress"].get("current")
            and still_paused["clock"] == paused["clock"]
            and still_paused["undelivered"] == paused["undelivered"],
            "generator advanced its checkpoint while the outbox was paused",
        )
        sql = """
WHENEVER SQLERROR EXIT FAILURE
SET PAGESIZE 0 FEEDBACK OFF HEADING OFF TRIMSPOOL ON
ALTER SESSION SET CONTAINER = ORCLPDB1;
SELECT 'capacity|' || SUM(GREATEST(bytes, maxbytes)) FROM dba_data_files WHERE tablespace_name = 'OUTBOX_TS';
SELECT 'event|' || event_id FROM saltation.outbox;
EXIT SUCCESS
"""
        report = output(
            *compose,
            "exec",
            "-T",
            "-e",
            "ORACLE_SID=ORCLCDB",
            "oracle",
            "sqlplus",
            "-s",
            "-L",
            "/",
            "as",
            "sysdba",
            input=sql,
        )
        (path / "queued-outbox.txt").write_text(report)
        maximum = int(
            next(line.split("|")[1] for line in report.splitlines() if line.startswith("capacity|"))
        )
        require(0 < maximum <= 4 * 1024**3, "outbox tablespace capacity exceeds 4 GiB")
        write(
            path, "fault-pause.json", {"paused": paused, "confirmed": still_paused, "maximum_bytes": maximum}
        )
    finally:
        subprocess.run([*compose, "start", "relay-mongo"], check=True)
    recovered = wait_for(
        lambda s: s["progress"].get("paused") is False and s["undelivered"] < 10000,
        "relay recovery and resumed admission",
        30 * 60,
    )
    write(path, "fault-resumed.json", recovered)


def verify(directory):
    path = Path(directory)
    workload = read(path, "workload.json")
    image = read(path, "image.json")
    if image.get("topology") == "classic":
        before = (path / "kafka-before.txt").read_text().strip()
        earliest = (path / "kafka-earliest.txt").read_text().strip()
        after = (path / "kafka-after.txt").read_text().strip()
        offset = fullmatch(r"bank_events:0:([1-9][0-9]*)", after)
        require(
            before == earliest == "bank_events:0:0" and offset,
            "Classic Kafka topic did not advance from an empty log",
        )
        kafka_ids = (path / "kafka-ids.txt").read_text().splitlines()
        mongo_ids = (path / "mongo-event-ids.txt").read_text().splitlines()
        require(
            len(kafka_ids) == int(offset[1])
            and len(mongo_ids) == len(set(mongo_ids))
            and all(fullmatch(r"[0-7][0-9A-HJKMNP-TV-Z]{25}", item) for item in mongo_ids)
            and set(kafka_ids) == set(mongo_ids),
            "Classic Kafka and MongoDB event IDs differ",
        )
    require((path / "driver-exit.txt").read_text().strip() == "0", "generator container failed")
    files = ("events.jsonl", "samples.jsonl")
    events_data, samples = [
        [json.loads(line) for line in (path / filename).read_text().splitlines()] for filename in files
    ]
    require(events_data, "no container lifecycle evidence")
    driver_id = (path / "driver-id.txt").read_text().strip()
    driver_events = [row["Action"] for row in events_data if row["id"] == driver_id]
    require(driver_events.count("start") == driver_events.count("die") == 1, "incomplete driver event stream")
    expected_exits = {"generator", "relay-mongo"} if workload["mode"] == "fault-outbox" else {"generator"}
    require(
        not any(
            item.get("Action") in {"oom", "restart", "health_status: unhealthy"}
            or item.get("Action") == "die"
            and item.get("service") not in expected_exits
            for item in events_data
        ),
        "unexpected container lifecycle event",
    )
    require(samples and all("sample_error" not in item for item in samples), "monitoring failed")
    samples = [sample for sample in samples if "sample_retry" not in sample]
    require(samples and samples[-1]["driver_running"] is False, "monitor did not record driver exit")
    require(samples[-1]["outbox"]["undelivered"] == 0, "outbox did not drain")
    require(
        samples[-1]["clock"]["rolled_through"]
        == (date.fromisoformat(workload["end"]) - timedelta(days=1)).isoformat(),
        "Bank rollover did not reach the last date",
    )
    if workload["mode"] == "fault-outbox":
        pause = read(path, "fault-pause.json")
        resumed = read(path, "fault-resumed.json")
        require(
            pause["paused"]["progress"]["paused"] is True
            and pause["paused"]["undelivered"] > 50000
            and resumed["progress"]["paused"] is False
            and resumed["undelivered"] < 10000,
            "missing observed outbox hysteresis",
        )
    else:
        require(
            not any(
                all(a["outbox"]["undelivered"] < b["outbox"]["undelivered"] for a, b in pairwise(window))
                and window[-1]["outbox"]["undelivered"] > 10000
                for start in range(len(samples) - 5)
                if (window := samples[start : start + 6])
            ),
            "sustained outbox backlog growth",
        )
    oracle_rows = [line.strip().split("|") for line in (path / "oracle.txt").read_text().splitlines()]
    oracle_totals = {row[0]: int(row[1]) for row in oracle_rows if len(row) == 2}
    for key in (
        "outbox",
        "missing_close",
        "bad_ledger",
        "bad_transfer",
        "duplicates",
        "bad_timestamp",
        "bad_ledger_timestamp",
        "bad_card",
    ):
        require(oracle_totals.get(key) == 0, f"Oracle reconciliation failed for {key}")
    require(oracle_totals.get("customers") == workload["customers"], "provisioned population differs")
    closes = {row[1]: (int(row[2]), int(row[3])) for row in oracle_rows if row[0] == "close"}
    first = date.fromisoformat(workload["first"])
    days = [(first + timedelta(days=index)).isoformat() for index in range(workload["days"])]
    require(
        set(closes) == set(days)
        and all(n >= workload["customers"] and bad == 0 for n, bad in closes.values()),
        "daily close failed",
    )
    transaction_requests = {row[1]: row[2] for row in oracle_rows if row[0] == "request"}
    reports = [line.split("|", 1) for line in (path / "truth.txt").read_text().splitlines() if "|" in line]
    truth = json.loads(next(value for kind, value in reports if kind == "truth-report"))
    labels = {value for kind, value in reports if kind == "truth-id"}
    events_ids = {value for kind, value in reports if kind == "event-id"}
    if workload["mode"] == "fault-outbox":
        queued = (path / "queued-outbox.txt").read_text().splitlines()
        queued_ids = {line.strip().split("|")[1] for line in queued if line.startswith("event|")}
        require(len(queued_ids) > 50000, "outage did not produce enough queued event IDs")
        require(
            queued_ids <= {value for kind, value in reports if kind == "delivered-id"},
            "queued outage events are missing after recovery",
        )
    internal_reads = {value for kind, value in reports if kind == "internal-id"}
    account_labels = {
        (request, account): label
        for kind, value in reports
        if kind == "account-label"
        for request, account, label in [value.split("|")]
    }
    require(
        transaction_requests.keys() <= events_ids and labels <= events_ids | internal_reads,
        "Oracle requests or labelled dispatches have missing bank events",
    )
    require(
        all(
            (request in labels) == (listener == "GENERATOR")
            for request, listener in transaction_requests.items()
        ),
        "request listener and labels differ",
    )
    require(
        truth["duplicateLabels"] == truth["missingOperationLabels"] == 0,
        "subject label reconciliation failed",
    )
    require(truth["missingOperationEvents"] == 0, "scenario operation events did not reconcile")
    started_ms = datetime.fromisoformat(workload["started"]).timestamp() * 1000
    require(
        truth["badEventTimes"] == 0
        and truth["firstRecorded"] is not None
        and started_ms
        <= truth["firstRecorded"]
        <= truth["lastRecorded"]
        <= datetime.now(UTC).timestamp() * 1000,
        "Bank event timestamps fall outside the business or recording window",
    )
    require(truth["malformedCardEvents"] == 0, "card event attributes did not reconcile")
    bc_transfers = {request for (request, _), label in account_labels.items() if label == "C"} & {
        request for (request, _), label in account_labels.items() if label == "B"
    }
    for _, request, account, sign in (row for row in oracle_rows if row[0] == "leg"):
        label = account_labels.get((request, account))
        require(label is not None, f"missing label for Oracle ledger subject {request}")
        if request in bc_transfers:
            require(label == ("B" if sign == "-1" else "C"), f"wrong B/C ledger subject label {request}")
    summary = truth["summary"]
    inputs = truth["inputs"]
    config = inputs["config"]
    run = inputs["run"]
    require(
        inputs["seed"] == 20261112
        and config["population"] == workload["customers"]
        and config["amplification"] == 20
        and config["annual"] == workload["quotas"]
        and config["normal"] is True
        and run["workers"] == 8
        and run["first"] == workload["first"]
        and run["days"] == workload["days"]
        and run["live_at"] is None,
        "journal inputs differ from the qualification workload",
    )
    require(
        bool(fullmatch(r"sha256:[0-9a-f]{64}", inputs["schedule_digest"]))
        and inputs["backfill_schedule_digest"] == inputs["schedule_digest"]
        and inputs["planned_counts"]["backfill"]["episodes"] == summary["planned_scenarios"],
        "journal schedule identity or planned episode counts differ",
    )
    progress = summary["progress"]
    require(
        progress["backfill_finished"] is True
        and progress["paused"] is False
        and progress["wave_date"] is None
        and progress["intended"] is None
        and progress["backfill_day"] == workload["end"]
        and datetime.fromisoformat(progress["current"])
        == datetime.fromisoformat(samples[-1]["clock"]["business_time"])
        == datetime.fromisoformat(inputs["backfill_end"]),
        "final journal checkpoint differs from the Bank clock",
    )
    require(
        summary["run_id"] == workload["run_id"] and summary["status"] == "completed",
        "unexpected run completion status or run ID",
    )
    require(
        summary["credit"]
        == summary["scenario_quotas"]
        == ({"annual": workload["quotas"]} if workload["quotas"] else {}),
        "scenario credits differ",
    )
    require(set(summary["states"]) <= {"succeeded", "declined"}, "unresolved generator operations")
    expected_pruned = set(days[: max(0, len(days) - 7)])
    require(
        set(truth["archivedNormal"]) == expected_pruned
        and set(truth["normalDays"]) == set(days) - expected_pruned,
        "normal-operation journal retention differs",
    )
    if workload["mode"] == "qualify":
        personas = {
            persona
            for block in summary["operations_by_class_and_persona"].values()
            for persona, counts in block.items()
            if counts["completed"]
        }
        require(len(personas - {"unclassified"}) == 4, "all four personas must complete activity")
        for name in ("budget-before.txt", "budget-active.txt"):
            require((path / name).stat().st_size > 0, "effective quota evidence missing")
        if image.get("topology") == "classic":
            services = {"oracle", "mongo", "bank", "web", "alloy", "loki", "prometheus", "grafana", "kafka"}
            for name, members in (
                ("budget-before.txt", services),
                ("budget-active.txt", services | {"generator"}),
            ):
                *rows, summary_line = (path / name).read_text().splitlines()
                audited = {row.split(": effective ", 1)[0] for row in rows}
                require(
                    fullmatch(r"classic-generator: [0-9]+(?:[./][0-9]+)? vCPU, [0-9]+ bytes", summary_line)
                    and len(rows) == len(audited) == len(members) + 1
                    and members < audited
                    and all(": effective " in row for row in rows),
                    "Classic generator effective quota audit did not pass",
                )
        require(all("host_mem_available" in item for item in samples), "OCI host headroom evidence missing")
    first_backfill = next((item["at"] for item in samples if item["seeded"]), None)
    require(first_backfill is not None, "durable seed completion boundary was not observed")
    start = datetime.fromisoformat(workload["started"])
    boundary = datetime.fromisoformat(first_backfill)
    end = datetime.fromisoformat(samples[-1]["at"])
    backfill_seconds = (end - boundary).total_seconds()
    write(
        path,
        "result.json",
        {
            "status": "passed",
            "mode": workload["mode"],
            "image": image["ref"],
            "closes": closes,
            "ledger": oracle_totals,
            "credited": summary["credit"],
            "labelled_requests": len(labels),
            "oracle_requests": len(transaction_requests),
            "pruned_dates": sorted(expected_pruned),
            "samples": len(samples),
            "provisioning_seconds_sampled": (boundary - start).total_seconds(),
            "backfill_seconds_sampled": backfill_seconds,
            "labelled_requests_per_second_sampled": len(labels) / backfill_seconds
            if backfill_seconds > 0
            else None,
        },
    )
    print("qualification evidence passed")


def main():
    command, *args = sys.argv[1:]
    actions = {
        "preflight": preflight,
        "inventory": inventory,
        "normalize-cpu": normalize_cpu,
        "monitor": monitor,
        "events": events,
        "inputs": inputs,
        "oracle": oracle,
        "fault": fault,
        "verify": verify,
    }
    try:
        actions[command](*args)
    except (OSError, RuntimeError, subprocess.SubprocessError) as error:
        print(error, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
