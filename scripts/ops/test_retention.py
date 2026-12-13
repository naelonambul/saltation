import json
import re
import unittest
from datetime import UTC, datetime
from pathlib import Path
from unittest.mock import Mock, patch

from scripts.ops.retention import (
    BUDGET_BYTES,
    build_parser,
    check_applogs_in_container,
    compute_bank_logs_cutoff,
    evaluate_app_log_files,
    evaluate_disk_budget,
    parse_docker_size,
)

ROOT = Path(__file__).resolve().parents[2]


def _parse_alert_expressions(text: str) -> dict[str, str]:
    alerts: dict[str, str] = {}
    current: str | None = None
    for line in text.splitlines():
        m_alert = re.match(r"^\s*-\s*alert:\s*(\S+)\s*$", line)
        if m_alert:
            current = m_alert.group(1)
            continue
        m_expr = re.match(r"^\s*expr:\s*(.+?)\s*$", line)
        if m_expr and current is not None:
            alerts[current] = m_expr.group(1)
    return alerts


class RetentionTests(unittest.TestCase):
    def test_cutoff_iso_utc_calendar_months(self) -> None:
        now = datetime(2026, 11, 21, 12, 0, 0, tzinfo=UTC)
        self.assertEqual(compute_bank_logs_cutoff(now), "2025-05-21T12:00:00.000Z")
        non_leap = datetime(2026, 8, 31, 0, 0, 0, tzinfo=UTC)
        self.assertEqual(compute_bank_logs_cutoff(non_leap), "2025-02-28T00:00:00.000Z")
        leap = datetime(2025, 8, 31, 0, 0, 0, tzinfo=UTC)
        self.assertEqual(compute_bank_logs_cutoff(leap), "2024-02-29T00:00:00.000Z")

    def test_parse_docker_size(self) -> None:
        self.assertEqual(parse_docker_size("0B"), 0)
        self.assertEqual(parse_docker_size("500kB"), 500_000)
        self.assertEqual(parse_docker_size("2.5GB"), 2_500_000_000)

    def test_disk_budget_decimal_gb_and_80_percent_alert(self) -> None:
        self.assertEqual(BUDGET_BYTES, 70_000_000_000)
        ok = evaluate_disk_budget({"saltation_oradata": parse_docker_size("55.9GB")})
        self.assertFalse(ok.alert)
        warn = evaluate_disk_budget({"saltation_oradata": parse_docker_size("56GB")})
        self.assertTrue(warn.alert)

    def test_app_log_excess_files(self) -> None:
        files = [f"app.2026-11-{d:02d}.log" for d in range(1, 10)] + ["other.txt"]
        self.assertEqual(evaluate_app_log_files(files), ["app.2026-11-01.log", "app.2026-11-02.log"])
        self.assertEqual(evaluate_app_log_files(files[:7]), [])

    def test_applogs_helper(self) -> None:
        root = "/var/log/saltation"
        mounts = [{"Destination": root, "Type": "volume", "Name": "custom_applogs", "RW": True}]
        daily = "\n".join(f"app.2026-11-{day:02d}.log" for day in range(1, 9))
        expected = [f"{path}/app.2026-11-01.log" for path in (root, f"{root}/core")]
        for apply in (False, True):
            with self.subTest(apply=apply), patch("scripts.ops.retention.subprocess.run") as run:
                run.side_effect = [Mock(stdout=json.dumps(mounts))] + (
                    [Mock(stdout=daily), None] if apply else [Mock(stdout=daily)]
                ) * 2
                self.assertEqual(check_applogs_in_container("custom-bank", apply=apply), expected)
                inspect, *commands = [call.args[0] for call in run.call_args_list]
                self.assertEqual(inspect[-1], "custom-bank")
                for cmd in commands:
                    self.assertEqual(cmd[:3], ["docker", "run", "--rm"])
                    self.assertIn(f"custom_applogs:{root}:{'rw' if apply else 'ro'}", cmd)
                    self.assertIn("debian:trixie-slim", cmd)
                deletes = [cmd[-3:] for cmd in commands if "rm" in cmd]
                self.assertEqual(deletes, [["rm", "-f", path] for path in expected] if apply else [])

    @patch("scripts.ops.retention.subprocess.run")
    def test_missing_applogs_volume_stops_before_cleanup(self, run: Mock) -> None:
        run.return_value.stdout = "[]"
        with self.assertRaisesRegex(ValueError, "no named volume"):
            check_applogs_in_container("custom-bank", apply=True)
        run.assert_called_once()

    @patch("scripts.ops.retention.subprocess.run")
    def test_read_only_applogs_volume_refuses_apply(self, run: Mock) -> None:
        run.return_value.stdout = json.dumps([
            {"Destination": "/var/log/saltation", "Type": "volume", "Name": "logs", "RW": False},
        ])
        with self.assertRaisesRegex(ValueError, "read-only"):
            check_applogs_in_container("custom-bank", apply=True)
        run.assert_called_once()

    def test_cli_check_only_and_apply_flags(self) -> None:
        parser = build_parser()
        default_args = parser.parse_args([])
        self.assertFalse(default_args.apply)
        check_only_args = parser.parse_args(["--check-only"])
        self.assertFalse(check_only_args.apply)
        self.assertTrue(check_only_args.check_only)
        apply_args = parser.parse_args(["--apply"])
        self.assertTrue(apply_args.apply)
        with self.assertRaises(SystemExit):
            parser.parse_args(["--apply", "--check-only"])


