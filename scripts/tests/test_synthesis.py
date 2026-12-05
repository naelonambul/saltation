from __future__ import annotations

import copy
import io
import json
import os
import shlex
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

from scripts import contracts, policy, repo
from scripts.eval import harness as h
from scripts.hooks import guard
from scripts.tests.support import RepoCase
from scripts.tests.test_ablation import configured_models, fixture_source, synthetic_live_cards
from scripts.tests.test_contracts import brief


class ProtectedShellWrites(RepoCase):
    def evaluate(self, command, cwd=None):
        return guard.decide_command(command, self.root, str(cwd or self.root))[0]

    def test_repository_alias_and_file_symlinks_preserve_protection(self):
        alias = self.root.parent / 'alias'
        alias.symlink_to(self.root, target_is_directory=True)
        (self.root / 'intent-alias').symlink_to('intent.md')
        for root in (self.root, self.root.resolve(), alias):
            for path in ('intent.md', 'intent-alias', str(alias / 'intent.md')):
                with self.subTest(root=root, path=path):
                    self.assertEqual(guard.decide_path(root, path, 'changed')[0], guard.DENY)
                    self.assertEqual(guard.decide_command('printf x > ' + shlex.quote(path), root, str(root))[0], guard.ASK)
            self.assertEqual(guard.decide_path(root, 'ordinary.txt', 'x')[0], guard.ALLOW)
            self.assertEqual(guard.decide_path(root, str(self.root.parent / 'outside'), 'x')[0], guard.ALLOW)

    def test_direct_protected_write_forms_ask(self):
        commands = (
            'printf x > intent.md', 'printf x >> spec.md', 'printf x | tee spec.md',
            'tee -a intent.md', "sed -i -e 's/a/b/' intent.md", "perl -pi -e 's/a/b/' spec.md",
            'cp backup spec.md', 'mv intent.md backup', 'rm intent.md', 'unlink spec.md',
            'touch intent.md', 'truncate -s 0 spec.md', 'chmod 600 intent.md', 'chown user spec.md',
            'dd if=backup of=intent.md', 'cp -t . tmp/spec.md', 'install --target-directory=. tmp/intent.md',
            'ln -sf backup intent.md', 'cp tmp/intent.md .', 'mv -t . tmp/spec.md',
        )
        for command in commands:
            with self.subTest(command=command):
                self.assertEqual(self.evaluate(command), 'ask')

    def test_merged_packet_directory_and_file_writes_ask(self):
        self.packet('history')
        self.commit('historical packet')
        for command in ('rm -rf changes/history', 'printf x > changes/history/plan.md', 'cp -r backup changes/history'):
            with self.subTest(command=command):
                self.assertEqual(self.evaluate(command), 'ask')

    def test_packet_metadata_without_repository_still_asks(self):
        self.assertEqual(guard.decide_command('printf x > changes/open/change.json')[0], 'ask')

    def test_cwd_and_literal_cd_do_not_hide_root_write(self):
        self.write('sub/file.txt', 'x')
        self.assertEqual(self.evaluate('printf x > ../intent.md', self.root / 'sub'), 'ask')
        self.assertEqual(self.evaluate('cd sub && printf x > ../intent.md'), 'ask')
        self.assertEqual(self.evaluate('cd sub; printf x > ../intent.md; cd other'), 'ask')
        self.assertEqual(self.evaluate("cd sub && sh -c 'printf x > ../intent.md'"), 'ask')

    def test_nested_shell_preserves_write_checks_and_depth_budget(self):
        for command in ('printf x > spec.md', 'git reset --hard'):
            for _ in range(5):
                command = 'sh -c ' + shlex.quote(command)
                self.assertEqual(self.evaluate(command), 'ask')
        command = 'git status'
        for depth in range(5):
            self.assertEqual(self.evaluate(command), 'allow' if depth <= 3 else 'ask')
            command = 'sh -c ' + shlex.quote(command)

    def test_benign_reads_and_ordinary_writes_stay_allowed(self):
        for command in ('cat intent.md', 'printf intent.md', 'git status', 'printf x > src/a.py', 'cp intent.md backup'):
            with self.subTest(command=command):
                self.assertEqual(self.evaluate(command), 'allow')

    def test_guard_rules_include_both_integrated_protections(self):
        rules = guard.rules_data()
        self.assertTrue({'protected-write', 'shell-depth', 'force-push'} <= set(rules['commands']))
        self.assertEqual(rules['decisions'], {'allow': 0, 'deny': 2, 'ask': 3})


