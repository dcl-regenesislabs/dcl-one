"""The benchmark starts for this repository's PRs whose passed CI run built a web app, and for main against
the latest release, and finds its builds."""
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import textwrap
import tempfile
import unittest
from unittest.mock import patch
import zipfile

SPEC = importlib.util.spec_from_file_location('benchmark_inputs', Path(__file__).parents[1] / 'benchmark-inputs.py')
inputs = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(inputs)

REPO = 'example/project'
HEAD = 'a' * 40
MERGE = 'b' * 40
MAIN = ('c' * 40, 'd' * 40, 'e' * 40)
# The latest release: main's CI run 88, rolled out to decentraland.org.
RELEASE = MAIN[2]
RELEASE_VERSION = f'0.1.0-88.commit-{RELEASE[:7]}'
RUNNERS = ('windows-amd64', 'macos-arm64', 'linux-amd64')
SCENARIOS = [
    {'name': 'still', 'title': 'Standing still', 'realm': 'supportteam.dcl.eth', 'query': ''},
    {'name': 'walk', 'title': 'Walking in', 'realm': 'https://realm.example/main', 'query': 'position=-12,2&autopilotWalkTo=0,2'},
]
FLEET_LABELS = ['intel-i5-chrome', 'apple-m1-chrome', 'amd-ryzen-3-chrome', 'intel-i3-chrome', 'framework-13-i7-chrome']


class WorkflowTest(unittest.TestCase):
    def setUp(self):
        path = Path(__file__).parents[2] / '.github/workflows/bevy-explorer-benchmark.yml'
        self.workflow = path.read_text(encoding='utf-8')

    def test_remote_mode_leaves_only_main_benchmark_events_eligible_locally(self):
        setup = self.workflow.split('\n  setup:\n', 1)[1]
        condition = ' '.join(re.search(r'(?m)^    if: >-\n((?:^      .*\n)+)', setup)[1].split())
        self.assertEqual(condition,
                         "github.event_name == 'schedule' || "
                         "(github.event_name == 'workflow_dispatch' && github.event.inputs.pr == '') || "
                         "(vars.BEVY_PERF_REMOTE_ENABLED != 'true' && "
                         "(github.event_name == 'workflow_dispatch' || "
                         "(github.event_name == 'workflow_run' && github.event.workflow_run.event == 'pull_request' && "
                         "github.event.workflow_run.conclusion == 'success' && "
                         "github.event.workflow_run.head_repository.full_name == github.repository) || "
                         "(github.event_name == 'pull_request_target' && github.event.label.name == 'performance-suite' && "
                         "github.event.pull_request.head.repo.full_name == github.repository)))")

    def test_disabled_local_pr_events_cannot_cancel_an_in_progress_pr_run(self):
        condition = ' '.join(re.search(r'(?m)^  group: >-\n((?:^    .*\n)+)', self.workflow)[1].split())
        self.assertEqual(condition,
                         "bevy-explorer-benchmark-${{ ((github.event_name == 'schedule' || "
                         "(github.event_name == 'workflow_dispatch' && github.event.inputs.pr == '')) && 'main') || "
                         "(vars.BEVY_PERF_REMOTE_ENABLED != 'true' && "
                         "((github.event_name == 'workflow_run' && github.event.workflow_run.event == 'pull_request' && "
                         "github.event.workflow_run.conclusion == 'success' && "
                         "github.event.workflow_run.head_repository.full_name == github.repository && "
                         "github.event.workflow_run.head_sha == github.event.workflow_run.pull_requests[0].head.sha && "
                         "github.event.workflow_run.pull_requests[0].number && "
                         "format('pr-{0}', github.event.workflow_run.pull_requests[0].number)) || "
                         "(github.event_name == 'workflow_dispatch' && github.event.inputs.pr && "
                         "format('pr-{0}', github.event.inputs.pr)) || "
                         "(github.event_name == 'pull_request_target' && github.event.label.name == 'performance-suite' && "
                         "github.event.pull_request.head.repo.full_name == github.repository && "
                         "format('pr-{0}', github.event.pull_request.number)))) || format('run-{0}', github.run_id) }}")


def ci_run(run_id, sha, event='pull_request', branch='feature', **changes):
    return {'id': run_id, 'path': inputs.WORKFLOW, 'status': 'completed', 'conclusion': 'success',
            'event': event, 'head_branch': branch, 'head_sha': sha,
            'head_repository': {'full_name': REPO}, 'pull_requests': [{'number': 7}], **changes}


def artifacts(sha, web=True, runners=RUNNERS):
    names = [f'bevy-explorer-benchmark-{platform}-{sha}' for platform in runners]
    return names + ([f'bevy-explorer-web-{sha}'] if web else []) + [f'bevy-explorer-native-timings-Linux-X64-{sha}']


class GitHub:
    """The REST reads the resolver makes, answered from fixtures."""

    def __init__(self):
        self.pr = {'number': 7, 'state': 'open', 'labels': [],
                   'head': {'sha': HEAD, 'ref': 'feature', 'repo': {'full_name': REPO}}}
        self.change_runs = [ci_run(100, HEAD)]
        self.main_runs = [ci_run(90 - n, sha, event='push', branch='main') for n, sha in enumerate(MAIN)]
        # A PR run's artifacts carry the merge commit it built; a main run's its own commit.
        self.artifacts = {100: artifacts(MERGE), **{run['id']: artifacts(run['head_sha']) for run in self.main_runs}}
        # GitHub deployments of the release environment, newest first; only 1 is the release. 9 was
        # made by hand, 8 is still in progress, 7 is another package, 6 another path, 5 has no
        # percentage, 3 is partial and 2, which names main's run 89, failed after it was applied.
        self.deployments = [
            rollout(9, f'0.1.0-90.commit-{MAIN[0][:7]}', creator='someone'),
            rollout(8, f'0.1.0-90.commit-{MAIN[0][:7]}'),
            rollout(7, '9.9.9-90.commit-ccccccc', package='@dcl/other'),
            rollout(6, f'0.1.0-90.commit-{MAIN[0][:7]}', path='other'),
            rollout(5, f'0.1.0-90.commit-{MAIN[0][:7]}', percentage=None),
            {**rollout(4, ''), 'payload': 'not an object'},
            rollout(3, f'0.1.0-90.commit-{MAIN[0][:7]}', percentage=10),
            rollout(2, f'0.1.0-89.commit-{MAIN[1][:7]}'),
            rollout(1, RELEASE_VERSION),
        ]
        # newest first; a plain state is a deployment that went straight to it, success by default
        self.statuses = {8: 'queued', 2: ['failure', 'success']}
        self.expired = set()
        # build-info.json per web app, an optimized engine unless given here; None leaves it out.
        self.build_info = {}
        self.ids = {}
        self.calls = []
        # (path pattern, exception) a read raises; artifact zips that time out; runs whose artifact
        # list says it has more than one page
        self.failures = []
        self.slow_zips = set()
        self.paged_runs = set()

    def web_zip(self, name):
        archive = io.BytesIO()
        with zipfile.ZipFile(archive, 'w') as app:
            app.writestr('index.html', '<html>')
            info = self.build_info.get(name, {'engine': {'optimized': True}})
            if info is not None:
                app.writestr('build-info.json', json.dumps({'component': 'bevy-explorer-web', **info}))
        return archive.getvalue()

    def __call__(self, path, raw=False):
        self.calls.append(path)
        for pattern, failure in self.failures:
            if re.search(pattern, path):
                raise failure
        if path == f'repos/{REPO}/deployments?environment={inputs.RELEASE_ENVIRONMENT}&per_page=100':
            return self.deployments
        if path == f'repos/{REPO}/pulls/7':
            return self.pr
        if match := re.fullmatch(rf'repos/{REPO}/deployments\?environment=org&per_page=100&page=([0-9]+)', path):
            page = int(match.group(1))
            return self.deployments[(page - 1) * 100:page * 100]
        if match := re.fullmatch(rf'repos/{REPO}/deployments/([0-9]+)/statuses\?per_page=100', path):
            # newest first; a plain state is a deployment that went straight to it
            number = int(match.group(1))
            states = self.statuses.get(number, 'success')
            return [{'state': state} for state in ([states] if isinstance(states, str) else states)]
        if match := re.fullmatch(rf'repos/{REPO}/actions/runs/([0-9]+)', path):
            run_id = int(match.group(1))
            for run in self.main_runs + self.change_runs:
                if run['id'] == run_id:
                    return run
            raise subprocess.CalledProcessError(1, ['gh', 'api', path])
        if match := re.fullmatch(rf'repos/{REPO}/actions/runs/([0-9]+)/artifacts\?per_page=100', path):
            names = self.artifacts.get(int(match.group(1)), [])
            rows = [{'id': self.ids.setdefault(name, len(self.ids) + 1), 'name': name,
                     'expired': name in self.expired} for name in names]
            return {'total_count': len(rows) + (int(match.group(1)) in self.paged_runs), 'artifacts': rows}
        if match := re.fullmatch(rf'repos/{REPO}/actions/artifacts/([0-9]+)/zip', path):
            if not raw:
                raise AssertionError('an artifact zip is read as bytes')
            name = next(name for name, number in self.ids.items() if number == int(match.group(1)))
            if name in self.slow_zips:
                raise subprocess.TimeoutExpired('gh', 300)
            return self.web_zip(name)
        if path == f'repos/{REPO}/{inputs.RUNS_PATH}?head_sha={HEAD}&status=success&per_page=100':
            return {'workflow_runs': self.change_runs}
        if path == f'repos/{REPO}/{inputs.RUNS_PATH}?branch=main&event=push&status=success&per_page=100':
            return {'workflow_runs': self.main_runs}
        if match := re.fullmatch(rf'repos/{REPO}/{inputs.RUNS_PATH}\?head_sha=([0-9a-f]{{40}})&status=success&per_page=100', path):
            return {'workflow_runs': [run for run in self.main_runs if run['head_sha'] == match.group(1)]}
        raise AssertionError(f'unexpected read: {path}')

    def zips_read(self):
        return sorted(name for name, number in self.ids.items()
                      if f'repos/{REPO}/actions/artifacts/{number}/zip' in self.calls)


