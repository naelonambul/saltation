import io
import json
import unittest
from contextlib import redirect_stderr, redirect_stdout
from decimal import Decimal
from fractions import Fraction
from itertools import combinations
from unittest.mock import patch

from scripts.ops import check_compose_budget as budget


MIB = 1024**2


def rendered_service(profile, cpu, memory):
    return {
        "profiles": [profile],
        "deploy": {"resources": {"limits": {"cpus": cpu, "memory": str(memory)}}},
    }


def rendered_platform_services():
    services = {
        name: rendered_service(profile, cpu, memory * MIB)
        for profile, members in (
            ("local", (
                ("oracle", "0.95", 6144), ("mongo", "0.35", 3072),
                ("bank-core", "0.375", 512), ("bank", "0.375", 512),
                ("web", "0.05", 128), ("alloy", "0.05", 256), ("loki", "0.10", 768),
                ("prometheus", "0.10", 768), ("grafana", "0.10", 256),
            )),
            ("platform", (
                ("iggy", "0.20", 512), ("rustfs", "0.20", 384), ("catalog-pg", "0.15", 256),
                ("lakekeeper", "0.15", 256), ("iggy-connect", "0.20", 384),
                ("lakekeeper-migrate", "0.10", 256),
            )),
            ("tools", (("generator", "0.40", 768), ("loadtest", "0.40", 768))),
            ("pipelines", (("pipelines", "0.40", 1024),)),
            ("ml", (("ml", "0.40", 1024),)),
        )
        for name, cpu, memory in members
    }
    services["lakekeeper-migrate"]["restart"] = "no"
    services["lakekeeper"]["depends_on"] = {
        "lakekeeper-migrate": {"condition": "service_completed_successfully"},
    }
    return services


def container(name, *, id=None, project="saltation", oneoff="False", nano=1_000_000_000,
              quota=0, period=0, memory=MIB, status="running"):
    return budget.Container(id or name, status, project, name, oneoff, nano, quota, period, memory)


class StaticMatrixTests(unittest.TestCase):
    def setUp(self):
        self.services = {
            "oracle": rendered_service("local", "0.95", 6144 * MIB),
            "mongo": rendered_service("local", "0.40", 3072 * MIB),
            "bank-core": rendered_service("local", "0.65", 512 * MIB),
            "bank": rendered_service("local", "0.65", 512 * MIB),
            "web": rendered_service("local", "0.10", 128 * MIB),
            "alloy": rendered_service("local", "0.10", 256 * MIB),
            "loki": rendered_service("local", "0.10", 768 * MIB),
            "prometheus": rendered_service("local", "0.10", 768 * MIB),
            "grafana": rendered_service("local", "0.05", 256 * MIB),
            "generator": rendered_service("tools", "0.50", 768 * MIB),
            "loadtest": rendered_service("tools", "0.75", 768 * MIB),
        }

    def matrix(self):
        return budget.static_matrix({"services": self.services})

    def test_phase_totals_include_external_reservation(self):
        self.assertEqual(self.matrix(), {
            "server": (Decimal("3.25"), 12544 * MIB),
            "generator": (Decimal("3.75"), 13312 * MIB),
            "loadtest": (Decimal("4.00"), 13312 * MIB),
        })

    def test_both_caps_are_inclusive(self):
        exact_memory = 14_000_000_000 - 12544 * MIB
        self.services["loadtest"] = rendered_service("tools", "0.75", exact_memory)
        self.assertEqual(self.matrix()["loadtest"], (Decimal("4"), 14_000_000_000))
        for cpu, memory in (("0.750000001", exact_memory), ("0.75", exact_memory + 1)):
            with self.subTest(cpu=cpu, memory=memory):
                self.services["loadtest"] = rendered_service("tools", cpu, memory)
                with self.assertRaisesRegex(budget.BudgetError, "loadtest exceeds budget"):
                    self.matrix()

    def test_missing_invalid_or_unbounded_limits(self):
        limits = self.services["bank"]["deploy"]["resources"]["limits"]
        for key, values in (("cpus", [None, "NaN", "Infinity", "0", "-1", "abc", "0_1"]),
                            ("memory", [None, "0", "-1", "1.5", "8m"])):
            for value in values:
                with self.subTest(limit=key, value=value):
                    original = limits[key]
                    if value is None:
                        del limits[key]
                    else:
                        limits[key] = value
                    with self.assertRaisesRegex(budget.BudgetError, "bank needs a positive"):
                        self.matrix()
                    limits[key] = original

    def test_rejects_replicas_and_unknown_services(self):
        self.services["web"]["deploy"]["replicas"] = 2
        with self.assertRaisesRegex(budget.BudgetError, "web must run exactly one replica"):
            self.matrix()
        del self.services["web"]["deploy"]["replicas"]
        self.services["extra"] = rendered_service("tools", "0.05", MIB)
        with self.assertRaisesRegex(budget.BudgetError, "unknown: .*extra"):
            self.matrix()

    def test_rejects_tools_enabled_with_the_server_or_other_tool(self):
        self.services["generator"]["profiles"].append("local")
        with self.assertRaisesRegex(budget.BudgetError, "legacy tools profile exclusively"):
            self.matrix()
        self.services["generator"]["profiles"].remove("local")
        self.services["generator"]["depends_on"] = {"loadtest": {}}
        with self.assertRaisesRegex(budget.BudgetError, "must not start a tools service"):
            self.matrix()

    def test_rejects_platform_batch_in_core_model(self):
        for name in ("pipelines", "ml"):
            with self.subTest(service=name):
                self.services[name] = rendered_service(name, "0.40", 1024 * MIB)
                with self.assertRaisesRegex(budget.BudgetError, f"unknown: .*{name}"):
                    self.matrix()
                del self.services[name]


