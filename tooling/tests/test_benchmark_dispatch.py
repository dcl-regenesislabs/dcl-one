"""The hosted Bevy gate authorizes one PR revision and sends the private workflow its inputs."""

import copy
import importlib.util
import io
import json
import os
from contextlib import redirect_stdout
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
from urllib.error import HTTPError, URLError
from urllib.request import OpenerDirector


ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / 'tooling' / 'benchmark-dispatch.py'
WORKFLOW = ROOT / '.github' / 'workflows' / 'bevy-explorer-benchmark-dispatch.yml'
REPO = 'decentraland/dcl-one'
HEAD = '1' * 40
MERGE = '2' * 40
CI = '.github/workflows/bevy-explorer-ci.yml'
RUN = f'https://api.github.com/repos/{REPO}/actions/runs/50'
ARTIFACTS = f'{RUN}/artifacts?per_page=100'
PR = f'https://api.github.com/repos/{REPO}/pulls/7'
DESTINATION = ('https://api.github.com/repos/decentraland/performance-testing/actions/workflows/'
               'bevy-explorer-benchmark.yml/dispatches')


class DispatchTest(unittest.TestCase):
    def setUp(self):
        self.assertTrue(SCRIPT.is_file(), 'The benchmark dispatch helper is missing')
        spec = importlib.util.spec_from_file_location('benchmark_dispatch', SCRIPT)
        self.dispatch = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.dispatch)

        repo = {'id': 42, 'full_name': REPO}
        self.run = {'id': 50, 'run_attempt': 1, 'event': 'pull_request', 'status': 'completed',
                    'path': CI, 'conclusion': 'success', 'head_sha': HEAD, 'head_repository': repo,
                    'repository': repo, 'pull_requests': [{'number': 7}]}
        self.event = {'action': 'completed', 'workflow_run': copy.deepcopy(self.run)}
        self.artifact = {'id': 70, 'name': f'bevy-explorer-web-{MERGE}', 'expired': False,
                         'workflow_run': {'id': 50, 'head_sha': HEAD, 'repository_id': 42,
                                          'head_repository_id': 42}}
        self.manifest = {'name': 'bevy-benchmark-input-70', 'expired': False}
        self.artifacts = {'total_count': 2, 'artifacts': [self.artifact, self.manifest]}
        self.pr = {'number': 7, 'state': 'open', 'head': {'sha': HEAD, 'repo': repo}, 'base': {'repo': repo},
                   'labels': [{'name': 'ci:macos'}, {'name': 'performance-suite'}]}
        self.calls = []
        self.responses = {RUN: self.run, ARTIFACTS: self.artifacts, PR: self.pr,
                          DESTINATION: {'workflow_run_id': 99}}

        folder = self.enterContext(tempfile.TemporaryDirectory())
        self.event_file = Path(folder) / 'event.json'
        self.output = Path(folder) / 'output'
        self.summary = Path(folder) / 'summary'
        self.enterContext(patch.dict(os.environ, {'GITHUB_REPOSITORY': REPO,
                                                  'GITHUB_EVENT_PATH': str(self.event_file),
                                                  'GITHUB_OUTPUT': str(self.output),
                                                  'GITHUB_STEP_SUMMARY': str(self.summary),
                                                  'GH_TOKEN': 'mocked-token',
                                                  'FROZEN_PR': '7', 'FROZEN_CHANGE_SHA': HEAD,
                                                  'FROZEN_ARTIFACT_ID': '70'}))
        self.enterContext(patch.object(OpenerDirector, 'open', side_effect=self.open_api))

    def open_api(self, request, timeout):
        self.calls.append((request.get_method(), request.full_url, request.data, request.headers))
        response = self.responses[request.full_url]
        if isinstance(response, (HTTPError, URLError)):
            raise response
        return io.BytesIO(json.dumps(response).encode())

    def run_command(self, command):
        self.event_file.write_text(json.dumps(self.event), encoding='utf-8')
        self.output.write_text('', encoding='utf-8')
        self.summary.write_text('', encoding='utf-8')
        with redirect_stdout(io.StringIO()) as log:
            code = self.dispatch.main([command])
        return code, dict(line.split('=', 1) for line in self.output.read_text().splitlines()), log.getvalue()

    def test_gate_freezes_head_and_artifact_even_with_ci_merge_sha(self):
        code, outputs, log = self.run_command('gate')
        self.assertEqual(code, 0, log)
        self.assertEqual(outputs, {'pr': '7', 'change_sha': HEAD, 'artifact_id': '70'})
        self.assertCountEqual([call[:2] for call in self.calls], [('GET', RUN), ('GET', PR), ('GET', ARTIFACTS)])
        self.assertTrue(all(call[3]['Authorization'] == 'Bearer mocked-token' for call in self.calls))

    def test_closed_and_stale_pull_requests_do_not_pass(self):
        for state, sha in [('closed', HEAD), ('open', MERGE)]:
            with self.subTest(state=state, sha=sha):
                self.pr.update(state=state, head={**self.pr['head'], 'sha': sha})
                code, outputs, log = self.run_command('gate')
                self.assertEqual((code, outputs), (0, {}), log)
                self.assertIn('PR #7', log)

    def test_a_pull_request_without_the_label_never_dispatches(self):
        for labels in ([], [{'name': 'ci:macos'}, {'name': 'performance'}], None, ['performance-suite']):
            with self.subTest(labels=labels):
                self.pr['labels'] = labels
                for command in ('gate', 'revalidate'):
                    code, outputs, log = self.run_command(command)
                    self.assertEqual((code, outputs), (0, {}), log)
                    self.assertIn('PR #7 does not have the performance-suite label', log)
        self.assertFalse(any(call[0] == 'POST' for call in self.calls))

    def test_removing_the_label_after_the_gate_skips_the_dispatch(self):
        code, outputs, log = self.run_command('gate')
        self.assertEqual((code, outputs.get('artifact_id')), (0, '70'), log)
        self.pr['labels'] = []
        code, outputs, log = self.run_command('revalidate')
        self.assertEqual((code, outputs), (0, {}), log)
        self.assertIn('::notice title=Benchmark dispatch skipped::', log)

    def test_failed_forked_and_ambiguous_events_do_not_use_the_api(self):
        cases = [{'conclusion': 'failure'}, {'head_repository': {'id': 43, 'full_name': 'fork/dcl-one'}},
                 {'pull_requests': []}, {'pull_requests': [{'number': 7}, {'number': 8}]},
                 {'event': 'push'}, {'path': '.github/workflows/other.yml'}]
        for changes in cases:
            with self.subTest(changes=changes):
                self.event['workflow_run'] = {**self.run, **changes}
                code, outputs, log = self.run_command('gate')
                self.assertEqual((code, outputs, self.calls), (0, {}, []), log)

    def test_gate_allows_a_successful_current_ci_rerun(self):
        self.run.update(run_attempt=2, path=f'{CI}@refs/pull/7/merge')
        self.event['workflow_run']['run_attempt'] = 2
        code, outputs, log = self.run_command('gate')
        self.assertEqual((code, outputs.get('change_sha')), (0, HEAD), log)

    def test_gate_skips_a_superseded_or_changed_run(self):
        for changes in [{'run_attempt': 2}, {'id': 51}, {'pull_requests': [{'number': 8}]}]:
            with self.subTest(changes=changes):
                self.responses[RUN] = {**self.run, **changes}
                code, outputs, log = self.run_command('gate')
                self.assertEqual((code, outputs), (0, {}), log)

    def test_missing_expired_malformed_unrelated_and_ambiguous_artifacts_do_not_pass(self):
        cases = [[], [{**self.artifact, 'expired': True}], [{**self.artifact, 'name': f'bevy-explorer-web-{MERGE}.zip'}],
                 [{**self.artifact, 'workflow_run': {**self.artifact['workflow_run'], 'id': 51}}],
                 [{**self.artifact, 'workflow_run': {**self.artifact['workflow_run'], 'head_sha': MERGE}}],
                 [self.artifact, {**self.artifact, 'id': 71, 'name': f'bevy-explorer-web-{HEAD}'}]]
        for artifacts in cases:
            with self.subTest(artifacts=artifacts):
                self.artifacts.update(total_count=len(artifacts) + 1, artifacts=[*artifacts, self.manifest])
                code, outputs, log = self.run_command('gate')
                self.assertEqual((code, outputs), (0, {}), log)
                self.assertIn('CI run 50', log)

    def test_web_build_without_matching_change_manifest_never_dispatches(self):
        for manifests in ([], [{**self.manifest, 'expired': True}],
                          [{**self.manifest, 'name': 'bevy-benchmark-input-71'}]):
            with self.subTest(manifests=manifests):
                self.artifacts.update(total_count=1 + len(manifests), artifacts=[self.artifact, *manifests])
                for command in ('gate', 'revalidate'):
                    code, outputs, log = self.run_command(command)
                    self.assertEqual((code, outputs), (0, {}), log)
                    self.assertIn('no benchmark manifest for web artifact 70', log)
        self.assertFalse(any(call[0] == 'POST' for call in self.calls))

    def test_incomplete_artifact_listing_is_visible_and_ineligible(self):
        self.artifacts['total_count'] = 101
        code, outputs, log = self.run_command('gate')
        self.assertEqual((code, outputs), (1, {}), log)
        self.assertIn('CI run 50', log)

    def test_revalidation_emits_only_the_frozen_inputs(self):
        code, outputs, log = self.run_command('revalidate')
        self.assertEqual((code, outputs), (0, {'pr': '7', 'change_sha': HEAD, 'artifact_id': '70'}), log)

    def test_revalidation_skips_closed_stale_or_replaced_inputs(self):
        for changed, key, value in [(self.pr, 'state', 'closed'), (self.pr['head'], 'sha', MERGE),
                                    (self.artifact, 'id', 71), (self.run, 'run_attempt', 2)]:
            with self.subTest(key=key), patch.dict(changed, {key: value}):
                code, outputs, log = self.run_command('revalidate')
                self.assertEqual((code, outputs), (0, {}), log)
                self.assertIn('::notice title=Benchmark dispatch skipped::', log)

    def test_mismatched_frozen_pr_or_revision_cannot_be_authorized(self):
        for changed in [{'FROZEN_PR': '8'}, {'FROZEN_CHANGE_SHA': MERGE}]:
            with self.subTest(changed=changed), patch.dict(os.environ, changed):
                code, outputs, log = self.run_command('revalidate')
                self.assertEqual((code, outputs), (0, {}), log)

    def test_dispatch_posts_once_to_the_fixed_workflow_with_exact_inputs(self):
        code, outputs, log = self.run_command('dispatch')
        self.assertEqual((code, outputs), (0, {}), log)
        [(method, url, body, headers)] = self.calls
        self.assertEqual((method, url), ('POST', DESTINATION))
        self.assertEqual(json.loads(body), {'ref': 'main', 'inputs': {'pr': '7', 'change_sha': HEAD, 'artifact_id': '70'}})
        self.assertEqual(headers['Authorization'], 'Bearer mocked-token')
        self.assertIn('https://github.com/decentraland/performance-testing/actions/runs/99', self.summary.read_text())

    def test_dispatch_declines_invalid_frozen_inputs(self):
        for changed in [{'FROZEN_PR': '07'}, {'FROZEN_ARTIFACT_ID': ''}, {'FROZEN_CHANGE_SHA': HEAD + '\nnew_output=value'}]:
            with self.subTest(changed=changed), patch.dict(os.environ, changed):
                code, outputs, log = self.run_command('dispatch')
                self.assertEqual((code, outputs, self.calls), (1, {}, []), log)

    def test_github_errors_fail_and_never_emit_credentials_or_retry(self):
        for command, url, status in [('gate', RUN, 500), ('dispatch', DESTINATION, 403),
                                     ('dispatch', DESTINATION, 302)]:
            with self.subTest(command=command, status=status):
                original = self.responses[url]
                self.responses[url] = HTTPError(url, status, 'mocked-token', {}, io.BytesIO(b'mocked-token'))
                self.calls.clear()
                code, outputs, log = self.run_command(command)
                self.responses[url] = original
                self.assertEqual((code, outputs), (1, {}), log)
                self.assertEqual(len(self.calls), 1)
                self.assertIn(f'HTTP {status}', log)
                summary = self.summary.read_text()
                self.assertIn(f'HTTP {status}', summary)
                self.assertNotIn('mocked-token', log + summary)

    def test_uncertain_dispatch_reports_that_the_private_run_list_must_be_checked(self):
        for response in [{}, URLError('mocked-token')]:
            with self.subTest(response=response):
                self.responses[DESTINATION] = response
                self.calls.clear()
                code, outputs, log = self.run_command('dispatch')
                self.assertEqual((code, outputs), (1, {}), log)
                self.assertEqual(len(self.calls), 1)
                self.assertIn('Check the private workflow run list before retrying.', self.summary.read_text())
                self.assertNotIn('mocked-token', log + self.summary.read_text())


