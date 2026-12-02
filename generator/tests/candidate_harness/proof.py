import collections
import json
import os
import random
import re
import secrets
import subprocess
import sys
import threading
import time
from contextlib import ExitStack
from datetime import UTC, datetime, timedelta, timezone
from datetime import time as wall_time
from pathlib import Path

from proxy import MODE, TRANSFER

LOGIN = "/v2.0/ext/auth/login"
ATM_START = "/atm/v1/session"
WITHDRAW = "/atm/v1/cash/withdraw"
TOKEN = "/oauth/2.0/token"
CARD = "/card/v1/authorize"
ACCOUNTS = "/internal/v1/seed/accounts"
CONTROL = {
    "/internal/v1/clock",
    "/internal/v1/clock/set",
    "/internal/v1/clock/advance",
    "/internal/v1/outbox",
    "/internal/v1/sim/preflight",
    TOKEN,
    MODE,
}
DATE = "2026-11-01"
STAGE6_START = 73_000_000
POPULATION = 40
DAYS = 7
LIVE_SECONDS = 150
ANNUAL = {"A": 1, "B": 2, "C": 2, "E": 1, "F": 1, "G": 1, "lookalike": 6}
LIVE = {"B": 2, "C": 2, "D": 2}
KST = timezone(timedelta(hours=9))
HERE = Path(__file__).resolve().parent
CARDS = (
    ("g_login", LOGIN),
    ("g_atm_start", ATM_START),
    ("g_atm_withdraw", WITHDRAW),
    ("trip_login", LOGIN),
    ("network_token", TOKEN),
    ("g_small", CARD),
    ("g_large", CARD),
    ("g_decline", CARD),
    ("trip_card", CARD),
    ("online_card", CARD),
    ("normal_card", CARD),
)
BEHAVIOR = (
    ("e_baseline_login", LOGIN),
    ("e_baseline_transfer", TRANSFER),
    ("f_baseline", LOGIN),
    ("travel_baseline", LOGIN),
    ("phone_baseline", LOGIN),
    ("buyer_baseline", LOGIN),
    ("f_anomaly", LOGIN),
    ("e_setup", LOGIN),
    ("e_1", TRANSFER),
    ("e_2", TRANSFER),
    ("e_3", TRANSFER),
    ("e_4", TRANSFER),
    ("buyer_setup", LOGIN),
    ("purchase", TRANSFER),
    ("travel_login", LOGIN),
    ("phone_login", LOGIN),
    ("household_1", LOGIN),
    ("household_2", LOGIN),
)


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def ulid():
    value = (time.time_ns() // 1_000_000 << 80) | secrets.randbits(80)
    alphabet = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
    return "".join(alphabet[(value >> shift) & 31] for shift in range(125, -1, -5))


def run(args, **kwargs):
    return subprocess.run(args, text=True, stdout=subprocess.PIPE, **kwargs)


def close_process(process):
    if process.stdin and not process.stdin.closed:
        process.stdin.close()
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()


class Truth:
    def __init__(self, compose, run_id, stack):
        self.run_id = run_id
        self.lock = threading.Lock()
        code = (HERE / "truth.js").read_text()
        self.process = subprocess.Popen(
            [*compose, "exec", "-T", "mongo", "mongosh", "--quiet", "--nodb", "--eval", code],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )
        stack.callback(close_process, self.process)
        require(self.read() == {"ready": True}, "truth reader could not start")

    def read(self):
        for line in self.process.stdout:
            if line.startswith("proof:"):
                result = json.loads(line.removeprefix("proof:"))
                require("error" not in result, "MongoDB truth query failed")
                return result
        raise RuntimeError("truth reader exited")

    def query(self, action, **params):
        with self.lock:
            print(
                json.dumps({"action": action, "run_id": self.run_id, **params}),
                file=self.process.stdin,
                flush=True,
            )
            return self.read()["value"]


class Proof:
    def __init__(self, kind, project, compose_flags):
        require(re.fullmatch(r"[a-z0-9][a-z0-9_-]*", project), "invalid Compose project")
        self.kind = kind
        self.project = project
        self.compose = ["docker", "compose", "--project-name", project, *compose_flags]
        self.identifier = ulid()
        self.run_id = ("stage6-ci-" if kind in {"scenarios", "lifecycle"} else "") + self.identifier
        if kind in {"scenarios", "lifecycle"} and (run_id := os.environ.get("SALTATION_CANDIDATE_RUN_ID")):
            require(re.fullmatch(r"stage6-ci-[a-zA-Z0-9]+", run_id), "invalid Stage 6 candidate run ID")
            self.run_id = run_id
        self.name = f"{project}-candidate-{self.identifier.lower()}"
        self.image = os.environ.get("SALTATION_IT_GENERATOR_IMAGE") or "saltation/generator:local"
        self.proxy = f"{self.name}-proxy"
        self.proxy_host = f"generator-proof-{self.identifier.lower()}"
        self.records = []
        self.dispatched = set()
        self.errors = []
        self.fault = None
        self.fault_path = None
        self.active = None
        self.sequence = 0
        self.truth = None
        self.evidence_dir = os.environ.get("SALTATION_CANDIDATE_EVIDENCE_DIR")

    def start(self, stack):
        selected = run([*self.compose, "--profile", "tools", "config", "--images", "generator"], check=True)
        require(
            selected.stdout.splitlines() == [self.image], "Compose generator image differs from candidate"
        )
        image = (
            run(
                ["docker", "image", "inspect", "-f", "{{.Os}}/{{.Architecture}} {{.Id}}", self.image],
                check=True,
            )
            .stdout.strip()
            .split()
        )
        require(len(image) == 2 and image[0] == "linux/arm64", "candidate must be a local Linux ARM64 image")
        self.image_id = image[1]
        self.evidence("image.json", {"ref": self.image, "id": self.image_id})
        if self.kind in {"bc", "lifecycle", "scenarios"}:
            self.truth = Truth(self.compose, self.run_id, stack)
        tool = os.environ.get("SALTATION_CANDIDATE_PROXY_IMAGE", "python:3.13-slim")
        process = subprocess.Popen(
            [
                "docker",
                "run",
                "--rm",
                "-i",
                "--name",
                self.proxy,
                "--label",
                f"com.docker.compose.project={self.project}",
                "--label",
                "com.docker.compose.oneoff=True",
                "--network",
                f"{self.project}_internal",
                "--network-alias",
                self.proxy_host,
                "--mount",
                f"type=bind,source={HERE / 'proxy.py'},target=/proof-proxy.py,readonly",
                tool,
                "python",
                "-B",
                "/proof-proxy.py",
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )
        ready = threading.Event()
        bridge = threading.Thread(target=self.serve, args=(process, ready), daemon=True)
        bridge.start()
        stack.callback(self.stop_proxy, process, bridge)
        require(ready.wait(timeout=180), "Bank observation proxy did not become ready")
        self.check()

    def stop_proxy(self, process, bridge):
        if process.poll() is None:
            run(["docker", "rm", "-f", self.proxy], stderr=subprocess.DEVNULL)
        close_process(process)
        bridge.join(timeout=5)

    def serve(self, process, ready):
        for line in process.stdout:
            try:
                record = json.loads(line)
                decision = self.observe(record, ready)
            except Exception as error:
                self.errors.append(str(error))
                decision = {}
                ready.set()
            try:
                print(
                    json.dumps({"allow": False, "fault": False, **decision}), file=process.stdin, flush=True
                )
            except (BrokenPipeError, ValueError):
                break
        if not ready.is_set():
            self.errors.append("Bank observation proxy exited before readiness")
            ready.set()

    def observe(self, record, ready):
        event = record["type"]
        if event == "ready":
            ready.set()
            return {}
        if event == "error":
            raise RuntimeError(f"Bank observation proxy failed ({record['detail']})")
        if event == "committed_response_discarded":
            require(
                self.fault is None and record["path"] == self.fault_path and self.active,
                "unexpected committed response discard",
            )
            self.fault = record
            run(["docker", "kill", "--signal", "KILL", self.active], check=True)
            return {}
        require(event == "request", "unknown proxy event")
        path, request_id = record["path"], record["id"]
        self.records.append(record)
        if self.kind == "lifecycle" and path not in CONTROL and not path.startswith("/internal/v1/seed/"):
            require(
                request_id and request_id not in self.dispatched, "duplicate or missing dispatch request ID"
            )
            require(
                self.truth.query("dispatch", request_id=request_id),
                "request lacks durable pre-dispatch labels",
            )
            self.dispatched.add(request_id)
        return {"allow": True, "fault": path == self.fault_path}

    def check(self):
        require(not self.errors, "; ".join(self.errors))

    def evidence(self, name, body):
        if self.evidence_dir:
            evidence = Path(self.evidence_dir)
            evidence.mkdir(parents=True, exist_ok=True)
            (evidence / name).write_text(json.dumps(body, indent=2, sort_keys=True) + "\n")

    def sample(self, container, stop, samples):
        while not stop.is_set():
            try:
                result = run(
                    ["docker", "stats", "--no-stream", "--format", "{{json .}}", container],
                    stderr=subprocess.DEVNULL,
                    timeout=15,
                )
            except subprocess.TimeoutExpired:
                continue
            if result.returncode == 0 and result.stdout.strip():
                samples.append({"at": datetime.now(UTC).isoformat(), **json.loads(result.stdout)})
            stop.wait(1)

    def cli(self, *args, fault=None, rejected=False):
        self.sequence += 1
        container = f"{self.name}-{self.sequence}"
        self.active, self.fault_path = container, fault
        command = [
            *self.compose,
            "--profile",
            "tools",
            "run",
            "--no-deps",
            "--pull",
            "never",
            "-T",
            "--name",
            container,
        ]
        command += ["-e", f"SALTATION_BANK_URL=http://{self.proxy_host}:8080"]
        if self.kind == "lifecycle":
            command += ["-e", "SALTATION_GEN_LIFECYCLE_PROOF=1"]
        stop = threading.Event()
        samples = []
        sampling = threading.Thread(target=self.sample, args=(container, stop, samples), daemon=True)
        started = time.monotonic()
        if (
            self.evidence_dir
            and not rejected
            and args[0]
            in {
                "run-backfill",
                "run-live",
                "generator-bc",
                "generator-cards",
                "generator-behavior",
            }
        ):
            sampling.start()
        try:
            result = run([*command, "generator", *args], timeout=1800)
            inspected = run(
                [
                    "docker",
                    "inspect",
                    "-f",
                    "{{json .Image}} {{json .Config.User}} {{json .State}} "
                    "{{json .RestartCount}} {{json .HostConfig.NanoCpus}} {{json .HostConfig.Memory}}",
                    container,
                ],
                check=True,
            ).stdout
            decoder = json.JSONDecoder()
            values = []
            while inspected.strip():
                value, end = decoder.raw_decode(inspected.lstrip())
                values.append(value)
                inspected = inspected.lstrip()[end:]
            image, user, state, restarts, nano_cpus, memory = values
            require(image == self.image_id, "proof container ran a different image")
            require(user.split(":")[0] not in {"", "root", "0"}, "candidate container must run as non-root")
            self.check()
            if fault:
                require(
                    result.returncode == state["ExitCode"] == 137
                    and state["OOMKilled"] is False
                    and self.fault
                    and self.fault["path"] == fault,
                    "candidate did not exit after the proxy discarded a committed Bank response",
                )
                return None
            if rejected:
                require(
                    result.returncode == state["ExitCode"] and 0 < result.returncode < 126,
                    "candidate accepted a fenced restart or failed to start",
                )
                return None
            require(
                result.returncode == state["ExitCode"] == 0,
                f"candidate command {args[0]} exited {result.returncode}",
            )
            return json.loads(result.stdout)
        finally:
            self.active, self.fault_path = None, None
            stop.set()
            if sampling.ident is not None:
                sampling.join(timeout=16)
            run(["docker", "rm", "-f", container], stderr=subprocess.DEVNULL)
            if self.evidence_dir and "state" in locals():
                elapsed = (
                    datetime.fromisoformat(state["FinishedAt"]) - datetime.fromisoformat(state["StartedAt"])
                ).total_seconds()
                self.evidence(
                    f"{self.sequence:02d}-{args[0]}.json",
                    {
                        "container": container,
                        "image": image,
                        "user": user,
                        "state": state,
                        "restart_count": restarts,
                        "nano_cpus": nano_cpus,
                        "memory_limit_bytes": memory,
                        "wall_seconds": time.monotonic() - started,
                        "container_seconds": elapsed,
                        "samples": samples,
                    },
                )

    def requests(self, begin, expected):
        paths = {path for _, path in expected}
        observed = [row for row in self.records[begin:] if row["path"] in paths]
        require(
            [row["path"] for row in observed] == [path for _, path in expected],
            "Bank request sequence differs from the proof contract",
        )
        ids = [row["id"] for row in observed]
        require(all(ids) and len(set(ids)) == len(ids), "Bank request IDs are missing or duplicated")
        return dict(zip((name for name, _ in expected), ids, strict=True)), observed

    def fresh_clock(self):
        result = self.cli("clock", "show")
        require(
            result["mode"] == "BACKFILL" and result["live_started_at"] is None,
            "candidate proof requires a fresh BACKFILL schema",
        )

    def bc(self):
        self.fresh_clock()
        self.cli("seed", "--customers", "2", "--start", "97000000")
        self.cli("seed-terminals")
        accounts = [
            account for record in self.records if record["path"] == ACCOUNTS for account in record["accounts"]
        ]
        sender, receiver = sorted(accounts, key=lambda account: account["account_no"])
        require(
            [sender["account_no"], receiver["account_no"]] == ["99897000000", "99897000001"],
            "B/C seed account IDs differ",
        )
        args = (
            "generator-bc",
            "--run-id",
            self.run_id,
            "--sender-account",
            sender["account_no"],
            "--receiver-account",
            receiver["account_no"],
            "--transfer-amount",
            "50000",
            "--withdraw-amount",
            "10000",
        )
        begin = len(self.records)
        self.cli(*args, fault=TRANSFER)
        original, sent = self.requests(begin, (("original_login_id", LOGIN), ("transfer_id", TRANSFER)))
        require(self.fault["id"] == original["transfer_id"], "discarded transfer ID differs")
        owner = self.truth.query("owner")["owner"]
        require(owner, "B/C interruption did not leave a durable owner")
        begin = len(self.records)
        result = self.cli(*args, "--recover-exited-owner", owner)
        require(self.cli(*args) == result, "completed B/C replay changed the result")
        recovered, replay = self.requests(
            begin,
            (
                ("recovery_login_id", LOGIN),
                ("transfer_id", TRANSFER),
                ("atm_start_id", ATM_START),
                ("withdraw_id", WITHDRAW),
            ),
        )
        require(replay[1] == sent[1], "B/C recovery changed transfer request ID or exact request body")
        fixture_ids = {**original, **recovered}
        require(len(set(fixture_ids.values())) == 5, "B/C proof requires five distinct request IDs")
        return {
            "run_id": self.run_id,
            "sender_account": sender["account_no"],
            "receiver_account": receiver["account_no"],
            "sender_customer": sender["customer_no"],
            "receiver_customer": receiver["customer_no"],
            "sender_opening": sender["opening_balance"],
            "receiver_opening": receiver["opening_balance"],
            "transfer_amount": 50000,
            "withdraw_amount": 10000,
            **fixture_ids,
        }

    def short(self):
        self.fresh_clock()
        cards = self.kind == "cards"
        self.cli("clock", "set", f"{DATE}T{'08:59' if cards else '09:58'}:00+09:00")
        self.cli("seed-card-fixture" if cards else "seed-behavior-fixture")
        begin = len(self.records)
        args = ("generator-" + self.kind, "--run-id", self.run_id, "--date", DATE)
        result = self.cli(*args)
        require(self.cli(*args) == result, "completed fixture replay changed the result")
        requests, observed = self.requests(begin, CARDS if cards else BEHAVIOR)
        fixture = {"run_id": self.run_id, "date": DATE, "requests": requests}
        if cards:
            require(
                result["attempts"] == {"attempted": 10, "completed": 9, "declined": 1, "unresolved": 0},
                "card attempt counts differ",
            )
            require(
                result["instances"] == {"G": 1, "lookalike": 2, "normal": 1}, "card instance counts differ"
            )
            require(
                all(requests[name] == identifier for name, identifier in result["requests"].items()),
                "card summary IDs differ from the observed requests",
            )
            fixture["subjects"] = {
                role: {"account_no": f"9989710000{index}", "customer_no": f"C9710000{index}"}
                for index, role in enumerate(("g", "trip", "online", "normal"))
            }
            fixture["normal_amount"] = observed[-1]["amount"]
        else:
            require(
                result["attempted"] == result["completed"] == len(BEHAVIOR), "behavior attempt counts differ"
            )
            require(
                result["unresolved"] == result["recovery_logins"] == 0,
                "behavior unexpectedly required recovery",
            )
            require(
                result["instances"] == {"E": 1, "F": 1, "lookalike": 4}, "behavior instance counts differ"
            )
            require(requests == result["requests"], "behavior summary IDs differ from the observed requests")
            fixture["recovery_logins"] = 0
        return fixture

    def scenarios(self):
        result = self.cli(
            "run-backfill",
            "--run-id",
            self.run_id,
            "--first",
            "2025-10-18",
            "--days",
            "4",
            "--customers",
            "16",
            "--start",
            "71000000",
            "--no-normal",
            "--workers",
            "4",
            "--annual-quotas",
            '{"A":1,"B":2,"C":2,"D":1}',
        )
        if self.evidence_dir:
            snapshot = self.truth.query("scenarios")
            self.evidence("scenario-truth.json", snapshot)
            self.evidence("scenario-cli.json", result)
            require(snapshot["manifest"]["summary"] == result, "persisted scenario manifest differs from CLI")
            wire = [
                dict(row["wire"], operation=snapshot["requests"][row["id"]])
                for row in self.records
                if row["id"] in snapshot["requests"]
            ]
            require(len(wire) == len(snapshot["operations"]), "scenario wire evidence does not reconcile")
            self.evidence("scenario-wire.json", wire)
            self.record_services()
        return result

    def lifecycle(self):
        self.fresh_clock()
        now = datetime.now(KST)
        midnight = datetime.combine(now.date() + timedelta(days=1), wall_time(), KST)
        if (wait := (midnight - now).total_seconds()) < 240:
            print("Waiting for the next KST date before starting the lifecycle proof", file=sys.stderr)
            time.sleep(wait + 2)
        started = datetime.now(UTC)
        planned = (started.astimezone(KST) + timedelta(seconds=60)).replace(microsecond=0)
        first = planned.date() - timedelta(days=DAYS - 1)
        args = (
            "--run-id",
            self.run_id,
            "--first",
            first.isoformat(),
            "--days",
            str(DAYS),
            "--live-at",
            planned.isoformat(),
            "--live-seconds",
            str(LIVE_SECONDS),
            "--customers",
            str(POPULATION),
            "--start",
            str(STAGE6_START),
            "--annual-quotas",
            json.dumps(ANNUAL),
            "--live-quotas",
            json.dumps(LIVE),
        )
        result = self.cli("run-backfill", *args)
        require(result["status"] == "backfill_ready", "candidate did not finish lifecycle backfill")
        require(
            datetime.now(KST) < planned + timedelta(seconds=LIVE_SECONDS),
            "backfill exhausted the candidate's planned LIVE window",
        )
        self.fresh_clock()

        live_args = ("run-live", *args, "--resume")
        self.cli(*live_args, fault=MODE)
        interrupted = self.truth.query("owner")
        owner, progress = interrupted["owner"], interrupted["progress"]
        require(
            owner
            and progress["backfill_finished"]
            and progress["live_intended"]
            and not progress.get("live_started"),
            "cutover loss did not leave a fenced pre-LIVE checkpoint",
        )
        begin = len(self.records)
        self.cli(*live_args, "--recover-exited-owner", ulid(), rejected=True)
        require(
            self.truth.query("owner") == interrupted
            and all(row["path"] == "/internal/v1/sim/preflight" for row in self.records[begin:]),
            "a wrong exited owner changed the claim, progress or Bank transport",
        )
        anchor = datetime.fromisoformat(self.fault["live_started_at"])
        before_loss = datetime.fromisoformat(self.fault["business_time"])
        require(anchor.utcoffset() == timedelta(hours=9), "Bank LIVE anchor was not expressed in KST")
        time.sleep(max(0, (before_loss + timedelta(seconds=3) - datetime.now(KST)).total_seconds()))
        clock = self.cli("clock", "show")
        require(
            clock["mode"] == "LIVE"
            and datetime.fromisoformat(clock["live_started_at"]) == anchor
            and datetime.fromisoformat(clock["business_time"]) > before_loss + timedelta(seconds=2),
            "Bank failed to retain the original LIVE transition after acknowledgement loss",
        )

        result = self.cli(*live_args, "--recover-exited-owner", owner)
        require(
            result["status"] == "completed" and result["credit"] == {"annual": ANNUAL, "live": LIVE},
            "candidate recovery did not complete the expected lifecycle credits",
        )
        require(
            datetime.fromisoformat(result["progress"]["live_started"]) == anchor
            and datetime.fromisoformat(result["progress"]["live_end"])
            == anchor + timedelta(seconds=LIVE_SECONDS),
            "resumed lifecycle window did not use the committed cutover anchor",
        )
        require(
            [row["id"] for row in self.records if row["path"] == MODE] == [self.fault["id"]],
            "candidate resent the mode switch during recovery",
        )
        repeated = self.cli("clock", "live")
        require(
            repeated["mode"] == "LIVE" and datetime.fromisoformat(repeated["live_started_at"]) == anchor,
            "idempotent mode switch changed the cutover anchor",
        )
        mode_ids = [row["id"] for row in self.records if row["path"] == MODE]
        require(
            len(mode_ids) == len(set(mode_ids)) == 2 and all(mode_ids),
            "lifecycle proof requires two distinct observed mode request IDs",
        )

        snapshot = self.truth.query("lifecycle")
        manifest, operations = snapshot["manifest"], snapshot["operations"]
        journal_ids = {row["request_id"] for row in operations}
        require(
            len(journal_ids) == len(operations) and journal_ids == self.dispatched,
            "durable operation IDs differ from observed dispatches",
        )
        require(
            manifest["completed"] is True and "owner" not in manifest and manifest["summary"] == result,
            "persisted lifecycle manifest differs from the completed CLI result",
        )
        inputs = manifest["inputs"]
        roster = [f"C{STAGE6_START + index:08d}" for index in range(POPULATION)]
        random.Random(inputs["seed"]).shuffle(roster)
        profiles = ("working", "student", "sole_trader", "older")
        finished = datetime.now(UTC)
        counts = collections.Counter(
            f"{row['window']}/{row['episode_kind']}/{row['state']}" for row in operations
        )
        reconciled = {
            "config": inputs["config"],
            "run": {key: value for key, value in inputs["run"].items() if key not in {"first", "live_at"}},
            "seed": inputs["seed"],
            "credit": result["credit"],
            "planned_scenarios": result["planned_scenarios"],
            "status": result["status"],
            "dispatch_count": len(self.dispatched),
            "label_count": snapshot["labelCount"],
            "operation_counts": dict(counts),
            "live_requests_per_second": sum(
                row["window"] == "live" and not row["prior_to_live"] for row in operations
            )
            / LIVE_SECONDS,
            "wall_seconds": (finished - started).total_seconds(),
            "fenced_restart": True,
        }
        self.evidence("lifecycle-manifest.json", manifest)
        self.evidence("lifecycle-reconciliation.json", reconciled)
        if self.evidence_dir:
            self.record_services()
        return {
            "run_id": self.run_id,
            "started_at": started.isoformat(),
            "finished_at": finished.isoformat(),
            "credit": result["credit"],
            "d_carry_in_schedule": result["d_carry_in_schedule"],
            "mode_request_id": mode_ids[0],
            "mode_repeat_request_id": mode_ids[1],
            "dispatch_count": len(self.dispatched),
            "profiles": {customer: profiles[index % len(profiles)] for index, customer in enumerate(roster)},
        }

    def record_services(self):
        services = {}
        for service in ("oracle", "mongo", "bank"):
            container = run([*self.compose, "ps", "-q", service], check=True).stdout.strip()
            require(container and "\n" not in container, f"expected one {service} service container")
            inspected = run(["docker", "inspect", container], check=True).stdout
            info = json.loads(inspected)[0]
            health = info["State"].get("Health", {}).get("Status")
            require(health == "healthy", f"{service} was not healthy after the lifecycle run")
            services[service] = {
                "id": info["Id"],
                "image": info["Image"],
                "health": health,
                "restarts": info["RestartCount"],
                "nano_cpus": info["HostConfig"]["NanoCpus"],
                "memory_limit_bytes": info["HostConfig"]["Memory"],
                "networks": {
                    name: network["NetworkID"]
                    for name, network in info["NetworkSettings"]["Networks"].items()
                },
                "volumes": [mount["Name"] for mount in info["Mounts"] if mount["Type"] == "volume"],
                "ports": info["NetworkSettings"]["Ports"],
            }
            if os.environ.get("SALTATION_CANDIDATE_REQUIRE_LOOPBACK") == "1":
                require(
                    all(
                        binding["HostIp"] == "127.0.0.1"
                        for bindings in (services[service]["ports"] or {}).values()
                        for binding in bindings or []
                    ),
                    f"{service} is published outside loopback",
                )
        self.evidence("services.json", services)


def main(kind, project, *flags):
    os.umask(0o077)
    proof = Proof(kind, project, flags[1:] if flags and flags[0] == "--" else flags)
    with ExitStack() as stack:
        proof.start(stack)
        if kind == "bc":
            fixture = proof.bc()
        elif kind == "scenarios":
            fixture = proof.scenarios()
        elif kind == "lifecycle":
            fixture = proof.lifecycle()
        else:
            fixture = proof.short()
        proof.check()
        proof.evidence("fixture.json", fixture)
        print(json.dumps(fixture))


if __name__ == "__main__":
    try:
        main(*sys.argv[1:])
    except (KeyError, OSError, RuntimeError, TypeError, ValueError, subprocess.SubprocessError) as error:
        print(f"candidate proof failed: {error}", file=sys.stderr)
        sys.exit(1)