class StaticPlatformMatrixTests(unittest.TestCase):
    def setUp(self):
        self.services = rendered_platform_services()

    def matrix(self):
        return budget.static_platform_matrix({"services": self.services})

    def test_platform_steady_and_migration_overlap_totals(self):
        self.assertEqual(self.matrix(), {
            "platform-server": (Decimal("3.50"), 15_032_385_536),
            "platform-generator": (Decimal("3.90"), 15_837_691_904),
            "platform-loadtest": (Decimal("3.90"), 15_837_691_904),
            "platform-pipelines": (Decimal("3.90"), 16_106_127_360),
            "platform-ml": (Decimal("3.90"), 16_106_127_360),
            "platform-migrate-generator": (Decimal("4.00"), 16_106_127_360),
            "platform-migrate-loadtest": (Decimal("4.00"), 16_106_127_360),
            "platform-migrate-pipelines": (Decimal("4.00"), 16_374_562_816),
            "platform-migrate-ml": (Decimal("4.00"), 16_374_562_816),
        })

    def test_migration_overlap_enforces_both_caps(self):
        limits = self.services["lakekeeper-migrate"]["deploy"]["resources"]["limits"]
        exact_memory = 16_500_000_000 - 16_106_127_360
        limits["memory"] = str(exact_memory)
        self.assertEqual(self.matrix()["platform-migrate-pipelines"], (Decimal("4"), 16_500_000_000))
        for cpu, memory, service in (
            ("0.100000001", exact_memory, "generator"),
            ("0.10", exact_memory + 1, "pipelines"),
        ):
            with self.subTest(cpu=cpu, memory=memory):
                limits.update(cpus=cpu, memory=str(memory))
                with self.assertRaisesRegex(budget.BudgetError, f"platform-migrate-{service} exceeds budget"):
                    self.matrix()

    def test_batches_require_separate_profiles_and_cannot_be_dependencies(self):
        for name in ("pipelines", "ml"):
            with self.subTest(service=name):
                service = self.services[name]
                service["profiles"].append("platform")
                with self.assertRaisesRegex(budget.BudgetError, f"{name} must use the {name} profile exclusively"):
                    self.matrix()
                service["profiles"].pop()
                self.services["iggy"]["depends_on"] = {name: {}}
                with self.assertRaisesRegex(budget.BudgetError, "iggy must not start an on-demand service"):
                    self.matrix()
                del self.services["iggy"]["depends_on"]

    def test_validates_all_platform_members_and_init_settings(self):
        for name in ("iggy", "rustfs", "catalog-pg", "lakekeeper", "iggy-connect", "lakekeeper-migrate"):
            with self.subTest(service=name):
                service = self.services.pop(name)
                with self.assertRaisesRegex(budget.BudgetError, f"missing: .*{name}"):
                    self.matrix()
                self.services[name] = service
                service["profiles"] = ["local"]
                with self.assertRaisesRegex(budget.BudgetError, f"{name} must use the platform profile exclusively"):
                    self.matrix()
                service["profiles"] = ["platform"]
        migration = self.services["lakekeeper-migrate"]
        migration["restart"] = "always"
        with self.assertRaisesRegex(budget.BudgetError, "lakekeeper-migrate must set restart to 'no'"):
            self.matrix()
        migration["restart"] = "no"
        migration["deploy"]["resources"]["limits"]["cpus"] = "0"
        with self.assertRaisesRegex(budget.BudgetError, "lakekeeper-migrate needs a positive CPU limit"):
            self.matrix()

    def test_lakekeeper_requires_successful_migration(self):
        for dependencies in (
            {},
            ["lakekeeper-migrate"],
            {"lakekeeper-migrate": {"condition": "service_started"}},
            {"lakekeeper-migrate": {"condition": "service_completed_successfully", "required": False}},
        ):
            with self.subTest(dependencies=dependencies):
                self.services["lakekeeper"]["depends_on"] = dependencies
                with self.assertRaisesRegex(budget.BudgetError, "lakekeeper must depend on lakekeeper-migrate"):
                    self.matrix()