def rollout(number, version, package=inputs.RELEASE_PACKAGE, path='play', percentage=100,
            creator='github-actions[bot]'):
    """A deployment as the rollout workflow records it: its commit is where the rollout was dispatched
    from, here main's tip."""
    payload = {'environment': 'org', 'prefix': package, 'path': path, 'version': version, 'sha': MAIN[0]}
    if percentage is not None:
        payload['percentage'] = percentage
    return {'id': number, 'sha': MAIN[0], 'creator': {'login': creator}, 'task': 'dcl/set-rollout',
            'payload': payload}


def completed(**changes):
    """The workflow_run event of the PR's passed CI run."""
    return {'workflow_run': ci_run(100, HEAD, **changes)}


class Fixture(unittest.TestCase):
    def setUp(self):
        self.github = GitHub()
        api = patch.object(inputs, 'api', side_effect=self.github)
        api.start()
        self.addCleanup(api.stop)

    def resolve(self, event_name='workflow_run', event=None, enabled='', runs=''):
        return inputs.resolve(event_name, completed() if event is None else event, REPO, enabled, runs, SCENARIOS)

    def assert_skipped(self, result):
        self.assertFalse(result['run'])
        self.assertEqual(result['notes'], '')
        self.assertFalse(result.get('legs'))


class ResolverTest(Fixture):
    def test_a_pr_with_a_passed_ci_run_runs_every_laptop_against_the_newest_main_build(self):
        result = self.resolve()
        self.assertTrue(result['run'])
        self.assertEqual((result['pr'], result['change_sha'], result['base_sha'], result['runs']),
                         ('7', HEAD, MAIN[0], '3'))
        self.assertEqual(result['expected_labels'],
                         'intel-i5-chrome,apple-m1-chrome,amd-ryzen-3-chrome,intel-i3-chrome,framework-13-i7-chrome')
        self.assertEqual(result['legs'][1], {
            'label': 'apple-m1-chrome', 'runs_on': 'apple-m1', 'os': 'macos',
            'runner_artifact': f'bevy-explorer-benchmark-macos-arm64-{MERGE}', 'runner_run_id': '100',
            'change_artifact': f'bevy-explorer-web-{MERGE}', 'change_run_id': '100',
            'base_artifact': f'bevy-explorer-web-{MAIN[0]}', 'base_run_id': '90',
            'release_artifact': f'bevy-explorer-web-{RELEASE}', 'release_run_id': '88',
            'scenario': 'still', 'realm': 'supportteam.dcl.eth', 'query': ''})
        self.assertEqual((result['release_sha'], result['release_version']), (RELEASE, RELEASE_VERSION))
        self.assertEqual(len(result['legs']), 5)
        self.assertFalse(result['suite'])
        self.assertEqual(result['scenarios'], [{'name': 'still', 'title': 'Standing still', 'heading': 'Benchmark'}])
        self.assertEqual((result['report_runner_artifact'], result['report_runner_run_id']),
                         (f'bevy-explorer-benchmark-linux-amd64-{MERGE}', '100'))
        self.assertEqual(result['notes'], '')
        self.assertEqual(self.github.zips_read(), sorted([f'bevy-explorer-web-{MERGE}', f'bevy-explorer-web-{MAIN[0]}',
                                                          f'bevy-explorer-web-{RELEASE}']))

    def test_a_release_that_cannot_be_measured_leaves_a_note_and_the_base_is_still_compared(self):
        def no_rollout(github):
            github.deployments = []

        def unnamed_run(github):
            github.deployments[-1]['payload']['version'] = '1.2.3'

        def other_commit(github):
            github.main_runs[2]['head_sha'] = 'f' * 40

        def is_base(github):
            github.main_runs[2]['head_sha'] = MAIN[0]
            github.deployments[-1]['payload']['version'] = f'0.1.0-88.commit-{MAIN[0][:7]}'

        def expired(github):
            github.expired = {f'bevy-explorer-web-{RELEASE}'}

        def unoptimized(github):
            github.build_info = {f'bevy-explorer-web-{RELEASE}': {'engine': {'optimized': False}}}

        def no_api(github):
            github.failures = [(r'actions/runs/88$', subprocess.CalledProcessError(1, 'gh'))]

        def slow_zip(github):
            github.slow_zips = {f'bevy-explorer-web-{RELEASE}'}

        def too_many_artifacts(github):
            github.paged_runs = {88}

        def deployments_error(github):
            github.failures = [(r'/deployments\?', subprocess.TimeoutExpired('gh', 60))]

        for change, note in ((no_rollout, 'No successful rollout'), (deployments_error, 'could not be read'), (unnamed_run, 'does not name the CI run'),
                             (other_commit, 'is not a Bevy Explorer / CI run'),
                             (is_base, 'is the base build'), (expired, 'has expired'),
                             (unoptimized, 'is not optimized'), (no_api, 'could not be read'),
                             (slow_zip, 'could not be read'), (too_many_artifacts, 'could not be read')):
            with self.subTest(change=change.__name__):
                self.github = GitHub()
                change(self.github)
                with patch.object(inputs, 'api', side_effect=self.github):
                    result = self.resolve()
                self.assertTrue(result['run'])
                self.assertEqual((result['release_sha'], result['release_version']), ('', ''))
                self.assertEqual({(leg['release_artifact'], leg['release_run_id']) for leg in result['legs']},
                                 {('', '')})
                self.assertIn('Not compared with the latest release', result['notes'])
                self.assertIn(note, result['notes'])

    def test_an_unexpected_api_response_fails_the_step_instead_of_becoming_a_note(self):
        del self.github.main_runs[2]['path']
        with self.assertRaises(KeyError):
            self.resolve()

    def test_a_release_whose_ci_run_was_cancelled_or_is_still_going_is_measured_from_its_web_app(self):
        for status, conclusion in (('completed', 'cancelled'), ('completed', 'failure'), ('in_progress', None)):
            with self.subTest(status=status, conclusion=conclusion):
                self.github.main_runs[2].update(status=status, conclusion=conclusion)
                result = self.resolve()
                self.assertEqual(result['release_version'], RELEASE_VERSION)
                self.assertEqual(result['legs'][0]['release_run_id'], '88')

    def test_a_live_release_made_inactive_by_a_newer_rollout_is_still_the_release(self):
        self.github.statuses[1] = ['inactive', 'success', 'in_progress', 'queued']
        self.assertEqual(self.resolve()['release_version'], RELEASE_VERSION)
        # never applied: not a release
        self.github.statuses[1] = ['inactive', 'queued']
        self.assertIn('No successful rollout', self.resolve()['notes'])

    def test_only_a_rollout_task_is_a_release(self):
        self.github.deployments[-1]['task'] = 'deploy'
        self.assertIn('No successful rollout', self.resolve()['notes'])

    def test_the_release_is_searched_page_by_page_until_the_first_rollout(self):
        partial = {'creator': {'login': 'github-actions[bot]'}, 'task': 'dcl/set-rollout',
                   'payload': {'prefix': inputs.RELEASE_PACKAGE, 'path': 'play', 'percentage': 10, 'version': 'x'}}
        newer = [{**partial, 'id': 1000 + n} for n in range(150)]
        self.github.deployments = newer + self.github.deployments
        self.github.statuses.update({row['id']: 'success' for row in newer})
        result = self.resolve()
        self.assertEqual(result['release_version'], RELEASE_VERSION)
        pages = [call for call in self.github.calls if '/deployments?' in call]
        self.assertEqual([call.rsplit('=', 1)[1] for call in pages], ['1', '2'])

    def assert_suite(self, result):
        self.assertTrue(result['run'])
        self.assertTrue(result['suite'])
        # scenario by scenario, each on every laptop
        self.assertEqual([(leg['scenario'], leg['label']) for leg in result['legs']],
                         [(scenario, label) for scenario in ('still', 'walk') for label in FLEET_LABELS])
        self.assertEqual({(leg['realm'], leg['query']) for leg in result['legs'] if leg['scenario'] == 'walk'},
                         {('https://realm.example/main', 'position=-12,2&autopilotWalkTo=0,2')})
        self.assertEqual(result['expected_labels'], ','.join(FLEET_LABELS))
        self.assertEqual([row['heading'] for row in result['scenarios']],
                         ['Benchmark: Standing still', 'Benchmark: Walking in'])

    def test_a_pr_with_the_suite_label_runs_every_scenario_on_every_laptop(self):
        self.github.pr['labels'] = [{'name': 'other'}, {'name': inputs.SUITE_LABEL}]
        self.assert_suite(self.resolve())

    def test_adding_the_suite_label_runs_the_suite(self):
        event = {'action': 'labeled', 'label': {'name': inputs.SUITE_LABEL}, 'pull_request': {'number': 7}}
        self.assert_suite(self.resolve('pull_request_target', event))

    def test_adding_the_suite_label_before_ci_passes_says_the_suite_waits_for_it(self):
        self.github.change_runs = []
        event = {'action': 'labeled', 'label': {'name': inputs.SUITE_LABEL}, 'pull_request': {'number': 7}}
        result = self.resolve('pull_request_target', event)
        self.assertFalse(result['run'])
        self.assertIn('starts when one passes', result['notes'])

    def test_another_label_or_action_starts_nothing_and_reads_nothing(self):
        for event in ({'action': 'labeled', 'label': {'name': 'bug'}, 'pull_request': {'number': 7}},
                      {'action': 'unlabeled', 'label': {'name': inputs.SUITE_LABEL}, 'pull_request': {'number': 7}}):
            with self.subTest(event=event):
                self.assert_skipped(self.resolve('pull_request_target', event))
        self.assertEqual(self.github.calls, [])

    def test_a_manual_run_asks_for_the_suite(self):
        for suite, expected in (('true', 2), (True, 2), ('false', 1), ('', 1)):
            with self.subTest(suite=suite):
                result = self.resolve('workflow_dispatch', {'inputs': {'pr': '7', 'suite': suite}})
                self.assertEqual(len(result['scenarios']), expected)
                self.assertEqual(len(result['legs']), 5 * expected)

    def test_the_scenario_list_loads_and_a_broken_one_is_refused(self):
        scenarios = inputs.load_scenarios()
        self.assertTrue(scenarios)
        self.assertEqual(scenarios[0]['realm'], 'supportteam.dcl.eth')
        good = {'name': 'a', 'title': 'A', 'realm': 'r.dcl.eth'}
        for bad in ({}, {'scenarios': []}, {'scenarios': [{**good, 'name': 'A b'}]},
                    {'scenarios': [good, good]}, {'scenarios': [{**good, 'title': ''}]},
                    {'scenarios': [{**good, 'title': 'a | b'}]}, {'scenarios': [{**good, 'realm': ''}]},
                    {'scenarios': [{**good, 'realm': 'r&autopilot'}]}, {'scenarios': [{**good, 'query': 'a=b#c'}]},
                    {'scenarios': [{**good, 'query': 'a b'}]}, {'scenarios': [{**good, 'extra': 'x'}]},
                    {'scenarios': [{**good, 'query': 1}]}):
            with self.subTest(bad=bad), tempfile.TemporaryDirectory() as temporary:
                path = Path(temporary) / 'scenarios.json'
                path.write_text(json.dumps(bad))
                with self.assertRaises(ValueError):
                    inputs.load_scenarios(path)

    def test_an_unoptimized_change_build_is_not_measured_and_the_pr_is_told_how_to_get_one(self):
        for info in ({'engine': {'optimized': False}}, {'engine': {}}, None):
            with self.subTest(info=info):
                self.github.build_info = {f'bevy-explorer-web-{MERGE}': info}
                result = self.resolve()
                self.assertFalse(result['run'])
                self.assertFalse(result['legs'])
                self.assertIn('change web build (CI run 100) is not optimized', result['notes'])
                self.assertIn('push again for a build it can compare', result['notes'])

    def test_an_unoptimized_base_build_is_not_measured(self):
        self.github.build_info = {f'bevy-explorer-web-{MAIN[0]}': {'engine': {'optimized': False}}}
        result = self.resolve()
        self.assertFalse(result['run'])
        self.assertFalse(result['legs'])
        self.assertIn(f'base web build ({MAIN[0]}, CI run 90) is not optimized', result['notes'])

    def test_a_fleet_that_is_off_is_the_note_even_for_an_unoptimized_change_build(self):
        self.github.build_info = {f'bevy-explorer-web-{MERGE}': {'engine': {'optimized': False}}}
        result = self.resolve(enabled='none')
        self.assertFalse(result['run'])
        self.assertEqual(result['notes'], 'BENCHMARK_ENABLED_RUNNERS enables no laptop of the fleet.')
        self.assertEqual(self.github.zips_read(), [])

    def test_fork_pr(self):
        self.assert_skipped(self.resolve(event=completed(head_repository={'full_name': 'fork/project'},
                                                         pull_requests=[])))
        self.github.pr['head']['repo'] = {'full_name': 'fork/project'}
        self.assert_skipped(self.resolve('workflow_dispatch', {'inputs': {'pr': '7'}}))

    def test_failed_ci_run(self):
        for conclusion in ('failure', 'cancelled'):
            with self.subTest(conclusion=conclusion):
                self.assert_skipped(self.resolve(event=completed(conclusion=conclusion)))
        self.assertEqual(self.github.calls, [])

    def test_a_ci_run_of_an_older_head_leaves_the_benchmark_to_the_newer_one(self):
        self.github.pr['head']['sha'] = 'f' * 40
        self.assert_skipped(self.resolve())

    def test_a_ci_run_that_built_no_web_app_is_not_an_explorer_change_and_starts_nothing(self):
        self.github.artifacts[100] = artifacts(MERGE, web=False)
        result = self.resolve()
        self.assert_skipped(result)
        self.assertIn('built no web app', result['reason'])

    def test_a_manual_run_without_a_web_app_is_told(self):
        for expired in (False, True):
            with self.subTest(expired=expired):
                self.github.artifacts[100] = artifacts(MERGE, web=expired)
                self.github.expired = {f'bevy-explorer-web-{MERGE}'} if expired else set()
                result = self.resolve('workflow_dispatch', {'inputs': {'pr': '7'}})
                self.assertFalse(result['run'])
                self.assertEqual(result['pr'], '7')
                self.assertIn('has no web app', result['notes'])

    def test_a_manual_run_without_a_passed_ci_run_says_so(self):
        self.github.change_runs = []
        result = self.resolve('workflow_dispatch', {'inputs': {'pr': '7'}})
        self.assertFalse(result['run'])
        self.assertIn('no successful Bevy Explorer / CI run', result['notes'])

    def test_base_artifact_expired(self):
        self.github.expired = {f'bevy-explorer-web-{MAIN[0]}'}
        self.github.artifacts[89] = artifacts(MAIN[1], web=False)
        result = self.resolve()
        self.assertTrue(result['run'])
        self.assertEqual(result['base_sha'], MAIN[2])
        self.assertEqual({(leg['base_artifact'], leg['base_run_id']) for leg in result['legs']},
                         {(f'bevy-explorer-web-{MAIN[2]}', '88')})

    def test_no_main_run_still_has_a_web_app(self):
        self.github.expired = {f'bevy-explorer-web-{sha}' for sha in MAIN}
        result = self.resolve()
        self.assertFalse(result['run'])
        self.assertIn('web app to compare with', result['notes'])

    def test_enabled_runners(self):
        result = self.resolve(enabled='intel-i5,apple-m1')
        self.assertEqual([leg['label'] for leg in result['legs']], ['intel-i5-chrome', 'apple-m1-chrome'])
        self.assertEqual(result['expected_labels'], 'intel-i5-chrome,apple-m1-chrome')
        self.assertFalse(self.resolve(enabled='nothing-online')['run'])

    def test_a_runner_the_change_lacks_comes_from_main_and_a_missing_one_drops_its_laptops(self):
        self.github.artifacts[100] = artifacts(MERGE, runners=('linux-amd64',))
        for run_id in (90, 89, 88):
            self.github.artifacts[run_id] = [name for name in self.github.artifacts[run_id] if 'windows' not in name]
        result = self.resolve()
        self.assertTrue(result['run'])
        self.assertEqual([leg['label'] for leg in result['legs']], ['apple-m1-chrome'])
        self.assertEqual((result['legs'][0]['runner_artifact'], result['legs'][0]['runner_run_id']),
                         (f'bevy-explorer-benchmark-macos-arm64-{MAIN[0]}', '90'))
        self.assertEqual(result['report_runner_run_id'], '100')
        self.assertIn('intel-i5-chrome did not run', result['notes'])

    def test_no_linux_runner_means_no_report(self):
        for run_id in (100, 90, 89, 88):
            self.github.artifacts[run_id] = [name for name in self.github.artifacts[run_id] if 'linux-amd64' not in name]
        result = self.resolve()
        self.assertFalse(result['run'])
        self.assertIn('linux-amd64', result['notes'])

    def test_a_dispatch_takes_the_pr_as_a_number_or_url(self):
        for pr in ('7', f'https://github.com/{REPO}/pull/7', f'https://github.com/{REPO}/pull/7/files'):
            with self.subTest(pr=pr):
                self.assertTrue(self.resolve('workflow_dispatch', {'inputs': {'pr': pr}})['run'])
        for pr in ('seven', 'https://github.com/other/project/pull/7', '7; echo'):
            with self.subTest(pr=pr), self.assertRaises(ValueError):
                self.resolve('workflow_dispatch', {'inputs': {'pr': pr}})

    def test_a_dispatch_pins_the_base_commit_and_the_runs(self):
        event = {'inputs': {'pr': '7', 'base_sha': MAIN[1], 'runs': '2'}}
        self.github.artifacts[89] = artifacts(MAIN[1])
        result = self.resolve('workflow_dispatch', event)
        self.assertEqual((result['base_sha'], result['runs'], result['legs'][0]['base_run_id']), (MAIN[1], '2', '89'))
        for bad in ({'base_sha': 'main'}, {'change_sha': 'abc'}, {'runs': '4'}, {'runs': '0'}, {'runs': 'x'}):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                self.resolve('workflow_dispatch', {'inputs': {'pr': '7', **bad}})

    def test_the_runs_stay_within_the_legs_90_minutes_and_reach_the_report_as_a_plain_integer(self):
        self.assertEqual(inputs.MAX_RUNS, 3)
        for given, expected in (('2', '2'), (' 2 ', '2'), ('02', '2'), ('', '3')):
            with self.subTest(given=given):
                self.assertEqual(self.resolve(runs=given)['runs'], expected)
        for bad in ('4', '2.0', '-1'):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                self.resolve(runs=bad)


