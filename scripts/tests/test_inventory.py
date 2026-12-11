import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEV = ROOT / "scripts/dev"
NATIVE = {"generator_lifecycle"}
IDS = {"bundle", "correlation"}
ORACLE = set("listeners auth accounts admin transfers payees cards card_payments inbound password_reset deposits loans mydata_tier1 mydata_tier2 outcomes atm driver_parity db_pool backfill generator_scenarios".split())
WEEKLY = {"migrations", "outbox"}
MANUAL = {"driver_bench", "oracle_tune_coverage", "e2e", "generator_bc", "generator_behavior", "generator_cards"}


class Inventory(unittest.TestCase):
    def test_targets(self):
        for folder, expected in [("bank/tests", NATIVE | ORACLE | WEEKLY | MANUAL),
                                 ("bank/crates/saltation-ids/tests", IDS)]:
            self.assertEqual({p.stem for p in (ROOT / folder).glob("*.rs")}, expected)

    def test_native(self):
        script = (DEV / "ci-rust.sh").read_text()
        self.assertIn("rust_check test ;;", script)
        case = script.split("  test)\n")[1].split("    ;;")[0]
        self.assertIn("cargo test --locked -p saltation-ids --tests\n", case)
        for target in NATIVE:
            self.assertIn(f"cargo test --locked --test {target}\n", case)

    def test_oracle(self):
        script = (DEV / "it-oracle.sh").read_text()
        suite = script.split('if [ "$target" = all ] ||')[1].split("  host_load end")[0]
        covered = set()
        for phase in ("backfill-contracts", "live-contracts"):
            covered.update(re.search(rf"time_oracle_phase {phase} cargo_test ([\w ]+)\n", suite)[1].split())
        for target in ("backfill", "generator-scenarios"):
            self.assertIn(f"time_oracle_phase {target} run_target {target}\n", suite)
        self.assertRegex(script, r"backfill\)\s+reset_schema; cargo_test backfill ;;")
        self.assertIn("generator-scenarios) generator_stage6 ;;", script)
        self.assertRegex(script, r'(?s)generator_stage6\(\) \(.*?cargo_test generator_scenarios -- --ignored')
        self.assertLessEqual(ORACLE, covered | {"backfill", "generator_scenarios"})

    def test_weekly(self):
        workflow = (ROOT / ".github/workflows/weekly-qualification.yml").read_text()
        script = (DEV / "it-oracle.sh").read_text()
        invocations = [
            ("admin-migrations", "cargo_test migrations -- --ignored --exact populated_admin_upgrade"),
            ("tune-migrations", "cargo_test migrations -- --ignored --exact tuning::populated_migrations_preserve_data"),
            ("outbox-outage", "outbox_outage"),
        ]
        for command, invocation in invocations:
            self.assertIn(f"      - run: scripts/dev/it-oracle.sh {command}\n", workflow)
            self.assertIn(f"{command}) {invocation} ;;", script)
        outage = re.search(r"(?ms)^outbox_outage\(\) [({](.*?)^[})]", script)[1]
        self.assertIn("OUTBOX_OUTAGE_TEST=1 cargo_test outbox -- --ignored --exact outage_then_full_delivery", outage)
        covered = {cmd.split()[1] for _, cmd in invocations if cmd.startswith("cargo_test ")}
        covered.update(re.findall(r"OUTBOX_OUTAGE_TEST=1 cargo_test (\w+)", outage))
        self.assertEqual(WEEKLY, covered)