class RuntimePhaseTests(unittest.TestCase):
    def phase(self, members, connectors=()):
        return budget.runtime_phase("saltation", members, connectors)

    def test_uses_actual_external_limits_and_accepts_exact_caps(self):
        bank = container("bank", nano=3_850_000_000, memory=14_000_000_000 - 128 * MIB)
        connector = container("edge", project="", nano=0, quota=15_000, memory=128 * MIB)
        self.assertEqual(self.phase([bank], [connector]), ("server (partial inventory)", (4, 14_000_000_000)))
        for change in ({"cpu_quota": 15_001}, {"memory": connector.memory + 1}):
            with self.subTest(change=change):
                with self.assertRaisesRegex(budget.BudgetError, r"server \(partial inventory\) exceeds budget"):
                    self.phase([bank], [connector._replace(**change)])

    def test_preserves_exact_quota_period_ratios(self):
        members = [
            container("bank", nano=0, quota=10_000, period=30_000),
            container("web", nano=0, quota=20_000, period=30_000),
            container("oracle", nano=3_000_000_000),
        ]
        self.assertEqual(self.phase(members), ("server (partial inventory)", (Fraction(4), 3 * MIB)))

    def test_rejects_missing_cpu_or_memory(self):
        for member in (container("oracle", nano=0), container("oracle", nano=0, quota=-1),
                       container("oracle", nano=0, period=100_000), container("oracle", memory=0)):
            with self.subTest(member=member):
                with self.assertRaisesRegex(budget.BudgetError, "oracle needs a positive Docker"):
                    self.phase([member])
        connector = container("edge", project="", nano=0)
        with self.assertRaisesRegex(budget.BudgetError, "external connector .* positive Docker"):
            self.phase([container("oracle")], [connector])

    def test_allows_one_tool_and_rejects_concurrent_or_duplicate_tools(self):
        generator = container("generator", oneoff="True")
        loadtest = container("loadtest", oneoff="True")
        bank = container("bank")
        self.assertEqual(self.phase([bank, generator])[0], "generator (partial inventory)")
        self.assertEqual(self.phase([bank, loadtest])[0], "loadtest (partial inventory)")
        with self.assertRaisesRegex(budget.BudgetError, "active concurrently"):
            self.phase([bank, generator, loadtest])
        with self.assertRaisesRegex(budget.BudgetError, "duplicate active containers for generator"):
            self.phase([bank, generator, generator._replace(id="generator-2")])
        with self.assertRaisesRegex(budget.BudgetError, "must be a Compose one-off"):
            self.phase([bank, loadtest._replace(oneoff="False")])

    def test_rejects_every_pair_of_on_demand_jobs(self):
        for first, second in combinations(("generator", "loadtest", "pipelines", "ml"), 2):
            with self.subTest(first=first, second=second):
                with self.assertRaisesRegex(budget.BudgetError, "active concurrently"):
                    self.phase([container(first, oneoff="True"), container(second, oneoff="True")])

    def test_active_batches_are_platform_one_offs(self):
        for name in ("pipelines", "ml"):
            with self.subTest(service=name):
                batch = container(name, oneoff="True")
                self.assertEqual(self.phase([batch])[0], f"platform-{name} (partial inventory)")
                with self.assertRaisesRegex(budget.BudgetError, f"{name} must be a Compose one-off"):
                    self.phase([batch._replace(oneoff="False")])

    def test_rejects_replicas_and_unknown_project_members(self):
        with self.assertRaisesRegex(budget.BudgetError, "duplicate active containers for oracle"):
            self.phase([container("oracle"), container("oracle", id="replica", status="paused")])
        with self.assertRaisesRegex(budget.BudgetError, "unknown active project member"):
            self.phase([container("unbudgeted")])

    def test_rejects_inactive_and_duplicate_external_connectors(self):
        bank = container("bank")
        connector = container("edge", project="")
        with self.assertRaisesRegex(budget.BudgetError, "external connector is inactive"):
            self.phase([bank], [connector._replace(status="exited")])
        with self.assertRaisesRegex(budget.BudgetError, "duplicate container in Docker inventory"):
            self.phase([bank], [connector, connector])

    def test_runtime_platform_inventory_uses_explicit_driver_compose_selection(self):
        services = rendered_platform_services()
        members = []
        for name, service in services.items():
            if name not in budget.ON_DEMAND:
                limits = service["deploy"]["resources"]["limits"]
                members.append(container(name, nano=int(Decimal(limits["cpus"]) * 10**9),
                                         memory=int(limits["memory"])))
        edge = container("edge", project="", nano=150_000_000, memory=128 * MIB)
        core_rendered = {"services": {"loadtest": rendered_service("tools", "0.65", 768 * MIB)}}
        with patch.object(budget, "render_compose", return_value=core_rendered) as core_mock:
            with self.assertRaisesRegex(budget.BudgetError, "platform-loadtest exceeds budget"):
                budget.runtime_phase("saltation", members, [edge], planned_tool="loadtest")
        core_mock.assert_called_once_with(include_platform=False)

        overlay_rendered = {"services": services}
        with patch.object(budget, "render_compose", return_value=overlay_rendered) as overlay_mock:
            phase, total = budget.runtime_phase(
                "saltation", members, [edge], planned_tool="loadtest", plan_platform=True
            )
        overlay_mock.assert_called_once_with(include_platform=True)
        self.assertEqual(phase, "platform-loadtest")
        self.assertEqual(total, (Fraction(4), 16_106_127_360))

    def test_batch_preflight_uses_platform_and_requires_running_dependencies(self):
        members = [
            container(name, nano=100_000_000)
            for name in (*budget.SERVER, "catalog-pg", "lakekeeper", "rustfs")
        ]
        rendered = {"services": rendered_platform_services()}
        for name in ("pipelines", "ml"):
            with self.subTest(service=name):
                with self.assertRaisesRegex(budget.BudgetError, "requires --platform"):
                    budget.runtime_phase("saltation", members, [], planned_tool=name)
                with self.assertRaisesRegex(budget.BudgetError, "needs running platform dependencies: rustfs"):
                    budget.runtime_phase("saltation", members[:-1], [], planned_tool=name, plan_platform=True)
                with patch.object(budget, "render_compose", return_value=rendered) as render:
                    self.assertEqual(
                        budget.runtime_phase("saltation", members, [], planned_tool=name, plan_platform=True),
                        (f"platform-{name}", (Fraction(8, 5), 1036 * MIB)),
                    )
                render.assert_called_once_with(include_platform=True)
                with self.assertRaisesRegex(budget.BudgetError, "already active"):
                    budget.runtime_phase(
                        "saltation", [*members, container("generator", oneoff="True")], [],
                        planned_tool=name, plan_platform=True,
                    )

    def test_runtime_migration_alone_uses_platform_budget_and_requires_regular_service(self):
        migration = container("lakekeeper-migrate", nano=100_000_000, memory=256 * MIB)
        oracle = container("oracle", memory=14_000_000_000 - MIB)
        self.assertEqual(
            self.phase([oracle, migration]),
            ("platform-server (partial inventory)", (Fraction(11, 10), 14_000_000_000 + 255 * MIB)),
        )
        with self.assertRaisesRegex(budget.BudgetError, "lakekeeper-migrate must be a regular Compose service"):
            self.phase([migration._replace(oneoff="true")])