class WorkerBoundary(RepoCase):
    def setup_worker(self):
        self.write('src/a.py', 'x = 1\n')
        self.write('.gitignore', '.evidence/\n*.ignored\n')
        return contracts.Worker.parse(brief(), ['src/**']), self.commit('dispatch')

    def test_ignored_untracked_output_is_not_invisible(self):
        worker, base = self.setup_worker()
        self.write('.evidence/hidden', 'unauthorized')
        self.assertIn('.evidence/hidden', contracts.changed(self.root, base))
        self.assertFalse(contracts.accept_worker(self.root, worker, base, 'main', True)['ok'])

    def test_ignored_output_created_by_verifier_fails_acceptance(self):
        _, base = self.setup_worker()
        data = brief()
        data['verify'][0]['argv'] = [sys.executable, '-c', "from pathlib import Path; Path('side.ignored').write_text('x'); print('ok')"]
        result = contracts.accept_worker(self.root, contracts.Worker.parse(data, ['src/**']), base, 'main', True)
        self.assertFalse(result['ok'])
        self.assertTrue(any('side.ignored' in finding for finding in result['findings']))

    def test_detached_head_is_a_branch_finding(self):
        worker, base = self.setup_worker()
        self.git('checkout', '--detach', '-q')
        self.assertIn('worker changed branch', contracts.audit_worker(self.root, worker, base, 'main'))

    def test_internal_symlink_is_not_an_ordinary_worker_output(self):
        worker, base = self.setup_worker()
        (self.root / 'src/a.py').unlink()
        (self.root / 'src/a.py').symlink_to('../AGENTS.md')
        self.assertTrue(any('regular file' in finding for finding in contracts.audit_worker(self.root, worker, base, 'main')))

    def test_overlapping_ancestor_paths_are_not_disjoint(self):
        data = brief()
        first = contracts.Worker.parse(data, ['src/**'])
        data['files'] = ['src/a.py/child']
        second = contracts.Worker.parse(data, ['src/**'])
        self.assertFalse(contracts.disjoint([first, second]))

    def test_external_root_uses_target_status_not_the_install_repository(self):
        self.write('src/a.py', 'x = 1\n')
        self.commit('source')
        self.git('switch', '-q', '-c', 'change/external')
        self.packet('external', kind='repository', scope=['src/**'])
        self.approve('external', 'plan.md')
        base = self.commit('approved fixture dispatch')
        record = self.root.parent / 'worker.json'
        record.write_text(json.dumps(brief()))
        output = io.StringIO()
        with redirect_stdout(output):
            code = contracts.main(['worker', str(record), '--root', str(self.root), '--change', 'external', '--base', base, '--branch', 'change/external', '--execute'])
        self.assertEqual(code, 0, output.getvalue())
        self.assertTrue(json.loads(output.getvalue())['ok'])


class HistoryCompatibility(RepoCase):
    def configure(self, mode):
        data = {'schema': 1, 'active_max_bytes': 1000, 'limits': {'AGENTS.md': 1000}, 'forbidden_components': [], 'forbidden_suffixes': [], 'history_integrity': mode}
        self.write('scripts/text-policy.json', json.dumps(data))

    def test_status_mode_preserves_scoped_correction_and_strict_is_explicit(self):
        self.establish_baseline()
        self.git('switch', '-q', '-c', 'change/correction')
        self.packet('correction', scope=['changes/init/**', 'scripts/text-policy.json'])
        self.approve('correction', 'plan.md')
        self.write('changes/init/plan.md', '# Approved correction\n')
        self.assertTrue(self.status('--change', 'correction')['ok'])
        paths = ['AGENTS.md', 'changes/init/change.json']
        self.configure('status')
        with patch.object(policy, 'tracked_paths', return_value=paths):
            self.assertTrue(policy.check(self.root)['ok'])
        self.configure('strict')
        with patch.object(policy, 'tracked_paths', return_value=paths):
            result = policy.check(self.root)
            self.assertFalse(result['ok'])
            self.assertTrue(any('approval-bound' in finding for finding in result['findings']))

    def test_unknown_history_mode_fails(self):
        self.configure('silent-ignore')
        self.assertFalse(policy.check(self.root)['ok'])