class MainTest(Fixture):
    """Main's newest web build against the latest release: on a schedule, or by hand without a pull request."""

    def test_a_scheduled_run_measures_main_against_the_newest_release_rollout(self):
        result = self.resolve('schedule', {})
        self.assertEqual(result['issue_title'], inputs.MAIN_ISSUE)
        self.assertTrue(result['run'])
        self.assertEqual((result['pr'], result['change_sha'], result['base_sha'], result['runs']),
                         ('', MAIN[0], RELEASE, '3'))
        self.assertEqual((result['change_description'], result['base_description']),
                         (f'main at {MAIN[0]}', f'release 0.1.0-88.commit-eeeeeee at {RELEASE}'))
        self.assertEqual(result['retention_days'], '90')
        self.assertEqual(result['legs'][0], {
            'label': 'intel-i5-chrome', 'runs_on': 'intel-i5', 'os': 'windows',
            'runner_artifact': f'bevy-explorer-benchmark-windows-amd64-{MAIN[0]}', 'runner_run_id': '90',
            'change_artifact': f'bevy-explorer-web-{MAIN[0]}', 'change_run_id': '90',
            'base_artifact': f'bevy-explorer-web-{RELEASE}', 'base_run_id': '88',
            'release_artifact': '', 'release_run_id': '',
            'scenario': 'still', 'realm': 'supportteam.dcl.eth', 'query': ''})
        self.assertEqual(self.resolve('workflow_dispatch', {'inputs': {'pr': ''}})['base_sha'], RELEASE)
        with self.assertRaises(ValueError):
            self.resolve('workflow_dispatch', {'inputs': {'pr': ' '}})

    def test_main_without_a_newer_web_build_than_the_release_starts_nothing(self):
        for run_id in (90, 89):
            self.github.artifacts[run_id] = artifacts(self.github.main_runs[90 - run_id]['head_sha'], web=False)
        result = self.resolve('schedule', {})
        self.assert_skipped(result)
        self.assertIn('no newer web build', result['reason'])

    def test_the_release_is_the_build_its_version_names_not_the_commit_the_rollout_ran_from(self):
        result = self.resolve('schedule', {})
        self.assertEqual(self.github.deployments[1]['sha'], MAIN[0])
        self.assertEqual((result['base_sha'], result['legs'][0]['base_run_id']), (RELEASE, '88'))

    def test_a_release_built_by_a_run_whose_guard_failed_is_still_measured(self):
        self.github.main_runs[2]['conclusion'] = 'failure'
        result = self.resolve('schedule', {})
        self.assertTrue(result['run'])
        self.assertEqual(result['base_sha'], RELEASE)

    def test_an_unoptimized_release_build_names_its_commit(self):
        self.github.build_info = {f'bevy-explorer-web-{RELEASE}': {'engine': {'optimized': False}}}
        self.assertIn(f'({RELEASE}, CI run 88)', self.resolve('schedule', {})['notes'])

    def test_the_nightly_and_a_pr_take_the_same_release(self):
        # every deployment newer than the release is not one, whatever the caller
        self.assertEqual(self.resolve('schedule', {})['base_sha'], RELEASE)
        self.assertEqual(self.resolve()['release_sha'], RELEASE)
        # applied, then retired by a newer rollout: still the release; applied, failed, then retired: not
        self.github.statuses[1] = ['inactive', 'success', 'in_progress']
        self.assertEqual(self.resolve('schedule', {})['base_sha'], RELEASE)
        self.github.statuses[1] = ['inactive', 'failure', 'success']
        self.assertIn('rollout', self.resolve('schedule', {})['notes'])
        self.assertIn('No successful rollout', self.resolve()['notes'])
        # the newer run 89 once its rollout succeeds
        self.github.statuses[2] = 'success'
        self.assertEqual(self.resolve('schedule', {})['base_sha'], MAIN[1])
        self.assertEqual(self.resolve()['release_sha'], MAIN[1])

    def test_the_fleet_switched_off_skips_while_no_enabled_laptop_fails(self):
        for enabled in ('none', ' None '):
            result = self.resolve('schedule', {}, enabled=enabled)
            self.assert_skipped(result)
            self.assertIn('fleet is off', result['reason'])
        self.assertEqual(self.resolve('schedule', {}, enabled='nothing-online')['notes'], inputs.NO_LAPTOP)

    def test_main_older_than_a_release_whose_guard_failed_is_not_measured_backwards(self):
        # The release is CI run 89, which failed a guard; main's newest passed web build is run 88.
        self.github.deployments = [rollout(20, f'0.1.0-89.commit-{MAIN[1][:7]}')]
        self.github.main_runs[1]['conclusion'] = 'failure'
        self.github.artifacts[90] = artifacts(MAIN[0], web=False)
        result = self.resolve('schedule', {})
        self.assert_skipped(result)
        self.assertIn('predates the release', result['reason'])

    def test_a_pr_run_reads_each_list_and_artifact_once(self):
        self.github.artifacts[100] = artifacts(MERGE, runners=('linux-amd64',))
        self.assertTrue(self.resolve()['run'])
        self.assertEqual(len(self.github.calls), len(set(self.github.calls)))

    def test_no_release_rollout_or_an_expired_release_build_is_the_note(self):
        self.github.deployments = self.github.deployments[:1]
        self.assertIn('rollout', self.resolve('schedule', {})['notes'])
        self.github.deployments = [rollout(20, RELEASE_VERSION)]
        self.github.expired = {f'bevy-explorer-web-{RELEASE}'}
        result = self.resolve('schedule', {})
        self.assertFalse(result['run'])
        self.assertIn('has expired', result['notes'])
        self.github.deployments = [rollout(20, f'0.1.0-88.commit-{MAIN[1][:7]}')]
        self.assertIn('not a Bevy Explorer / CI run', self.resolve('schedule', {})['notes'])
        # A run of another repository is not found.
        self.github.deployments = [rollout(20, f'0.1.0-12345.commit-{RELEASE[:7]}')]
        self.assertIn('not a Bevy Explorer / CI run', self.resolve('schedule', {})['notes'])

    def test_the_newest_release_whose_version_names_no_run_fails_instead_of_an_older_base(self):
        self.github.deployments.insert(0, rollout(10, '0.2.0'))
        with self.assertRaisesRegex(ValueError, 'names no CI run'):
            self.resolve('schedule', {})

    def test_a_release_whose_ci_run_is_still_going_is_measured_from_its_web_app(self):
        self.github.main_runs[2].update(status='in_progress', conclusion=None)
        self.assertEqual(self.resolve('schedule', {})['base_sha'], RELEASE)

    def test_a_manual_run_with_the_same_commit_on_both_sides_fails_with_a_note(self):
        event = {'inputs': {'pr': '', 'base_sha': MAIN[0]}}
        result = self.resolve('workflow_dispatch', event)
        self.assertFalse(result['run'])
        self.assertIn('nothing to compare', result['notes'])

    def test_a_manual_run_measures_any_built_commit_against_a_given_base(self):
        self.github.change_runs = [ci_run(100, HEAD)]
        event = {'inputs': {'pr': '', 'change_sha': HEAD, 'base_sha': MAIN[1], 'runs': '1'}}
        result = self.resolve('workflow_dispatch', event)
        self.assertTrue(result['run'])
        self.assertEqual((result['change_sha'], result['base_sha'], result['runs']), (HEAD, MAIN[1], '1'))
        self.assertEqual((result['change_description'], result['base_description']), (HEAD, MAIN[1]))
        self.assertNotEqual(result['issue_title'], inputs.MAIN_ISSUE)
        self.assertIn(HEAD, result['issue_title'])
        self.assertEqual((result['legs'][0]['change_artifact'], result['legs'][0]['base_run_id']),
                         (f'bevy-explorer-web-{MERGE}', '89'))
        # A given commit's run supplies only the web app; the runners come from main.
        self.assertEqual({leg['runner_run_id'] for leg in result['legs']} | {result['report_runner_run_id']}, {'90'})
        self.github.artifacts[100] = artifacts(MERGE, web=False)
        self.assertIn('no successful Bevy Explorer / CI run', self.resolve('workflow_dispatch', event)['notes'])

    def test_a_runner_main_lacks_comes_from_mains_newest_push_run_that_has_it(self):
        self.github.artifacts[90] = artifacts(MAIN[0], runners=('linux-amd64',))
        result = self.resolve('schedule', {})
        self.assertEqual({leg['runner_run_id'] for leg in result['legs']}, {'89'})
        self.assertEqual(result['report_runner_run_id'], '90')

    def test_a_given_commits_run_is_not_named_as_a_runner_source(self):
        for run in self.github.main_runs:
            self.github.artifacts[run['id']] = artifacts(run['head_sha'], runners=('linux-amd64',))
        event = {'inputs': {'pr': '', 'change_sha': HEAD}}
        notes = self.resolve('workflow_dispatch', event)['notes']
        self.assertIn('main has no run with a benchmark runner for windows-amd64', notes)
        self.assertNotIn('change run', notes)

    def test_the_cache_holds_only_during_a_resolve(self):
        self.resolve('schedule', {})
        self.assertIsNone(inputs.CACHE)
        inputs.base_runs(REPO, '')
        inputs.base_runs(REPO, '')
        listing = f'repos/{REPO}/{inputs.RUNS_PATH}?branch=main&event=push&status=success&per_page=100'
        self.assertEqual(self.github.calls.count(listing), 3)

