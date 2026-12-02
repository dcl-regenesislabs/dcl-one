"""APT mirror replacement preserves signed sources and fails on install errors."""
from contextlib import redirect_stderr, redirect_stdout
import importlib.util
from io import StringIO
import os
from pathlib import Path, PurePosixPath
import socket
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import MagicMock, patch

SPEC = importlib.util.spec_from_file_location(
    'bevy_linux_deps', Path(__file__).resolve().parents[2] / 'apps/bevy-explorer/install-linux-deps.py')
deps = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(deps)


class LinuxDependenciesTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        (self.root / 'sources.list.d').mkdir()
        (self.root / 'apt.conf.d').mkdir()
        getaddrinfo = patch.object(deps.socket, 'getaddrinfo', return_value=[])
        self.getaddrinfo = getaddrinfo.start()
        self.addCleanup(getaddrinfo.stop)

    def test_legacy_and_deb822_sources_keep_suites_components_and_signing_keys(self):
        fixtures = {
            'sources.list': 'deb [arch=amd64 signed-by=/usr/share/keyrings/ubuntu-archive-keyring.gpg] '
                            'http://azure.archive.ubuntu.com/ubuntu/ jammy-updates main universe\n',
            'sources.list.d/ubuntu.sources': 'Types: deb\nURIs: https://azure.archive.ubuntu.com/ubuntu\n'
                                            'Suites: noble noble-updates\nComponents: main universe\n'
                                            'Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n',
        }
        for name, original in fixtures.items():
            (self.root / name).write_text(original)
        deps.configure(self.root)
        for name, original in fixtures.items():
            expected = original.replace('http://azure.archive.ubuntu.com', 'https://archive.ubuntu.com')
            expected = expected.replace('https://azure.archive.ubuntu.com', 'https://archive.ubuntu.com')
            self.assertEqual((self.root / name).read_text(), expected)
        deps.configure(self.root)
        self.assertEqual((self.root / 'sources.list.d/ubuntu.sources').read_text(), expected)

    def test_security_ports_and_third_party_sources_are_unchanged(self):
        original = ('deb http://security.ubuntu.com/ubuntu noble-security main\n'
                    'deb http://ports.ubuntu.com/ubuntu-ports noble main\n'
                    'deb https://example.invalid/azure.archive.ubuntu.com/ubuntu noble main\n'
                    'deb https://azure.archive.ubuntu.com/ubuntu-unrelated noble main\n')
        path = self.root / 'sources.list.d/other.list'
        path.write_text(original)
        deps.configure(self.root)
        self.assertEqual(path.read_text(), original)

    def test_hosted_runner_mirror_indirection_keeps_priorities_and_source_definitions(self):
        # actions/runner-images c87f6f63 configure-apt-sources.sh uses this list
        # from both Jammy's legacy source and Noble's deb822 source.
        mirrors = ('http://azure.archive.ubuntu.com/ubuntu/\tpriority:1\n'
                   'https://archive.ubuntu.com/ubuntu/\tpriority:2\n'
                   'https://security.ubuntu.com/ubuntu/\tpriority:3\n')
        fixtures = {
            'sources.list': 'deb mirror+file:/etc/apt/apt-mirrors.txt jammy main universe\n',
            'sources.list.d/ubuntu.sources': 'Types: deb\nURIs: mirror+file:/etc/apt/apt-mirrors.txt\n'
                                            'Suites: noble noble-updates\nComponents: main universe\n'
                                            'Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n',
        }
        for name, content in fixtures.items():
            (self.root / name).write_text(content)
        path = self.root / 'apt-mirrors.txt'
        path.write_text(mirrors)
        for _ in range(2):
            deps.configure(self.root)
            self.assertEqual(path.read_text(),
                             'https://archive.ubuntu.com/ubuntu/\tpriority:1\n'
                             'https://archive.ubuntu.com/ubuntu/\tpriority:2\n'
                             'https://security.ubuntu.com/ubuntu/\tpriority:3\n')
            for name, content in fixtures.items():
                self.assertEqual((self.root / name).read_text(), content)

    def apt_process(self, stderr='', returncode=0):
        apt = MagicMock()
        apt.__enter__.return_value = apt
        apt.stderr = iter(stderr.splitlines(keepends=True))
        apt.wait.return_value = returncode
        return apt

    def test_archive_transfer_failure_retries_a_fresh_update_before_install(self):
        mirrors = self.root / 'apt-mirrors.txt'
        archive = 'https://archive.ubuntu.com/ubuntu/\tpriority:1'
        mirrors.write_text(archive)
        failure = self.apt_process(
            f'E: Failed to fetch mirror+file:{mirrors}/dists/noble/InRelease  '
            'Could not wait for server fd - select (11: Resource temporarily unavailable)\n'
            'E: Some index files failed to download. They have been ignored, or old ones used instead.\n', 100)
        with (patch.object(deps.subprocess, 'Popen', side_effect=[
                failure, self.apt_process(), self.apt_process()]) as spawn,
              patch.object(deps.subprocess, 'run') as install):
            deps.install(['clang'], self.root)
        first, retry, download = spawn.call_args_list
        self.assertEqual(first.args[0], retry.args[0])
        self.assertIn('--download-only', download.args[0])
        self.assertIn('--no-download', install.call_args.args[0])
        self.assertEqual(mirrors.read_text().splitlines(),
                         [deps.FALLBACK_MIRROR + '\tpriority:0', archive])

    def test_package_transfer_failure_refreshes_indexes_before_retrying_download(self):
        mirrors = self.root / 'apt-mirrors.txt'
        mirrors.write_text('https://archive.ubuntu.com/ubuntu/\n')
        failure = self.apt_process(
            'E: Failed to fetch https://security.ubuntu.com/ubuntu/pool/main/a/a.deb  '
            'Could not wait for server fd - select (11: Resource temporarily unavailable)\n'
            f'E: Failed to fetch mirror+file:{mirrors}/pool/main/b/b.deb  Connection failed\n'
            'E: Some files failed to download\n', 100)
        with (patch.object(deps.subprocess, 'Popen', side_effect=[
                self.apt_process(), failure, self.apt_process(), self.apt_process()]) as spawn,
              patch.object(deps.subprocess, 'run') as install):
            deps.install(['clang'], self.root)
        update, download, fresh, retry = spawn.call_args_list
        self.assertEqual(update.args[0], fresh.args[0])
        self.assertEqual(download.args[0], retry.args[0])
        self.assertTrue(mirrors.read_text().startswith(deps.FALLBACK_MIRROR + '\tpriority:0'))
        install.assert_called_once()

    def test_a_fatal_error_vetoes_retry_even_if_followed_by_many_warnings(self):
        mirrors = self.root / 'apt-mirrors.txt'
        archive = 'https://archive.ubuntu.com/ubuntu/\n'
        mirrors.write_text(archive)
        connection = f'E: Failed to fetch mirror+file:{mirrors}/dists/noble/InRelease  Connection failed\n'
        for error in ('E: Failed to fetch https://example.org/a.deb  Connection failed\n',
                      'E: Failed to fetch https://security.ubuntu.com/ubuntu/a.deb  Hash Sum mismatch\n',
                      'E: The repository does not have a Release file.\n',
                      'E: Failed to fetch https://security.ubuntu.com/ubuntu/a.deb  404 Not Found\n',
                      'E: Failed to fetch https://security.ubuntu.com/ubuntu/a.deb  Invalid signature\n',
                      'E: Failed to fetch https://security.ubuntu.com/ubuntu/a.deb  Could not handshake: Error in the certificate verification\n'):
            with self.subTest(error=error):
                failure = self.apt_process(error + 'W: Delayed item\n' * 1000 + connection, 100)
                with (patch.object(deps.subprocess, 'Popen', return_value=failure) as spawn,
                      patch.object(deps.subprocess, 'run') as install, redirect_stderr(StringIO())):
                    with self.assertRaises(subprocess.CalledProcessError):
                        deps.install(['clang'], self.root)
                spawn.assert_called_once()
                install.assert_not_called()
                self.assertEqual(mirrors.read_text(), archive)

    def test_stderr_is_forwarded_before_apt_exits(self):
        mirrors = self.root / 'apt-mirrors.txt'
        warnings = 'W: Delayed item\n'
        apt = self.apt_process(warnings)
        with redirect_stderr(StringIO()) as stderr:
            def wait():
                self.assertEqual(stderr.getvalue(), warnings)
                return 0
            apt.wait.side_effect = wait
            with patch.object(deps.subprocess, 'Popen', return_value=apt):
                deps.run_transfer(['apt-get', 'update'], {}, mirrors)

    def test_failed_fallback_update_never_installs(self):
        mirrors = self.root / 'apt-mirrors.txt'
        mirrors.write_text('https://archive.ubuntu.com/ubuntu/\n')
        failure = f'E: Failed to fetch mirror+file:{mirrors}/dists/jammy/InRelease  Connection failed\n'
        with (patch.object(deps.subprocess, 'Popen', side_effect=[
                self.apt_process(failure, 100), self.apt_process(failure, 100)]) as spawn,
              patch.object(deps.subprocess, 'run') as install):
            with self.assertRaises(subprocess.CalledProcessError):
                deps.install(['clang'], self.root)
        self.assertEqual(spawn.call_count, 2)
        install.assert_not_called()

    def test_already_preferred_mirror_still_gets_one_fresh_retry(self):
        mirrors = self.root / 'apt-mirrors.txt'
        preferred = f'{deps.FALLBACK_MIRROR}\tpriority:0\n'
        mirrors.write_text(preferred)
        failure = f'E: Failed to fetch {deps.FALLBACK_MIRROR}pool/a.deb  503 Service Unavailable\n'
        with (patch.object(deps.subprocess, 'Popen', side_effect=[
                self.apt_process(failure, 100), self.apt_process(failure, 100)]) as spawn,
              patch.object(deps.subprocess, 'run') as install, redirect_stdout(StringIO()) as stdout):
            with self.assertRaises(subprocess.CalledProcessError):
                deps.install(['clang'], self.root)
        self.assertEqual(spawn.call_count, 2)
        install.assert_not_called()
        self.assertEqual(mirrors.read_text(), preferred)
        self.assertNotIn('Preferring', stdout.getvalue())

    def test_unresolvable_archive_tries_the_outside_mirror_first_once(self):
        self.getaddrinfo.side_effect = socket.gaierror(socket.EAI_AGAIN, 'Temporary failure in name resolution')
        path = self.root / 'apt-mirrors.txt'
        path.write_text('http://azure.archive.ubuntu.com/ubuntu/\tpriority:1\n'
                        'https://archive.ubuntu.com/ubuntu/\tpriority:2\n'
                        'https://security.ubuntu.com/ubuntu/\tpriority:3\n')
        for _ in range(2):
            deps.configure(self.root)
            self.assertEqual(path.read_text(),
                             'https://mirrors.edge.kernel.org/ubuntu/\tpriority:0\n'
                             'https://archive.ubuntu.com/ubuntu/\tpriority:1\n'
                             'https://archive.ubuntu.com/ubuntu/\tpriority:2\n'
                             'https://security.ubuntu.com/ubuntu/\tpriority:3\n')

    def test_successful_update_precedes_download_and_noninteractive_install(self):
        with (patch.object(deps.subprocess, 'Popen', side_effect=[
                self.apt_process(), self.apt_process()]) as spawn,
              patch.object(deps.subprocess, 'run') as install):
            deps.install(['clang', 'libavcodec-dev'], self.root)
        update, download = spawn.call_args_list
        self.assertEqual(update.args[0], ['apt-get', '-o', 'APT::Update::Error-Mode=any', 'update'])
        install_args = ['apt-get', 'install', '--yes', '--no-install-recommends']
        packages = ['clang', 'libavcodec-dev']
        self.assertEqual(download.args[0], [*install_args, '--download-only', *packages])
        self.assertEqual(install.call_args.args[0], [*install_args, '--no-download', *packages])
        self.assertTrue(update.kwargs['start_new_session'])
        self.assertTrue(download.kwargs['start_new_session'])
        self.assertTrue(install.call_args.kwargs['check'])
        self.assertNotIn('timeout', install.call_args.kwargs)
        for call in (*spawn.call_args_list, install.call_args):
            self.assertEqual(call.kwargs['env']['LC_ALL'], 'C')
            self.assertEqual(call.kwargs['env']['DEBIAN_FRONTEND'], 'noninteractive')
            self.assertEqual(call.kwargs['env']['NEEDRESTART_SUSPEND'], '1')

    def test_either_transfer_timeout_gets_one_fresh_update_and_download(self):
        mirrors = self.root / 'apt-mirrors.txt'
        for failed_step in (0, 1):
            with self.subTest(failed_step=failed_step):
                mirrors.write_text('https://archive.ubuntu.com/ubuntu/\n')
                expired = self.apt_process(returncode=-9)
                initial = [self.apt_process() for _ in range(failed_step)] + [expired]
                retry = [self.apt_process(), self.apt_process()]
                with (patch.object(deps.subprocess, 'Popen', side_effect=initial + retry) as spawn,
                      patch.object(deps.subprocess, 'run') as install,
                      patch.object(deps.os, 'killpg', create=True) as kill,
                      patch.object(deps.signal, 'SIGKILL', 9, create=True),
                      patch.object(deps, 'Timer') as timer, redirect_stderr(StringIO()) as stderr):
                    def expire_one_attempt():
                        if spawn.call_count == len(initial):
                            timer.call_args.args[1]()
                    timer.return_value.start.side_effect = expire_one_attempt
                    deps.install(['clang'], self.root)
                commands = [call.args[0] for call in spawn.call_args_list]
                self.assertEqual(len(commands), len(initial) + 2)
                self.assertEqual(commands[:len(initial)], commands[len(initial):2 * len(initial)])
                self.assertEqual([call.args[0] for call in timer.call_args_list], [600] * len(commands))
                self.assertTrue(all(call.kwargs['start_new_session'] for call in spawn.call_args_list))
                self.assertTrue(mirrors.read_text().startswith(deps.FALLBACK_MIRROR + '\tpriority:0'))
                kill.assert_called_once_with(expired.pid, 9)
                self.assertIn('exceeded 600s', stderr.getvalue())
                install.assert_called_once()

    def test_apt_transient_errors_include_reported_mirror_hostnames(self):
        for url, reason in (
                ('https://security.ubuntu.com/ubuntu/a.deb', 'Could not handshake: Error in the pull function.'),
                ('https://archive.ubuntu.com/ubuntu/a.deb', 'Error reading from server. Remote end closed connection'),
                ('http://us-east-2.ec2.archive.ubuntu.com/ubuntu/a.deb', '503  Service Unavailable'),
                ('https://archive.ubuntu.com/ubuntu/a.deb', '408  Request Timeout'),
                ('https://archive.ubuntu.com/ubuntu/a.deb', '429  Too Many Requests'),
                ('https://archive.ubuntu.com/ubuntu/a.deb', 'Unable to connect to archive.ubuntu.com:443:'),
                ('https://archive.ubuntu.com/ubuntu/a.deb',
                 'Cannot initiate the connection to archive.ubuntu.com:443 - connect (101: Network is unreachable)'),
                ('https://archive.ubuntu.com/ubuntu/a.deb', 'System error resolving archive.ubuntu.com:443'),
                ('https://archive.ubuntu.com/ubuntu/a.deb', 'Something wicked happened resolving archive.ubuntu.com:443')):
            with self.subTest(reason=reason):
                self.assertTrue(deps.ubuntu_transfer_failed(
                    f'E: Failed to fetch {url}  {reason}', self.root / 'apt-mirrors.txt'))

    def test_hosted_noble_mirror_503_diagnostic(self):
        diagnostic = ('E: Failed to fetch mirror+file:/etc/apt/apt-mirrors.txt/dists/noble-updates/InRelease'
                      '  503  Service Unavailable [IP: 52.15.158.54 80]')
        self.assertTrue(deps.ubuntu_transfer_failed(diagnostic, PurePosixPath('/etc/apt/apt-mirrors.txt')))

    def test_configuration_leaves_runner_apt_settings_in_place(self):
        config = self.root / 'apt.conf.d'
        defaults = config / 'zz-retries'
        defaults.write_text('Acquire::Retries "1";\n')
        deps.configure(self.root)
        self.assertEqual(list(config.iterdir()), [defaults])
        self.assertEqual(defaults.read_text(), 'Acquire::Retries "1";\n')

    def test_failed_update_never_installs_from_stale_indexes(self):
        with (patch.object(deps.subprocess, 'Popen', return_value=self.apt_process(returncode=100)) as spawn,
              patch.object(deps.subprocess, 'run') as install):
            with self.assertRaises(subprocess.CalledProcessError):
                deps.install(['clang'], self.root)
        spawn.assert_called_once()
        install.assert_not_called()

    def test_install_failure_is_not_retried(self):
        with (patch.object(deps.subprocess, 'Popen', side_effect=[
                self.apt_process(), self.apt_process()]) as spawn,
              patch.object(deps.subprocess, 'run', side_effect=subprocess.CalledProcessError(100, 'apt-get')) as install):
            with self.assertRaises(subprocess.CalledProcessError):
                deps.install(['clang'], self.root)
        self.assertEqual(spawn.call_count, 2)
        install.assert_called_once()

    @unittest.skipUnless(os.name == 'posix', 'requires Unix process groups')
    def test_download_deadline_cleans_up_a_lingering_helper_after_success(self):
        # The child inherits stderr and would otherwise keep the pipe open after APT exits.
        command = [sys.executable, '-c',
                   "import subprocess, sys; subprocess.Popen([sys.executable, '-c', "
                   "'import time; time.sleep(10)'])"]
        started = deps.time.monotonic()
        deps.run_transfer(command, os.environ, self.root / 'apt-mirrors.txt', timeout=2)
        self.assertLess(deps.time.monotonic() - started, 5)

    def test_interrupt_stops_the_process_group_for_either_transfer(self):
        for command in (['apt-get', 'update'], ['apt-get', 'install', '--download-only']):
            with self.subTest(command=command):
                apt = self.apt_process('APT progress\n')
                with (patch.object(deps.subprocess, 'Popen', return_value=apt),
                      patch.object(deps, 'print', side_effect=KeyboardInterrupt, create=True),
                      patch.object(deps.os, 'killpg', create=True) as kill,
                      patch.object(deps.signal, 'SIGKILL', 9, create=True)):
                    with self.assertRaises(KeyboardInterrupt):
                        deps.run_transfer(command, {}, self.root / 'apt-mirrors.txt')
                kill.assert_called_once_with(apt.pid, 9)


if __name__ == '__main__':
    unittest.main()