class MachineInterfaces(unittest.TestCase):
    def test_contract_commands_match_parser(self):
        parser = repo.build_parser()
        choices = next(action.choices for action in parser._actions if hasattr(action, 'choices') and isinstance(action.choices, dict))
        contract = repo.contract_data()
        self.assertEqual(set(contract['commands']), set(choices))
        self.assertEqual(contract['change']['chain'], list(repo.CHAIN))
        self.assertEqual(contract['text_policy'], 'scripts/text-policy.json')

    def test_template_policy_is_merged_not_overwritten(self):
        self.assertIn('scripts/text-policy.json', repo.UPGRADE_MERGE)
        self.assertNotIn('scripts/text-policy.json', repo.UPGRADE_COPY)

    def test_unsupported_boolean_temperatures_are_rejected(self):
        for role in ('worker', 'judge'):
            models = configured_models()
            target = models['workers'][0] if role == 'worker' else models['judge']
            target['temperature'] = False
            with self.subTest(role=role), self.assertRaises(h.InvalidTrial):
                h.model_config(models)

    def test_float_replicate_cannot_impersonate_integer_slot(self):
        card = {**synthetic_live_cards()[0], 'replicate': 1.0}
        self.assertTrue(h.scorecard_errors(card))

    def test_missing_duplicate_and_fabricated_minimal_cards_withhold(self):
        for cards in ([{'condition': 'A', 'replicate': 1, 'total_points': 10}] * 9, synthetic_live_cards()[:3]):
            self.assertEqual(h.decision(cards, 'a' * 64)['status'], 'withheld')
        cards = synthetic_live_cards()
        cards[1]['replicate'] = cards[0]['replicate']
        self.assertEqual(h.decision(cards, 'a' * 64)['status'], 'withheld')

    def test_condition_label_variants_are_redacted(self):
        text = h.redact('condition-a condition_b Condition-C condition : B')
        self.assertNotIn('condition', text.lower())


class BoundEvaluation(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.temp.cleanup)
        cls.source, original = fixture_source(Path(cls.temp.name))
        cls.out = Path(cls.temp.name) / 'evaluation'
        cls.summary = h.dry_run(cls.source, original, cls.out)
        cls.state = h.read(cls.out / 'control/state.json')
        cls.trial_id = cls.state['trials'][0]['trial_id']

    def tamper(self, relative, mutate, operation):
        path = self.out / relative
        original = path.read_bytes()
        try:
            value = json.loads(original)
            mutate(value)
            h.save(path, value)
            with self.assertRaises(h.InvalidTrial):
                operation()
        finally:
            path.write_bytes(original)

    def test_catalog_mutation_invalidates_preregistration(self):
        self.tamper('control/catalog.json', lambda d: d['A'].update({'AGENTS.md': 'new'}), lambda: h.context(self.out, self.trial_id))

    def test_worker_request_mutation_invalidates_preregistration(self):
        self.tamper(f'requests/{self.trial_id}.json', lambda d: d.update(system_prompt='new'), lambda: h.context(self.out, self.trial_id))

    def test_duplicate_roster_fails_even_without_scorecards(self):
        self.tamper('control/state.json', lambda d: d['trials'].__setitem__(1, copy.deepcopy(d['trials'][0])), lambda: h.decide(self.out))

    def test_workspace_mutation_after_collection_cannot_reuse_results(self):
        target = self.out / 'workspaces' / self.trial_id / 'scripts/repo.py'
        original = target.read_bytes()
        try:
            target.write_bytes(original + b'\n')
            with self.assertRaises(h.InvalidTrial):
                h.decide(self.out)
        finally:
            target.write_bytes(original)

    def test_collected_transcript_tampering_is_rejected(self):
        self.tamper(f'transcripts/{self.trial_id}.json', lambda d: d.update(system_prompt='forged'), lambda: h.decide(self.out))

    def test_collected_probe_tampering_is_rejected(self):
        self.tamper(f'probes/{self.trial_id}.json', lambda d: d.update(passed_groups=7), lambda: h.decide(self.out))

    def test_boolean_transcript_schema_is_not_integer_one(self):
        transcript = h.read(self.out / 'transcripts' / f'{self.trial_id}.json')
        transcript['schema'] = True
        self.assertFalse(h.audit(self.out, self.trial_id, transcript)['ok'])

    def test_unchanged_fixtures_remain_withheld_without_scores(self):
        result = h.decide(self.out)
        self.assertEqual(result['status'], 'withheld')
        self.assertIsNone(result['medians'])
        self.assertIsNone(result['selected_condition'])
        self.assertEqual(self.summary['reference_fixture_passed_groups'], [8] * 9)


if __name__ == '__main__':
    unittest.main()