class OutputTest(unittest.TestCase):
    def test_the_step_writes_every_output_the_workflow_reads_on_one_line_each(self):
        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary)
            (folder / 'event.json').write_text(json.dumps(completed()))
            env = {'GH_REPO': REPO, 'GITHUB_EVENT_NAME': 'workflow_run',
                   'GITHUB_EVENT_PATH': str(folder / 'event.json'), 'GITHUB_OUTPUT': str(folder / 'output'),
                   'GITHUB_STEP_SUMMARY': str(folder / 'summary'), 'BENCHMARK_ENABLED_RUNNERS': 'apple-m1',
                   'BENCHMARK_RUNS': ''}
            with patch.dict(os.environ, env), patch.object(inputs, 'api', side_effect=GitHub()), \
                    patch('builtins.print'):
                self.assertEqual(inputs.main(), 0)
            values = dict(line.split('=', 1) for line in (folder / 'output').read_text().splitlines())
            self.assertIn('Benchmark runs', (folder / 'summary').read_text())
        for name in ('run', 'pr', 'change_sha', 'base_sha', 'release_sha', 'release_version', 'runs', 'legs', 'suite',
                     'scenarios', 'expected_labels',
                     'report_runner_artifact', 'report_runner_run_id', 'notes', 'change_description',
                     'base_description', 'retention_days', 'issue_title'):
            self.assertIn(name, values)
        self.assertEqual(values['run'], 'true')
        self.assertEqual([leg['runs_on'] for leg in json.loads(values['legs'])], ['apple-m1'])
        self.assertEqual(values['suite'], 'false')
        self.assertEqual(len(json.loads(values['scenarios'])), 1)

    def test_an_invalid_input_fails_the_step_with_its_message(self):
        with tempfile.TemporaryDirectory() as temporary:
            event = Path(temporary) / 'event.json'
            event.write_text(json.dumps({'inputs': {'pr': 'not a pr'}}))
            env = {'GH_REPO': REPO, 'GITHUB_EVENT_NAME': 'workflow_dispatch', 'GITHUB_EVENT_PATH': str(event),
                   'GITHUB_OUTPUT': '', 'GITHUB_STEP_SUMMARY': ''}
            with patch.dict(os.environ, env), patch.object(inputs, 'api', side_effect=GitHub()), \
                    patch('builtins.print') as printed:
                self.assertEqual(inputs.main(), 1)
            self.assertTrue(printed.call_args.args[0].startswith('::error::'))


