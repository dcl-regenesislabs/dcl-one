"""Artifact consumers must wait on jobs, preserve provenance and reject partial releases."""
import importlib.util
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]


def module(name, path):
    spec = importlib.util.spec_from_file_location(name, ROOT / path)
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


ci = module('consumers', 'tooling/bevy-ci.py')
packages = module('headless_packages', 'apps/bevy-explorer/headless-packages.py')


def job(name, conclusion='success'):
    return {'name': name, 'status': 'completed', 'conclusion': conclusion}


class ConsumerTests(unittest.TestCase):
    def test_both_image_architectures_are_required(self):
        jobs = [job(name) for name in ci.IMAGES_JOBS]
        self.assertTrue(ci.consumer_ready(jobs, 'images'))
        for bad in [jobs[:1], jobs + jobs[:1], [jobs[0], job(jobs[1]['name'], 'skipped')],
                    [jobs[0], job(jobs[1]['name'], 'failure')]]:
            with self.subTest(jobs=bad), self.assertRaises(ValueError):
                ci.consumer_ready(bad, 'images')

    def test_unselected_consumers_do_not_publish(self):
        self.assertFalse(ci.consumer_ready([], 'images'))
        self.assertFalse(ci.consumer_ready([job(name, 'skipped') for name in ci.IMAGES_JOBS], 'images'))
        self.assertFalse(ci.consumer_ready([job('Headless packages', 'skipped')], 'headless'))

    def test_headless_requires_three_platforms_and_the_tested_linux_producer(self):
        jobs = [job(name) for name in ci.HEADLESS_JOBS]
        with self.assertRaises(ValueError):
            ci.consumer_ready(jobs, 'headless')
        jobs.append(job(ci.PRODUCERS['headless']))
        self.assertTrue(ci.consumer_ready(jobs, 'headless'))
        jobs[-1]['conclusion'] = 'failure'
        with self.assertRaises(ValueError):
            ci.consumer_ready(jobs, 'headless')

    def test_the_optional_arm64_lane_never_decides_headless_publication(self):
        required = [job(name) for name in ci.HEADLESS_JOBS] + [job(ci.PRODUCERS['headless'])]
        for outcome in ('success', 'failure', 'cancelled'):
            with self.subTest(outcome=outcome):
                self.assertTrue(ci.consumer_ready(required + [job(ci.HEADLESS_ARM64_JOB, outcome)], 'headless'))
        with self.assertRaises(ValueError):
            ci.consumer_ready(required + [job(ci.HEADLESS_ARM64_JOB)] * 2, 'headless')
        with self.assertRaises(ValueError):
            ci.consumer_ready(required[1:] + [job(ci.HEADLESS_ARM64_JOB)], 'headless')

    def test_callback_requires_all_expected_nonexpired_artifacts(self):
        run = {'id': 42, 'head_sha': 'a' * 40, 'run_attempt': 1}
        artifacts = [{'name': f'apis-sites-{kind}-{arch}', 'expired': False}
                     for kind in ('images', 'producer') for arch in ('amd64', 'arm64')]
        jobs = [job(name) for name in ci.IMAGES_JOBS]
        with patch.object(ci, 'run_jobs', return_value=jobs):
            for bad in (artifacts[:3], artifacts + artifacts[:1],
                        [*artifacts[:3], {**artifacts[3], 'expired': True}]):
                with self.subTest(artifacts=bad), patch.object(ci, 'api', return_value={
                        'total_count': len(bad), 'artifacts': bad}), self.assertRaises(ValueError):
                    ci.consumer_source(run, 'example/repo', 'images')
            with patch.object(ci, 'api', return_value={'total_count': 4, 'artifacts': artifacts}):
                self.assertTrue(ci.consumer_source(run, 'example/repo', 'images')['build'])

    def test_headless_artifacts_need_the_required_platforms_and_take_arm64_when_built(self):
        run = {'id': 42, 'head_sha': 'a' * 40, 'run_attempt': 1}
        artifact = lambda platform: {'name': f'bevy-headless-{platform}-{"a" * 40}', 'expired': False}
        required = [artifact(p) for p in ('linux-x64', 'darwin-x64', 'darwin-arm64', 'win32-x64')]
        jobs = [job(name) for name in ci.HEADLESS_JOBS] + [job(ci.PRODUCERS['headless'])]
        with patch.object(ci, 'run_jobs', return_value=jobs):
            for good in (required, required + [artifact('linux-arm64')]):
                with self.subTest(artifacts=good), patch.object(ci, 'api', return_value={
                        'total_count': len(good), 'artifacts': good}):
                    self.assertTrue(ci.consumer_source(run, 'example/repo', 'headless')['build'])
            for bad in (required[1:] + [artifact('linux-arm64')], required + [artifact('linux-arm64')] * 2):
                with self.subTest(artifacts=bad), patch.object(ci, 'api', return_value={
                        'total_count': len(bad), 'artifacts': bad}), self.assertRaises(ValueError):
                    ci.consumer_source(run, 'example/repo', 'headless')


class PlatformPackageTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.launcher = self.root / 'package.json'
        self.package = json.loads((ROOT / 'rendering/bevy-explorer/source/deploy/headless/launcher/package.json').read_text())
        self.launcher.write_text(json.dumps(self.package))
        self.names = list(self.package['optionalDependencies'])

    def archive(self, name, version='0.1.0-42.commit-aaaaaaa', filename=None):
        body = json.dumps({'name': name, 'version': version}).encode()
        with tarfile.open(self.root / (filename or name.split('/')[-1] + '.tgz'), 'w:gz') as tar:
            member = tarfile.TarInfo('package/package.json')
            member.size = len(body)
            tar.addfile(member, io.BytesIO(body))

    def test_uses_built_version_instead_of_callback_revision(self):
        for name in self.names:
            self.archive(name)
        self.assertEqual(packages.pin_launcher(self.root, self.launcher, "a" * 40), '0.1.0-42.commit-aaaaaaa')
        result = json.loads(self.launcher.read_text())
        self.assertEqual(result['commit'], 'a' * 40)
        self.assertEqual(set(result['optionalDependencies'].values()), {'0.1.0-42.commit-aaaaaaa'})

    def test_other_revision_does_not_modify_the_launcher(self):
        before = self.launcher.read_text()
        for name in self.names:
            self.archive(name)
        with self.assertRaises(ValueError):
            packages.pin_launcher(self.root, self.launcher, 'b' * 40)
        self.assertEqual(self.launcher.read_text(), before)

    def test_a_missing_arm64_package_is_left_out_of_the_launcher(self):
        arm64 = self.package['name'] + '-linux-arm64'
        for name in self.names:
            if name != arm64:
                self.archive(name)
        packages.pin_launcher(self.root, self.launcher, "a" * 40)
        result = json.loads(self.launcher.read_text())
        self.assertEqual(set(result['optionalDependencies']), set(self.names) - {arm64})

    def test_an_unpublished_arm64_package_is_left_out_of_the_launcher(self):
        arm64 = self.package['name'] + '-linux-arm64'
        for name in self.names:
            self.archive(name)
        packages.pin_launcher(self.root, self.launcher, "a" * 40)
        pinned = self.launcher.read_text()
        with self.assertRaises(ValueError):
            packages.pin_launcher(self.root, self.launcher, "a" * 40, [self.package['name'] + '-linux-x64'])
        self.assertEqual(self.launcher.read_text(), pinned)
        packages.pin_launcher(self.root, self.launcher, "a" * 40, [arm64])
        result = json.loads(self.launcher.read_text())
        self.assertEqual(result['optionalDependencies'],
                         {name: '0.1.0-42.commit-aaaaaaa' for name in self.names if name != arm64})

    def test_partial_mixed_or_duplicate_archives_never_modify_launcher(self):
        original = self.launcher.read_text()
        for name in self.names[:-1]:
            self.archive(name)
        with self.assertRaises(ValueError):
            packages.pin_launcher(self.root, self.launcher, "a" * 40)
        self.archive(self.names[-1], '0.1.0-other')
        with self.assertRaises(ValueError):
            packages.pin_launcher(self.root, self.launcher, "a" * 40)
        self.archive(self.names[-1])
        self.archive(self.names[0], filename='duplicate.tgz')
        with self.assertRaises(ValueError):
            packages.pin_launcher(self.root, self.launcher, "a" * 40)
        self.assertEqual(self.launcher.read_text(), original)


if __name__ == '__main__':
    unittest.main()