class ObservabilityConfigTests(unittest.TestCase):
    def test_security_alert_dashboard_provisioning(self) -> None:
        grafana = ROOT / "infra/observability/grafana"
        compose = (ROOT / "infra/compose/compose.yml").read_text(encoding="utf-8")
        service = re.search(r"(?ms)^  grafana:\n(.*?)(?=^  \S|^\S|\Z)", compose)
        self.assertIsNotNone(service)
        for directory, destination in (
            ("provisioning", "/etc/grafana/provisioning"),
            ("dashboards", "/var/lib/grafana/dashboards"),
        ):
            self.assertIn(f"- ../observability/grafana/{directory}:{destination}:ro", service[1])
        provider = (grafana / "provisioning/dashboards/dashboards.yaml").read_text(encoding="utf-8")
        self.assertRegex(provider, r"(?m)^\s*path: /var/lib/grafana/dashboards$")
        bank = json.loads((grafana / "dashboards/bank.json").read_text(encoding="utf-8"))
        security = json.loads((grafana / "dashboards/security.json").read_text(encoding="utf-8"))
        self.assertTrue(security["uid"])
        self.assertNotEqual(bank["uid"], security["uid"])
        self.assertRegex(security["refresh"], r"^[1-9]\d*[smh]$")
        self.assertTrue(any(
            panel["type"] == "logs"
            and panel["datasource"]["uid"] == "loki"
            and any(target["expr"] == '{job="snort",log_type="alert"}' for target in panel["targets"])
            for panel in security["panels"]
        ))

    def test_grafana_dashboard_has_required_n12_panels(self) -> None:
        dash = json.loads((ROOT / "infra/observability/grafana/dashboards/bank.json").read_text(encoding="utf-8"))
        titles = {p["title"] for p in dash["panels"]}
        for required in (
            "Transfer latency p50 / p95 / p99 (N-1)",
            "Outbox backlog (F-36a)",
            "Row-lock wait p95 (ledger.lock_accounts, N-1)",
            "Outbox oldest event age (F-36a)",
            "Daily-close mismatches (N-5)",
            "5xx error rate (%)",
            "app.log",
        ):
            self.assertIn(required, titles)

    def test_prometheus_and_loki_retention_and_alerts(self) -> None:
        prom = (ROOT / "infra/observability/prometheus/prometheus.yml").read_text(encoding="utf-8")
        alerts_text = (ROOT / "infra/observability/prometheus/alerts.yml").read_text(encoding="utf-8")
        loki = (ROOT / "infra/observability/loki/loki.yaml").read_text(encoding="utf-8")
        self.assertIn("alerts.yml", prom)
        self.assertIn("retention_period: 336h", loki)

        exprs = _parse_alert_expressions(alerts_text)
        self.assertEqual(exprs.get("SaltationOutboxBacklogHigh"), "bank_outbox_undelivered > 10000")
        self.assertEqual(exprs.get("SaltationOutboxBacklogCritical"), "bank_outbox_undelivered >= 50000")
        self.assertEqual(exprs.get("SaltationOutboxOldestAgeHigh"), "bank_outbox_oldest_age_seconds > 30")
        self.assertEqual(exprs.get("SaltationDailyCloseMismatch"), "bank_daily_close_mismatches > 0")
        self.assertIn("> 0.3", exprs.get("SaltationTransferLatencyHigh", ""))
        self.assertEqual(
            exprs.get("SaltationBankMemoryHigh"),
            "bank_process_resident_memory_bytes > 805306368",
        )

    def test_pending_product_operation_warning_at_five_minutes(self) -> None:
        text = (ROOT / "infra/observability/prometheus/alerts.yml").read_text()
        self.assertEqual(
            _parse_alert_expressions(text)["SaltationProductOperationPendingAgeHigh"],
            "bank_product_operations_pending_max_age_seconds >= 300",
        )
        block = text.split("- alert: SaltationProductOperationPendingAgeHigh", 1)[1].split("- alert:", 1)[0]
        self.assertRegex(block, r"for:\s*0m")
        self.assertRegex(block, r"severity:\s*warning")

    def test_memory_warning_is_below_bank_compose_limit(self) -> None:
        alerts = _parse_alert_expressions(
            (ROOT / "infra/observability/prometheus/alerts.yml").read_text()
        )
        expression = re.fullmatch(
            r"bank_process_resident_memory_bytes > ([0-9]+)",
            alerts["SaltationBankMemoryHigh"],
        )
        self.assertIsNotNone(expression)
        threshold = int(expression.group(1))
        self.assertGreater(threshold, 0)
        compose = (ROOT / "infra/compose/compose.yml").read_text()
        block = re.search(
            r"(?ms)^  bank:\n(.*?)(?=^  [a-zA-Z0-9_-]+:|\Z)",
            compose,
        )
        self.assertIsNotNone(block)
        memory = re.search(
            r"limits:\s*\{[^}]*memory:\s*([0-9]+)([kmg])\s*\}",
            block.group(1),
        )
        self.assertIsNotNone(memory)
        limit = int(memory.group(1)) * 1024 ** ("kmg".index(memory.group(2)) + 1)
        self.assertLess(threshold, limit)

    def test_bank_telemetry_job(self) -> None:
        prom = (ROOT / "infra/observability/prometheus/prometheus.yml").read_text(encoding="utf-8")
        alloy = (ROOT / "infra/observability/alloy/config.alloy").read_text(encoding="utf-8")
        dash = json.loads((ROOT / "infra/observability/grafana/dashboards/bank.json").read_text(encoding="utf-8"))
        self.assertIn("job_name: bank\n", prom)
        self.assertIn('targets: ["bank:9100"]', prom)
        self.assertIn('"/var/log/saltation/app*.log", "job" = "bank"', alloy)
        log_panel = next(p for p in dash["panels"] if p["title"] == "app.log")
        self.assertEqual(log_panel["targets"][0]["expr"], '{job="bank"}')


if __name__ == "__main__":
    unittest.main()