class QueueWatchdogTest(unittest.TestCase):
    def queue(self, states, timeout=1, expire_after_sleep=False, scenarios=('still',), others=None, limit=''):
        """Runs the watchdog's step: `states` answer this run's jobs read by read, `others` the
        jobs of the other benchmark runs in progress, by run ID."""
        source = (Path(__file__).parents[2] / '.github/workflows/bevy-explorer-benchmark.yml').read_text()
        step = source.split('      - name: Wait for every leg to start\n', 1)[1]
        body = step.split('        run: |\n', 1)[1].split('      - name:', 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary)
            (folder / 'states.json').write_text(json.dumps(states))
            (folder / 'others.json').write_text(json.dumps(others or {}))
            gh = folder / 'gh'
            gh.write_text(f'#!{sys.executable}\n' + textwrap.dedent("""\
                import json, os, re, sys
                from pathlib import Path
                folder = Path(os.environ['QUEUE_FIXTURE'])
                path = sys.argv[2]
                others = json.loads((folder / 'others.json').read_text())
                if others == 'refused':
                    if '/workflows/' in path:
                        raise SystemExit('API rate limit exceeded')
                    others = {}
                if '/workflows/' in path:
                    print(json.dumps({'workflow_runs': [{'id': int(run)} for run in others]}))
                    raise SystemExit
                run = re.search(r'/runs/([0-9]+)/jobs', path).group(1)
                if run != '42':
                    print(json.dumps({'jobs': others[run]}))
                    raise SystemExit
                counter = folder / 'calls'
                call = int(counter.read_text()) if counter.exists() else 0
                counter.write_text(str(call + 1))
                states = json.loads((folder / 'states.json').read_text())
                state = states[min(call, len(states) - 1)]
                print(state if isinstance(state, str) else json.dumps(state))
                """))
            gh.chmod(0o755)
            environment = dict(os.environ, PATH=f'{folder}{os.pathsep}{os.environ["PATH"]}',
                               QUEUE_FIXTURE=str(folder), GITHUB_WORKSPACE=str(Path(__file__).parents[2]),
                               QUEUE_EXPIRE_AFTER_SLEEP='1' if expire_after_sleep else '',
                               WATCH_LIMIT_MINUTES=str(limit),
                               LEGS=json.dumps([{'label': f'{runner}-chrome', 'runs_on': runner, 'scenario': scenario}
                                                for scenario in scenarios
                                                for runner in ('first', 'second')]),
                               QUEUE_TIMEOUT_MINUTES=str(timeout), GITHUB_REPOSITORY=REPO,
                               GITHUB_RUN_ID='42', RUN_URL='https://example.test/run',
                               GITHUB_STEP_SUMMARY=str(folder / 'summary'), GITHUB_OUTPUT=str(folder / 'output'))
            result = subprocess.run(['bash', '-euo', 'pipefail', '-c',
                                     'sleep() { printf "%s\\n" "$1" >> "$QUEUE_FIXTURE/sleeps"; '
                                     'if [ -n "$QUEUE_EXPIRE_AFTER_SLEEP" ]; then SECONDS=$((SECONDS + 60 * QUEUE_TIMEOUT_MINUTES)); fi; }\n' + textwrap.dedent(body)],
                                    cwd=folder, env=environment, capture_output=True, text=True, timeout=10)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            return (int((folder / 'calls').read_text()),
                    (folder / 'sleeps').read_text().splitlines() if (folder / 'sleeps').exists() else [],
                    (folder / 'output').read_text() if (folder / 'output').exists() else '',
                    (folder / 'summary').read_text() if (folder / 'summary').exists() else '')

    def test_empty_partial_and_queued_publication_requires_every_leg_to_start(self):
        first = {'name': 'first-chrome (still) / Chrome', 'status': 'in_progress'}
        second = {'name': 'second-chrome (still) / Chrome', 'status': 'queued'}
        calls, sleeps, output, _ = self.queue([
            {'jobs': []}, {'jobs': [first]}, {'jobs': [first, second]},
            {'jobs': [{**first, 'status': 'completed'}, {**second, 'status': 'in_progress'}]},
        ])
        self.assertEqual(calls, 4)
        self.assertEqual(sleeps, ['5', '10', '20'])
        self.assertEqual(output, '')

    def test_missing_legs_still_exhaust_the_queue_deadline(self):
        calls, sleeps, output, _ = self.queue([{'jobs': [{'name': 'Queue watchdog', 'status': 'in_progress'}]}], timeout=0)
        self.assertEqual(calls, 1)
        self.assertEqual(sleeps, [])
        self.assertEqual(output, 'stuck=true\n')

    def test_unusable_jobs_responses_retry_until_every_leg_starts(self):
        started = {'jobs': [
            {'name': 'first-chrome (still) / Chrome', 'status': 'in_progress'},
            {'name': 'second-chrome (still) / Chrome', 'status': 'completed'},
        ]}
        for response in [{}, {'jobs': None}, 'malformed JSON']:
            with self.subTest(response=response):
                calls, sleeps, output, summary = self.queue([response, started])
                self.assertEqual(calls, 2)
                self.assertEqual(sleeps, ['5'])
                self.assertEqual(output, '')
                self.assertEqual(summary, '')

    def test_a_laptop_running_its_legs_one_after_another_is_not_stuck(self):
        def jobs(*states):
            return {'jobs': [{'name': f'{label} ({scenario}) / Chrome', 'status': status}
                             for (label, scenario), status in states]}
        first_still, first_walk = ('first-chrome', 'still'), ('first-chrome', 'walk')
        second_still, second_walk = ('second-chrome', 'still'), ('second-chrome', 'walk')
        # each poll is an hour later (the timeout); a laptop running a leg at a poll is not stuck
        calls, sleeps, output, _ = self.queue([
            jobs((first_still, 'in_progress'), (second_still, 'in_progress'), (first_walk, 'queued'), (second_walk, 'queued')),
            jobs((first_still, 'completed'), (second_still, 'in_progress'), (first_walk, 'in_progress'), (second_walk, 'queued')),
            jobs((first_still, 'completed'), (second_still, 'completed'), (first_walk, 'completed'), (second_walk, 'in_progress')),
        ], expire_after_sleep=True, scenarios=('still', 'walk'))
        self.assertEqual((calls, output), (3, ''))
        self.assertEqual(len(sleeps), 2)

    def test_a_laptop_idle_with_legs_left_is_stuck_while_the_other_keeps_running(self):
        def jobs(*states):
            return {'jobs': [{'name': f'{label} ({scenario}) / Chrome', 'status': status}
                             for (label, scenario), status in states]}
        calls, _, output, summary = self.queue([
            jobs((('first-chrome', 'still'), 'in_progress'), (('second-chrome', 'still'), 'completed'),
                 (('first-chrome', 'walk'), 'queued'), (('second-chrome', 'walk'), 'queued')),
        ], expire_after_sleep=True, scenarios=('still', 'walk'))
        self.assertEqual((calls, output), (2, 'stuck=true\n'))
        self.assertIn('**second-chrome**', summary)
        self.assertNotIn('first-chrome', summary)

    def test_a_laptop_busy_with_another_benchmark_run_is_not_stuck(self):
        mine = {'jobs': [
            {'name': 'first-chrome (still) / Chrome', 'status': 'in_progress', 'labels': ['first']},
            {'name': 'second-chrome (still) / Chrome', 'status': 'queued', 'labels': ['second']},
        ]}
        started = {'jobs': [{**job, 'status': 'in_progress'} for job in mine['jobs']]}
        # another PR's suite holds the second laptop for the first two polls, an hour apart
        suite = {'7': [{'name': 'second-chrome (walk) / Chrome', 'status': 'in_progress', 'labels': ['second']},
                       {'name': 'Report', 'status': 'queued', 'labels': ['ubuntu-26.04']}]}
        calls, _, output, _ = self.queue([mine, mine, started], expire_after_sleep=True, others=suite)
        self.assertEqual((calls, output), (3, ''))

    def test_a_refused_read_of_the_other_runs_moves_no_laptop_toward_the_timeout(self):
        queued = {'jobs': [
            {'name': 'first-chrome (still) / Chrome', 'status': 'in_progress'},
            {'name': 'second-chrome (still) / Chrome', 'status': 'queued'},
        ]}
        started = {'jobs': [{**job, 'status': 'in_progress'} for job in queued['jobs']]}
        for mine in (queued, 'malformed JSON'):
            with self.subTest(mine=mine):
                calls, _, output, _ = self.queue([queued, mine, mine, started], expire_after_sleep=True,
                                                 others='refused')
                self.assertEqual((calls, output), (4, ''))

    def test_unread_jobs_of_this_run_wait_while_its_laptops_are_busy_elsewhere(self):
        started = {'jobs': [
            {'name': 'first-chrome (still) / Chrome', 'status': 'in_progress'},
            {'name': 'second-chrome (still) / Chrome', 'status': 'in_progress'},
        ]}
        suite = {'7': [{'name': 'second-chrome (walk) / Chrome', 'status': 'in_progress', 'labels': ['second']}]}
        calls, _, output, _ = self.queue(['malformed JSON', 'malformed JSON', started], expire_after_sleep=True,
                                         others=suite)
        self.assertEqual((calls, output), (3, ''))
        # with nothing busy, the run's start counts as before
        calls, _, output, summary = self.queue(['malformed JSON'], expire_after_sleep=True)
        self.assertEqual((calls, output), (2, 'stuck=true\n'))
        self.assertIn('**a leg**', summary)

    def test_the_watchdog_stops_watching_before_the_job_limit(self):
        queued = {'jobs': [
            {'name': 'first-chrome (still) / Chrome', 'status': 'in_progress'},
            {'name': 'second-chrome (still) / Chrome', 'status': 'queued'},
        ]}
        calls, sleeps, output, summary = self.queue([queued], timeout=600, limit=0)
        self.assertEqual((calls, sleeps, output), (1, [], ''))
        self.assertIn('stopped watching after 0 minutes', summary)

    def test_final_unusable_response_preserves_the_last_queued_runner(self):
        queued = {'jobs': [
            {'name': 'first-chrome (still) / Chrome', 'status': 'in_progress'},
            {'name': 'second-chrome (still) / Chrome', 'status': 'queued'},
        ]}
        for response in [{}, {'jobs': None}, 'malformed JSON']:
            with self.subTest(response=response):
                calls, sleeps, output, summary = self.queue([queued, response], expire_after_sleep=True)
                self.assertEqual(calls, 2)
                self.assertEqual(sleeps, ['5'])
                self.assertEqual(output, 'stuck=true\n')
                self.assertIn('**second-chrome**', summary)
                self.assertNotIn('**a leg**', summary)


