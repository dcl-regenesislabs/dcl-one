"""Publication guards are evaluated before contacting the registry."""
import importlib.util
import io
import json
import re
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location('image_publish', Path(__file__).parents[1] / 'image-publish.py')
publish = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(publish)


class PublicationTest(unittest.TestCase):
    def test_gateway_uses_its_own_artifacts_and_publishes_both_architectures(self):
        self.check_own_component('gateway')

    def test_multiplayer_uses_its_own_artifacts_and_publishes_both_architectures(self):
        self.check_own_component('multiplayer')

    def test_scene_insights_uses_its_own_artifacts_and_publishes_both_architectures(self):
        self.check_own_component('scene-insights')

    def check_own_component(self, component):
        sha = 'a' * 40
        variable = f'QUAY_{component.upper().replace("-", "_")}_REPOSITORY'
        env = {'GITHUB_SHA': sha, 'GITHUB_REF': 'refs/heads/main',
               variable: f'quay.io/example/dcl-one-{component}',
               'QUAY_USERNAME': 'example+test', 'QUAY_TOKEN': 'test-only'}

        def command(*args, **kwargs):
            output = ''
            if args[:2] == ('skopeo', 'inspect'):
                arch = 'arm64' if '-arm64-' in args[3] else 'amd64'
                self.assertEqual(args[3],
                    f'docker-archive:/archives/{component}-image-linux-{arch}-{sha}/image.tar.gz')
                output = json.dumps({'architecture': arch, 'os': 'linux', 'config': {'Labels': {
                    'org.opencontainers.image.revision': sha}}})
            elif args[:2] == ('skopeo', 'copy'):
                Path(args[args.index('--digestfile') + 1]).write_text('sha256:' + '1' * 64)
            elif args[:4] == ('docker', 'buildx', 'imagetools', 'inspect'):
                output = json.dumps({'manifests': [
                    {'platform': {'os': 'linux', 'architecture': arch}} for arch in ('amd64', 'arm64')]})
            return subprocess.CompletedProcess(args, 0, stdout=output)

        with patch.dict(publish.os.environ, env, clear=True), \
                patch('sys.argv', ['image-publish.py', '/archives', '--component', component]), \
                patch.object(publish, 'run', side_effect=command) as commands, \
                patch('sys.stdout', new_callable=io.StringIO):
            publish.main()
        calls = [call.args for call in commands.call_args_list]
        self.assertTrue(all(call[:2] == ('skopeo', 'inspect') for call in calls[:2]))
        copies = [call for call in calls if call[:2] == ('skopeo', 'copy')]
        self.assertEqual([call[-1] for call in copies], [
            f'docker://quay.io/example/dcl-one-{component}:sha-{sha}-{arch}' for arch in ('amd64', 'arm64')])
        indexes = [call for call in calls if call[:4] == ('docker', 'buildx', 'imagetools', 'create')]
        self.assertEqual(len(indexes), 1)
        self.assertIn(f'quay.io/example/dcl-one-{component}:main', indexes[0])
        self.assertIn(f'quay.io/example/dcl-one-{component}:sha-{sha}', indexes[0])

    def test_scene_supervisor_publishes_both_architectures_to_its_own_repository(self):
        sha = 'b' * 40
        env = {'GITHUB_SHA': sha, 'GITHUB_REF': 'refs/heads/main',
               'QUAY_SCENE_SUPERVISOR_REPOSITORY': 'quay.io/example/dcl-one-scene-supervisor',
               'QUAY_USERNAME': 'example+test', 'QUAY_TOKEN': 'test-only'}

        def command(*args, **kwargs):
            output = ''
            if args[:2] == ('skopeo', 'inspect'):
                arch = 'arm64' if '-arm64-' in args[3] else 'amd64'
                self.assertEqual(args[3],
                    f'docker-archive:/archives/scene-supervisor-image-linux-{arch}-{sha}/image.tar.gz')
                output = json.dumps({'architecture': arch, 'os': 'linux', 'config': {'Labels': {
                    'org.opencontainers.image.revision': sha}}})
            elif args[:2] == ('skopeo', 'copy'):
                Path(args[args.index('--digestfile') + 1]).write_text('sha256:' + '2' * 64)
            elif args[:4] == ('docker', 'buildx', 'imagetools', 'inspect'):
                output = json.dumps({'manifests': [
                    {'platform': {'os': 'linux', 'architecture': arch}} for arch in ('amd64', 'arm64')]})
            return subprocess.CompletedProcess(args, 0, stdout=output)

        with patch.dict(publish.os.environ, env, clear=True), \
                patch('sys.argv', ['image-publish.py', '/archives', '--component', 'scene-supervisor']), \
                patch.object(publish, 'run', side_effect=command) as commands, \
                patch('sys.stdout', new_callable=io.StringIO):
            publish.main()
        calls = [call.args for call in commands.call_args_list]
        copies = [call for call in calls if call[:2] == ('skopeo', 'copy')]
        self.assertEqual([call[-1] for call in copies], [
            f'docker://quay.io/example/dcl-one-scene-supervisor:sha-{sha}-{arch}' for arch in ('amd64', 'arm64')])
        indexes = [call for call in calls if call[:4] == ('docker', 'buildx', 'imagetools', 'create')]
        self.assertEqual(len(indexes), 1)
        self.assertIn('quay.io/example/dcl-one-scene-supervisor:main', indexes[0])

    def test_apis_and_sites_publish_both_architectures_from_renamed_artifacts(self):
        sha = 'a' * 40
        env = {'GITHUB_SHA': sha, 'GITHUB_REF': 'refs/heads/main',
               'QUAY_APIS_REPOSITORY': 'quay.io/example/dcl-one-apis',
               'QUAY_SITES_REPOSITORY': 'quay.io/example/dcl-one-sites',
               'QUAY_USERNAME': 'example+test', 'QUAY_TOKEN': 'test-only'}

        def command(*args, **kwargs):
            output = ''
            if args[:2] == ('skopeo', 'inspect'):
                arch = 'arm64' if '/apis-sites-images-arm64/' in args[3] else 'amd64'
                output = json.dumps({'architecture': arch, 'os': 'linux', 'config': {'Labels': {
                    'org.opencontainers.image.revision': sha}}})
            elif args[:2] == ('skopeo', 'copy'):
                Path(args[args.index('--digestfile') + 1]).write_text('sha256:' + '1' * 64)
            elif args[:4] == ('docker', 'buildx', 'imagetools', 'inspect'):
                output = json.dumps({'manifests': [
                    {'platform': {'os': 'linux', 'architecture': arch}} for arch in ('amd64', 'arm64')]})
            return subprocess.CompletedProcess(args, 0, stdout=output)

        with patch.dict(publish.os.environ, env, clear=True), \
                patch('sys.argv', ['image-publish.py', '/archives']), \
                patch.object(publish, 'run', side_effect=command) as commands, \
                patch('sys.stdout', new_callable=io.StringIO):
            publish.main()
        calls = [call.args for call in commands.call_args_list]
        components = ('apis', 'sites', 'sites-polygon-credits')
        expected_archives = [
            f'docker-archive:/archives/apis-sites-images-{arch}/{component}.tar.gz'
            for component in components for arch in ('amd64', 'arm64')]
        self.assertEqual([call[3] for call in calls[:6]], expected_archives)
        self.assertTrue(all(call[:3] == ('skopeo', 'inspect', '--config') for call in calls[:6]))
        copies = [call for call in calls if call[:2] == ('skopeo', 'copy')]
        self.assertEqual([call[-2] for call in copies], expected_archives)
        # The Polygon credits variant goes to the Sites repository under its own tags only.
        self.assertEqual([call[-1] for call in copies], [
            f'docker://quay.io/example/dcl-one-{repo}:sha-{sha}{suffix}-{arch}'
            for repo, suffix in (('apis', ''), ('sites', ''), ('sites', '-polygon-credits'))
            for arch in ('amd64', 'arm64')])
        indexes = [call for call in calls if call[:4] == ('docker', 'buildx', 'imagetools', 'create')]
        self.assertEqual(len(indexes), 3)
        # Every per-architecture copy lands before the first moving tag is created.
        last_copy = max(i for i, call in enumerate(calls) if call[:2] == ('skopeo', 'copy'))
        first_index = min(i for i, call in enumerate(calls) if call[:4] == ('docker', 'buildx', 'imagetools', 'create'))
        self.assertLess(last_copy, first_index)
        for component, index in zip(('apis', 'sites'), indexes):
            self.assertIn(f'quay.io/example/dcl-one-{component}:main', index)
            self.assertIn(f'quay.io/example/dcl-one-{component}:sha-{sha}', index)
        variant = indexes[2]
        self.assertIn('quay.io/example/dcl-one-sites:main-polygon-credits', variant)
        self.assertIn(f'quay.io/example/dcl-one-sites:sha-{sha}-polygon-credits', variant)
        self.assertNotIn('quay.io/example/dcl-one-sites:main', variant)
        self.assertNotIn(f'quay.io/example/dcl-one-sites:sha-{sha}', variant)

    def test_bevy_web_validates_both_archives_against_the_source_run_revision(self):
        sha = 'a' * 40
        env = {'GITHUB_SHA': 'b' * 40, 'GITHUB_REF': 'refs/heads/main',
               'QUAY_BEVY_EXPLORER_WEB_REPOSITORY': 'quay.io/example/bevy-web',
               'QUAY_USERNAME': 'example+test', 'QUAY_TOKEN': 'test-only'}

        def inspect(*args, **kwargs):
            self.assertEqual(args[:3], ('skopeo', 'inspect', '--config'))
            arch = 'arm64' if '-arm64-' in args[3] else 'amd64'
            self.assertIn(f'bevy-explorer-web-image-linux-{arch}-{sha}/image.tar.gz', args[3])
            config = {'architecture': arch, 'os': 'linux', 'config': {'Labels': {
                'org.opencontainers.image.revision': sha if arch == 'amd64' else 'c' * 40}}}
            return subprocess.CompletedProcess(args, 0, stdout=json.dumps(config))

        with patch.dict(publish.os.environ, env, clear=True), patch('sys.argv',
                ['image-publish.py', '/archives', '--component', 'bevy-explorer-web', '--revision', sha]), \
                patch.object(publish, 'run', side_effect=inspect) as commands:
            with self.assertRaisesRegex(ValueError, 'revision does not match'):
                publish.main()
        self.assertEqual(commands.call_count, 2)

    def test_headless_publishes_verified_main_artifacts_when_default_branch_is_dev(self):
        sha = 'a' * 40
        env = {'GITHUB_SHA': 'b' * 40, 'GITHUB_REF': 'refs/heads/dev',
               'QUAY_BEVY_EXPLORER_HEADLESS_REPOSITORY': 'quay.io/example/bevy-headless',
               'QUAY_USERNAME': 'example+test', 'QUAY_TOKEN': 'test-only'}
        # ARM64 is optional for headless: published when its tested archive exists, never awaited
        for arches in (('amd64', 'arm64'), ('amd64',)):
            with self.subTest(arches=arches), tempfile.TemporaryDirectory() as root:
                for arch in arches:
                    archive = Path(root) / f'bevy-explorer-headless-image-linux-{arch}-{sha}' / 'image.tar.gz'
                    archive.parent.mkdir()
                    archive.write_bytes(b'')

                def command(*args, **kwargs):
                    output = ''
                    if args[:2] == ('skopeo', 'inspect'):
                        arch = 'arm64' if '-linux-arm64-' in args[-1] else 'amd64'
                        output = json.dumps({'architecture': arch, 'os': 'linux', 'config': {'Labels': {
                            'org.opencontainers.image.revision': sha}}})
                    elif args[:2] == ('skopeo', 'copy'):
                        Path(args[args.index('--digestfile') + 1]).write_text('sha256:' + '1' * 64)
                    elif args[:4] == ('docker', 'buildx', 'imagetools', 'inspect'):
                        output = json.dumps({'manifests': [{'platform': {'os': 'linux', 'architecture': arch}}
                                                           for arch in arches]})
                    return subprocess.CompletedProcess(args, 0, stdout=output)

                with patch.dict(publish.os.environ, env, clear=True), patch('sys.argv',
                        ['image-publish.py', root, '--component', 'bevy-explorer-headless',
                         '--revision', sha, '--ref', 'refs/heads/main']), \
                        patch.object(publish, 'run', side_effect=command) as commands, \
                        patch('sys.stdout', new_callable=io.StringIO):
                    publish.main()
                copies = [call.args for call in commands.call_args_list if call.args[:2] == ('skopeo', 'copy')]
                self.assertEqual([copy[-1] for copy in copies],
                                 [f'docker://quay.io/example/bevy-headless:sha-{sha}-{arch}' for arch in arches])
                indexes = [call.args for call in commands.call_args_list
                           if call.args[:4] == ('docker', 'buildx', 'imagetools', 'create')]
                self.assertIn('quay.io/example/bevy-headless:main', indexes[0])
                self.assertIn(f'quay.io/example/bevy-headless:sha-{sha}', indexes[0])

    def test_profile_images_publishes_arm64_alone_and_refuses_another_platform(self):
        sha = 'c' * 40
        env = {'GITHUB_SHA': sha, 'GITHUB_REF': 'refs/heads/main',
               'QUAY_PROFILE_IMAGES_REPOSITORY': 'quay.io/example/dcl-one-profile-images',
               'QUAY_USERNAME': 'example+test', 'QUAY_TOKEN': 'test-only'}
        for published, error in ((('arm64',), None), (('amd64', 'arm64'), 'unexpected platforms')):
            def command(*args, **kwargs):
                output = ''
                if args[:2] == ('skopeo', 'inspect'):
                    self.assertEqual(args[3],
                        f'docker-archive:/archives/profile-images-image-linux-arm64-{sha}/image.tar.gz')
                    output = json.dumps({'architecture': 'arm64', 'os': 'linux', 'config': {'Labels': {
                        'org.opencontainers.image.revision': sha}}})
                elif args[:2] == ('skopeo', 'copy'):
                    Path(args[args.index('--digestfile') + 1]).write_text('sha256:' + '3' * 64)
                elif args[:4] == ('docker', 'buildx', 'imagetools', 'inspect'):
                    output = json.dumps({'manifests': [
                        {'platform': {'os': 'linux', 'architecture': arch}} for arch in published]})
                return subprocess.CompletedProcess(args, 0, stdout=output)

            with self.subTest(published=published), patch.dict(publish.os.environ, env, clear=True), \
                    patch('sys.argv', ['image-publish.py', '/archives', '--component', 'profile-images']), \
                    patch.object(publish, 'run', side_effect=command) as commands, \
                    patch('sys.stdout', new_callable=io.StringIO):
                if error:
                    with self.assertRaisesRegex(ValueError, error):
                        publish.main()
                    continue
                publish.main()
                calls = [call.args for call in commands.call_args_list]
                copies = [call for call in calls if call[:2] == ('skopeo', 'copy')]
                self.assertEqual([call[-1] for call in copies],
                                 [f'docker://quay.io/example/dcl-one-profile-images:sha-{sha}-arm64'])
                indexes = [call for call in calls if call[:4] == ('docker', 'buildx', 'imagetools', 'create')]
                self.assertEqual(len(indexes), 1)
                self.assertIn('quay.io/example/dcl-one-profile-images:main', indexes[0])
                self.assertIn(f'quay.io/example/dcl-one-profile-images:sha-{sha}', indexes[0])
                self.assertIn(f'quay.io/example/dcl-one-profile-images@sha256:{"3" * 64}', indexes[0])

    def test_only_headless_arm64_is_optional(self):
        with tempfile.TemporaryDirectory() as root:
            self.assertEqual(publish.platforms(Path(root), 'bevy-explorer-web', 'a' * 40), ('amd64', 'arm64'))
            self.assertEqual(publish.platforms(Path(root), 'bevy-explorer-headless', 'a' * 40), ('amd64',))

    def test_the_polygon_credits_variant_settles_through_the_manager_the_server_guards(self):
        # One address in two languages: the Sites variant's build input (infra/containers/images.nix)
        # must be the manager the server guards on Polygon (policy_entry.rs DCL_ONE_POLYGON_MANAGER).
        root = Path(__file__).parents[2]
        images = (root / 'infra/containers/images.nix').read_text()
        policy = (root / 'services/catalyst/shop/src/policy_entry.rs').read_text()
        built = re.search(r'shopSettlement = \{ chainId = (\d+); creditsManager = "(0x[0-9a-f]{40})"; \}', images)
        guarded = re.search(r'pub const DCL_ONE_POLYGON_MANAGER: Address =\s*address!\("(0x[0-9a-f]{40})"\)', policy)
        self.assertIsNotNone(built, 'the variant names no settlement in images.nix')
        self.assertIsNotNone(guarded, 'policy_entry.rs names no DCL_ONE_POLYGON_MANAGER')
        self.assertEqual(built.group(1), '137')
        self.assertEqual(built.group(2), guarded.group(1))

    def test_repositories_cannot_redirect_credentials_or_supply_a_tag(self):
        self.assertEqual(publish.repository('quay.io/example/foundation-sites'), 'quay.io/example/foundation-sites')
        for value in ('', 'example/foundation', 'other.invalid/org/repo',
                      'quay.io/example/repo:main', 'quay.io/example/repo@sha256:abc'):
            with self.subTest(repository=value), self.assertRaises(ValueError):
                publish.repository(value)

    def test_publication_tags_bind_to_commit_and_branch_or_release(self):
        sha = 'a' * 40
        self.assertEqual(publish.release_tags(sha, 'refs/heads/main'), [f'sha-{sha}', 'main'])
        self.assertEqual(publish.release_tags(sha, 'refs/tags/v1.2.3'), [f'sha-{sha}', 'v1.2.3'])
        for ref in ('refs/pull/1/merge', 'refs/heads/dev', 'refs/heads/feature', 'refs/tags/v1/bad', 'refs/tags/release'):
            with self.subTest(ref=ref), self.assertRaises(ValueError):
                publish.release_tags(sha, ref)
        with self.assertRaises(ValueError):
            publish.release_tags('short', 'refs/heads/main')
        # A release named like a variant tag would publish over another release's variant, and a
        # suffixed tag must fit in 128 characters: both are refused before any registry write.
        with self.assertRaisesRegex(ValueError, 'variant suffix'):
            publish.release_tags(sha, 'refs/tags/v1.2-polygon-credits')
        longest = 'v' + '1' * 127
        with self.assertRaisesRegex(ValueError, 'too long'):
            publish.release_tags(sha, f'refs/tags/{longest}')
        fits = 'v' + '1' * (127 - len('-polygon-credits'))
        self.assertEqual(publish.release_tags(sha, f'refs/tags/{fits}'), [f'sha-{sha}', fits])

    def test_invalid_last_archive_prevents_every_registry_write(self):
        sha = 'a' * 40
        env = {'GITHUB_SHA': sha, 'GITHUB_REF': 'refs/heads/main',
               'QUAY_APIS_REPOSITORY': 'quay.io/example/apis',
               'QUAY_SITES_REPOSITORY': 'quay.io/example/sites',
               'QUAY_USERNAME': 'example+test', 'QUAY_TOKEN': 'test-only'}

        def inspect(*args, **kwargs):
            self.assertEqual(args[:3], ('skopeo', 'inspect', '--config'))
            arch = 'arm64' if 'apis-sites-images-arm64' in args[3] else 'amd64'
            revision = 'b' * 40 if args[3].endswith('apis-sites-images-arm64/sites.tar.gz') else sha
            config = {'architecture': arch, 'os': 'linux',
                      'config': {'Labels': {'org.opencontainers.image.revision': revision}}}
            return subprocess.CompletedProcess(args, 0, stdout=json.dumps(config))

        with patch.dict(publish.os.environ, env, clear=True), \
                patch('sys.argv', ['image-publish.py', '/test-archives']), \
                patch.object(publish, 'run', side_effect=inspect) as commands:
            with self.assertRaisesRegex(ValueError, 'revision does not match'):
                publish.main()
        self.assertEqual(commands.call_count, 4)