class RuntimeCliTests(unittest.TestCase):
    def test_inventory_declaration_and_inputs_are_validated(self):
        invalid = [
            ["runtime"],
            ["runtime", "--security", "--no-external-connectors"],
            ["runtime", "--platform", "--security", "--no-external-connectors"],
            ["runtime", "--no-external-connectors", "--external-connector", "edge"],
            ["runtime", "--external-connector=--bad"],
            ["runtime", "--external-connector", "edge", "--external-connector", "edge"],
            ["runtime", "--no-external-connectors", "--project", ""],
        ]
        for argv in invalid:
            with self.subTest(argv=argv), redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit) as error:
                    budget.main(argv)
                self.assertEqual(error.exception.code, 2)

    def test_runtime_lists_project_and_inspects_selected_fields_and_connectors(self):
        members = [container(name, project="oci", nano=400_000_000) for name in sorted(budget.SERVER)]
        edge = container("", project="", id="edge", nano=150_000_000, memory=128 * MIB)
        rows = "\n".join(json.dumps({"id": member.id, "project": "oci"}) for member in members)
        info = '{"OSType":"linux","CpuCfsQuota":true,"MemoryLimit":true}'
        inspection = "\n".join(map(json.dumps, [*members, edge]))
        with patch.object(budget, "docker_output", side_effect=[rows, info, inspection]) as docker:
            with redirect_stdout(io.StringIO()) as output:
                result = budget.main(["runtime", "--project", "oci", "--external-connector", "edge"])
        self.assertEqual(result, 0)
        self.assertIn("server: 15/4 vCPU, 143654912 bytes", output.getvalue())
        self.assertIn('Label "com.docker.compose.project"', docker.call_args_list[0].args[-1])
        inspect_args = docker.call_args_list[2].args
        self.assertEqual(inspect_args[-(len(members) + 2):], ("--", *(m.id for m in members), "edge"))
        for field in (".ID", ".HostConfig.NanoCPUs", ".HostConfig.CPUQuota",
                      ".HostConfig.CPUPeriod", ".HostConfig.Memory"):
            self.assertIn("{{json " + field + "}}", inspect_args[4])
        self.assertNotIn(".Config.Env", inspect_args[4])


    def test_preflight_accounts_for_actual_connector_and_proposed_load(self):
        members = [container(name, nano=390_000_000) for name in budget.SERVER]
        edge = container("edge", project="", nano=200_000_000)
        rendered = {"services": {"loadtest": rendered_service("tools", "0.75", MIB)}}
        with patch.object(budget, "render_compose", return_value=rendered):
            with self.assertRaisesRegex(budget.BudgetError, "exceeds budget"):
                budget.runtime_phase("saltation", members, [edge], planned_tool="loadtest")
            with self.assertRaisesRegex(budget.BudgetError, "already active"):
                budget.runtime_phase(
                    "saltation", [*members, container("generator", oneoff="true")], [edge],
                    planned_tool="loadtest",
                )