class WorkflowTest(unittest.TestCase):
    def dispatch_label(self):
        spec = importlib.util.spec_from_file_location('benchmark_dispatch', SCRIPT)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module.LABEL

    def test_producer_publishes_the_manifest_only_for_selected_pr_builds(self):
        workflow = (ROOT / CI).read_text(encoding='utf-8')
        self.assertIn('benchmark: ${{ steps.plan.outputs.benchmark }}', workflow)
        upload = workflow.split('      - name: Upload the complete web app\n', 1)[1]
        web, manifest = upload.split('      - name: Publish the build manifest for a Bevy benchmark\n', 1)
        self.assertIn('id: web_artifact', web)
        manifest = manifest.split('\n    defaults:', 1)[0]
        label = "contains(github.event.pull_request.labels.*.name, 'performance-suite')"
        for condition in ("github.event_name == 'pull_request'", "needs.changes.outputs.benchmark == 'true'",
                          "vars.BEVY_PERF_REMOTE_ENABLED == 'true'", label):
            self.assertIn(condition, manifest)
        # The dispatcher reads the same label, and the build is optimized on the same condition.
        self.assertEqual(self.dispatch_label(), 'performance-suite')
        self.assertEqual(workflow.count(label), 2)
        self.assertIn('name: bevy-benchmark-input-${{ steps.web_artifact.outputs.artifact-id }}', manifest)
        self.assertIn('path: apps/bevy-explorer/dist/web/sites-play.json', manifest)

    def test_hosted_revalidation_precedes_the_only_app_credential(self):
        self.assertTrue(WORKFLOW.is_file(), 'The hosted dispatch workflow is missing')
        workflow = WORKFLOW.read_text(encoding='utf-8')
        self.assertIn('workflows: [Bevy Explorer / CI]', workflow)
        self.assertIn('types: [completed]', workflow)
        self.assertIn("vars.BEVY_PERF_REMOTE_ENABLED == 'true'", workflow)
        self.assertIn("github.ref == 'refs/heads/main'", workflow)
        self.assertIn('permissions: {}', workflow)
        gate, protected = workflow.split('  dispatch:\n', maxsplit=1)
        self.assertIn("github.event.workflow_run.event == 'pull_request'", gate)
        self.assertIn("github.event.workflow_run.conclusion == 'success'", gate)
        self.assertIn('github.event.workflow_run.head_repository.full_name == github.repository', gate)
        self.assertNotIn('environment:', gate)
        self.assertNotIn('PERF_DISPATCH_APP_', gate)
        self.assertIn('name: "Dispatch PR #${{ needs.gate.outputs.pr }} at ${{ needs.gate.outputs.change_sha }}', protected)
        self.assertIn('artifact ${{ needs.gate.outputs.artifact_id }}', protected.splitlines()[0])
        self.assertIn('environment: performance-testing-dispatch\n', protected)
        self.assertIn('group: bevy-benchmark-dispatch-${{ needs.gate.outputs.pr }}\n', protected)
        self.assertIn('cancel-in-progress: false\n', protected)
        self.assertIn('FROZEN_PR: ${{ needs.gate.outputs.pr }}', protected)
        self.assertIn('FROZEN_CHANGE_SHA: ${{ needs.gate.outputs.change_sha }}', protected)
        self.assertIn('FROZEN_ARTIFACT_ID: ${{ needs.gate.outputs.artifact_id }}', protected)
        for job in (gate, protected):
            self.assertIn('runs-on: ubuntu-', job)
            self.assertIn('ref: ${{ github.workflow_sha }}', job)
            self.assertIn('persist-credentials: false', job)
            self.assertNotIn('download-artifact', job)
            self.assertNotRegex(job, r'(?m)^    permissions: write-all$|^      [\w-]+: write$')
        recheck, after_recheck = protected.split('      - name: Mint the dispatch App token\n', maxsplit=1)
        app, dispatch = after_recheck.split('      - name: Dispatch the private benchmark\n', maxsplit=1)
        self.assertIn('run: python3 tooling/benchmark-dispatch.py revalidate', recheck)
        self.assertNotIn('PERF_DISPATCH_APP_', recheck + dispatch)
        for step in (app, dispatch):
            self.assertIn("if: steps.revalidate.outputs.change_sha != ''", step)
        self.assertIn('actions/create-github-app-token@64ab729a6294000f5aa4a4bc0b73d1f32bc45510', app)
        inputs = app.split('        with:\n', maxsplit=1)[1]
        self.assertCountEqual([line.strip() for line in inputs.splitlines()], [
            'client-id: ${{ vars.PERF_DISPATCH_APP_CLIENT_ID }}',
            'private-key: ${{ secrets.PERF_DISPATCH_APP_PRIVATE_KEY }}',
            'owner: decentraland',
            'repositories: performance-testing',
            'permission-actions: write',
        ])
        self.assertIn('GH_TOKEN: ${{ steps.app.outputs.token }}', dispatch)