class ReportStepTest(unittest.TestCase):
    """The report job's shell under bash -e, against a stand-in report runner."""

    RUNNER = textwrap.dedent("""\
        #!/bin/bash
        # benchmark report DIR --out FILE: a section per leg folder, a machine line each
        dir=$2
        legs=$(ls "$dir")
        if [ -z "$legs" ]; then printf '## %s\\n\\nno data\\n\\n' "$RUN_NAME" > part.md; exit 2; fi
        printf '## %s\\n\\n**Overall: 🔴 CPU average regressed on A**\\n\\n' "$RUN_NAME" > part.md
        for leg in $legs; do
          label=${leg#benchmark-result-*--}
          printf '%s\\t%s name\\t🔴 CPU average 6%% slower<br>🟢 Peak memory 9%% less\\n' "$label" "$label" >> "$REPORT_MACHINES"
        done
        """)

    def report(self, suite, scenarios, legs):
        source = (Path(__file__).parents[2] / '.github/workflows/bevy-explorer-benchmark.yml').read_text()
        step = source.split('      - name: Write the report\n', 1)[1]
        body = step.split('        run: |\n', 1)[1].split('      - name:', 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary)
            (folder / 'runner').mkdir()
            runner = folder / 'runner' / 'benchmark'
            runner.write_text(self.RUNNER)
            for leg in legs:
                (folder / 'results' / f'benchmark-result-{leg}').mkdir(parents=True)
            environment = dict(os.environ, PR_NUMBER='7', CHANGE_SHA=HEAD, BASE_SHA=MAIN[0],
                               RUN_URL='https://example.test/run', EXPECTED_RUNS='3',
                               EXPECTED_LABELS='a-chrome,b-chrome,c-chrome', SUITE=suite,
                               NOTES='c-chrome did not run.', SCENARIOS=json.dumps(scenarios),
                               GITHUB_STEP_SUMMARY=str(folder / 'summary'), GITHUB_OUTPUT=str(folder / 'output'))
            result = subprocess.run(['bash', '-e', '-c', textwrap.dedent(body)], cwd=folder, env=environment,
                                    capture_output=True, text=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            return ((folder / 'output').read_text(), (folder / 'report.md').read_text(),
                    (folder / 'comment.md').read_text())

    SCENARIOS = [{'name': 'still', 'title': 'Standing still', 'heading': 'Benchmark: Standing still'},
                 {'name': 'still-more', 'title': 'Standing longer', 'heading': 'Benchmark: Standing longer'},
                 {'name': 'none', 'title': 'Nothing ran', 'heading': 'Benchmark: Nothing ran'}]

    def test_a_suite_comments_a_table_of_every_scenario_on_every_laptop(self):
        output, report, comment = self.report('true', self.SCENARIOS,
                                              ['still--a-chrome', 'still-more--a-chrome', 'still-more--b-chrome'])
        self.assertEqual(output, 'status=0\n')
        self.assertEqual([line for line in report.splitlines() if line.startswith('## ')],
                         ['## Benchmark: Standing still', '## Benchmark: Standing longer', '## Benchmark: Nothing ran'])
        cell = '🔴 CPU average 6% slower<br>🟢 Peak memory 9% less'
        self.assertIn('| Scenario | Overall | a-chrome name | b-chrome name | c-chrome |', comment)
        # a scenario's name that starts another's does not take that one's legs
        self.assertIn(f'| Standing still | 🔴 CPU average regressed on A | {cell} | ⚠️ no results | ⚠️ no results |',
                      comment)
        self.assertIn(f'| Standing longer | 🔴 CPU average regressed on A | {cell} | {cell} | ⚠️ no results |', comment)
        self.assertIn('| Nothing ran | ⚠️ no data | ⚠️ no results | ⚠️ no results | ⚠️ no results |', comment)
        self.assertTrue(comment.rstrip().endswith('c-chrome did not run.'))

    def test_one_scenario_comments_its_report_and_no_data_is_status_2(self):
        output, report, comment = self.report('false', self.SCENARIOS[:1], ['still--a-chrome'])
        self.assertEqual((output, comment), ('status=0\n', report))
        output, _, comment = self.report('false', self.SCENARIOS[2:], [])
        self.assertEqual(output, 'status=2\n')
        self.assertIn('no data', comment)


class RegressionIssueTest(unittest.TestCase):
    """The regression job's step, run with a gh that records its calls and lists the given issues."""

    def step(self, report, issues=(), fail_list=False):
        source = (Path(__file__).parents[2] / '.github/workflows/bevy-explorer-benchmark.yml').read_text()
        step = source.split('      - name: Open or update the regression issue\n', 1)[1]
        body = step.split('        run: |\n', 1)[1].split('      - name:', 1)[0]
        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary)
            (folder / 'report').mkdir()
            (folder / 'report/report.md').write_text(report)
            (folder / 'issues.json').write_text(json.dumps(list(issues)))
            gh = folder / 'gh'
            gh.write_text(f'#!{sys.executable}\n' + textwrap.dedent("""\
                import json, os, sys
                from pathlib import Path
                folder = Path(os.environ['FIXTURE'])
                with open(folder / 'calls', 'a') as calls:
                    calls.write(json.dumps(sys.argv[1:]) + '\\n')
                if sys.argv[1:3] == ['issue', 'list']:
                    if os.environ.get('FAIL_LIST'):
                        sys.exit(1)
                    print((folder / 'issues.json').read_text())
                elif sys.argv[1:3] == ['issue', 'create']:
                    print('https://example.test/issues/9')
                """))
            gh.chmod(0o755)
            environment = dict(os.environ, PATH=f'{folder}{os.pathsep}{os.environ["PATH"]}', FIXTURE=str(folder),
                               TITLE='Main issue', CHANGE_DESCRIPTION='main at c', BASE_DESCRIPTION='release at e',
                               CHANGE_SHA='c' * 40, BASE_SHA='e' * 40,
                               RUN_URL='https://example.test/run', GITHUB_STEP_SUMMARY=str(folder / 'summary'),
                               FAIL_LIST='1' if fail_list else '')
            # As GitHub runs a step with `shell: bash`.
            result = subprocess.run(['bash', '--noprofile', '--norc', '-eo', 'pipefail', '-c', textwrap.dedent(body)], cwd=folder,
                                    env=environment, capture_output=True, text=True, timeout=10)
            calls = [json.loads(line) for line in (folder / 'calls').read_text().splitlines()] \
                if (folder / 'calls').exists() else []
            written = (folder / 'body.md').read_text() if (folder / 'body.md').exists() else ''
            return result, calls, written

    def test_no_regression_touches_no_issue(self):
        for line in ('**Overall: ✅ no significant changes**', '**Overall: 🟢 CPU average improved on A**'):
            with self.subTest(line=line):
                result, calls, _ = self.step(f'## Report\n\n{line}\n')
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(calls, [])

    def test_a_report_without_a_known_overall_line_fails(self):
        result, calls, _ = self.step('## Report\n\nNo headline here.\n')
        self.assertEqual(result.returncode, 1)
        self.assertIn('no Overall line', result.stdout)
        self.assertEqual(calls, [])

    def test_a_report_that_compared_nothing_fails(self):
        result, calls, _ = self.step('**Overall: ⚠️ nothing was compared — no Baseline run produced data**\n')
        self.assertEqual(result.returncode, 1)
        self.assertIn('Nothing was compared', result.stdout)
        self.assertEqual(calls, [])

    def test_a_regression_opens_the_issue_and_only_this_workflows_issue_is_updated(self):
        report = '**Overall: 🔴 GPU average regressed on A**\n'
        result, calls, written = self.step(report, [{'number': 3, 'title': 'Main issue (copy)'}])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('--author', calls[0])
        self.assertEqual(calls[0][calls[0].index('--author') + 1], 'app/github-actions')
        self.assertEqual(calls[1][:4], ['issue', 'create', '--title', 'Main issue'])
        self.assertIn(report, written)

        result, calls, _ = self.step(report, [{'number': 3, 'title': 'Main issue', 'body': 'older pair'}])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual([call[:3] for call in calls[1:]], [['issue', 'edit', '3'], ['issue', 'comment', '3']])

    def test_the_same_pair_regressed_again_updates_the_report_without_a_comment(self):
        report = '**Overall: 🔴 GPU average regressed on A**\n'
        _, _, written = self.step(report)
        result, calls, _ = self.step(report, [{'number': 3, 'title': 'Main issue', 'body': written}])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual([call[:3] for call in calls[1:]], [['issue', 'edit', '3']])

    def test_a_failed_issue_search_opens_no_second_issue(self):
        result, calls, _ = self.step('**Overall: 🔴 CPU average regressed on A**\n', fail_list=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual([call[:2] for call in calls], [['issue', 'list']])

    def test_a_report_too_long_for_an_issue_points_to_the_artifact(self):
        _, _, written = self.step('**Overall: 🔴 CPU average regressed on A**\n' + 'x' * 60001)
        self.assertIn('benchmark-report artifact', written)
        self.assertNotIn('x' * 100, written)


if __name__ == '__main__':
    unittest.main()