class ClassicMatrixTests(unittest.TestCase):
    def test_rendered_ml_budgets(self):
        for security, phase, cpu, memory in (
            (False, "classic-ml", "3.24", 15_149_826_048),
            (True, "classic-security-ml", "3.44", 15_418_261_504),
        ):
            with self.subTest(phase=phase):
                model = budget.render_compose(classic=True, security=security)
                phases = budget.static_classic_matrix(model, security=security)
                self.assertEqual(phases[phase], budget.Limits(Decimal(cpu), memory))

    def test_ml_profile_and_dependencies(self):
        model = budget.render_compose(classic=True)
        budget.static_classic_matrix(model)
        for name, field, value in (
            ("ml", "profiles", ["tools"]),
            ("ml", "profiles", ["ml", "local"]),
            ("ml", "depends_on", {"namenode": {}}),
            ("bank", "depends_on", {"ml": {}}),
        ):
            with self.subTest(name=name, field=field, value=value):
                with patch.dict(model["services"][name], {field: value}):
                    with self.assertRaises(budget.BudgetError):
                        budget.static_classic_matrix(model)

    def test_active_and_planned_ml_include_actual_connector(self):
        edge = container("edge", project="", nano=230_000_000)
        model = {"services": {"ml": rendered_service("ml", "0.40", 1024 * MIB)}}
        for security, phase in ((False, "classic-ml"), (True, "classic-security-ml")):
            members = [container(name, nano=100_000_000) for name in budget.CLASSIC_BASE]
            if security:
                members.append(container("snort", nano=100_000_000))
            ml = container("ml", oneoff="true", nano=400_000_000, memory=1024 * MIB)
            expected = budget.Limits(Fraction(len(members), 10) + Fraction(63, 100),
                                     (len(members) + 1025) * MIB)
            with self.subTest(phase=phase):
                self.assertEqual(budget.runtime_classic_phase("saltation", members + [ml], [edge],
                                                              security=security), (phase, expected))
                args = ["runtime", "--classic", "--plan-driver", "ml", "--external-connector", "edge"]
                if security:
                    args.append("--security")
                with patch.object(budget, "runtime_inventory", return_value=(members, [edge])), \
                        patch.object(budget, "render_compose", return_value=model) as render, \
                        redirect_stdout(io.StringIO()) as output:
                    self.assertEqual(budget.main(args), 0)
                render.assert_called_once_with(classic=True, security=security)
                self.assertIn(f"{phase}: {expected.cpu} vCPU", output.getvalue())

    def test_ml_rejects_incompatible_runtime_inventory(self):
        members = [container(name, nano=100_000_000) for name in budget.CLASSIC_BASE]
        ml = container("ml", oneoff="true", nano=400_000_000)
        for name in ("ml", "bronze", "generator", "loadtest", *budget.CLASSIC_STORAGE):
            extra = container(name, id="other", nano=100_000_000,
                              oneoff="false" if name in budget.CLASSIC_STORAGE else "true")
            with self.subTest(name=name), self.assertRaises(budget.BudgetError):
                budget.runtime_classic_phase("saltation", members + [ml, extra], [])
        with self.assertRaises(budget.BudgetError):
            budget.runtime_classic_phase("saltation", members + [ml._replace(oneoff="false")], [])
        with self.assertRaises(budget.BudgetError):
            budget.runtime_classic_phase("saltation", members + [ml], [], security=True)
        with self.assertRaises(budget.BudgetError):
            budget.runtime_classic_phase("saltation", members + [ml], [], planned_tool="ml")

    def test_ml_rejects_one_unit_above_either_cap(self):
        members = [container(name, nano=100_000_000) for name in budget.CLASSIC_BASE]
        cpu_room = 3_900_000_000 - 100_000_000 * len(members)
        memory_room = 22_000_000_000 - MIB * len(members)
        for nano, memory in ((cpu_room + 1, MIB), (400_000_000, memory_room + 1)):
            ml = container("ml", oneoff="true", nano=nano, memory=memory)
            with self.subTest(nano=nano, memory=memory), self.assertRaisesRegex(budget.BudgetError, "exceeds"):
                budget.runtime_classic_phase("saltation", members + [ml], [])

    def test_load_drivers_and_bronze_use_separate_phases(self):
        members = [container(name, nano=100_000_000) for name in budget.CLASSIC_BASE]
        edge = container("edge", project="", nano=150_000_000)
        storage = [container(name, nano=100_000_000) for name in budget.CLASSIC_STORAGE]
        bronze = container("bronze", nano=100_000_000, oneoff="true")
        generator = container("generator", nano=100_000_000, oneoff="true")
        phase, _ = budget.runtime_classic_phase("saltation", members + storage + [bronze], [edge])
        self.assertEqual(phase, "classic-bronze")
        phase, _ = budget.runtime_classic_phase("saltation", members + [generator], [edge])
        self.assertEqual(phase, "classic-generator")
        with self.assertRaisesRegex(budget.BudgetError, "do not match"):
            budget.runtime_classic_phase("saltation", members + storage + [generator], [edge])

    def test_security_runtime_requires_exact_inventory(self):
        members = [container(name, nano=100_000_000) for name in budget.CLASSIC_BASE]
        sensor = container("snort", nano=250_000_000)
        with self.assertRaisesRegex(budget.BudgetError, "do not match"):
            budget.runtime_classic_phase("saltation", members, [], security=True)
        with self.assertRaisesRegex(budget.BudgetError, "unknown"):
            budget.runtime_classic_phase("saltation", members + [sensor], [])
        with self.assertRaisesRegex(budget.BudgetError, "wrong Compose service type"):
            budget.runtime_classic_phase("saltation", members + [sensor._replace(oneoff="true")], [], security=True)

        edge = container("edge", project="", nano=150_000_000)
        model = {"services": {"generator": rendered_service("tools", "0.30", MIB)}}
        with patch.object(budget, "runtime_inventory", return_value=(members + [sensor], [edge])), \
                patch.object(budget, "render_compose", return_value=model) as render, redirect_stdout(io.StringIO()) as output:
            result = budget.main(["runtime", "--classic", "--security", "--external-connector", "edge",
                                  "--plan-driver", "generator"])
        self.assertEqual(result, 0)
        render.assert_called_once_with(classic=True, security=True)
        self.assertIn("classic-security-generator: 17/10 vCPU", output.getvalue())

    def test_static_classic_limits_include_connector_and_host_headroom(self):
        services = {
            name: rendered_service(
                "tools" if name in budget.TOOLS else "bronze" if name in (*budget.CLASSIC_STORAGE, "bronze") else "local",
                "0.20", MIB,
            )
            for name in budget.CLASSIC_SERVICES
        }
        services["ml"] = rendered_service("ml", "0.40", 1024 * MIB)
        for name in ("bank-core", "bank"):
            services[name] = rendered_service("local", "0.55", 512 * MIB)
        phases = budget.static_classic_matrix({"services": services})
        self.assertEqual(phases["classic-bronze"].cpu, Decimal("3.85"))
        secure = {**services, "snort": rendered_service("local", "0.05", MIB)}
        secure_phases = budget.static_classic_matrix({"services": secure}, security=True)
        for phase, limits in phases.items():
            self.assertEqual(secure_phases[phase.replace("classic-", "classic-security-")],
                             budget.Limits(limits.cpu + Decimal("0.05"), limits.memory + MIB))
        secure["snort"]["deploy"]["resources"]["limits"]["cpus"] = "0.051"
        with self.assertRaisesRegex(budget.BudgetError, "classic-security-bronze exceeds budget"):
            budget.static_classic_matrix({"services": secure}, security=True)
        services["bronze"]["deploy"]["resources"]["limits"]["cpus"] = "0.51"
        with self.assertRaisesRegex(budget.BudgetError, "classic-bronze exceeds budget"):
            budget.static_classic_matrix({"services": services})


if __name__ == "__main__":
    unittest.main()
