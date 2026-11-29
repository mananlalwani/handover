#!/usr/bin/env python3
import os
from pathlib import Path
import runpy
import unittest
import tempfile
from types import SimpleNamespace
from unittest.mock import patch, Mock

ROOT = Path(__file__).resolve().parent.parent

class DevWorkflowTest(unittest.TestCase):
    def load(self): return runpy.run_path(str(ROOT/'scripts/handover-dev'),run_name='handover_dev_test')
    def test_installer_places_launcher_in_the_xdg_application_directory(self):
        module = self.load()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            data = root/'data'
            with patch.dict(module['install'].__globals__, {'CONFIG':root/'config','run':Mock()}), \
                patch.dict(os.environ, {'XDG_DATA_HOME':str(data)}), patch('pathlib.Path.home',return_value=root):
                module['install']()
            launcher = data/'applications/handover-dev.desktop'
            self.assertTrue(launcher.is_file(), 'App menus search the XDG applications directory')
            self.assertIn('Name=Handover Dev', launcher.read_text())
            self.assertTrue((data/'systemd/user/handoverd-dev.service').is_file())

    def test_profile_paths_and_build_feed_do_not_use_stable_state(self):
        module = self.load()
        env = module['environment']()
        self.assertEqual(env['HANDOVER_CHANNEL'], 'dev')
        for variable in ['XDG_STATE_HOME','XDG_CONFIG_HOME','XDG_DATA_HOME','XDG_CACHE_HOME']:
            self.assertTrue(env[variable].endswith('/handover-dev/profile'))
            self.assertNotEqual(env[variable], os.environ.get(variable))
        self.assertTrue(env['HANDOVER_DEV_BUILD_DIR'].endswith('/handover-dev/current'))
    def test_deploy_rejects_ambiguous_or_missing_devices_before_building(self):
        module = self.load()
        globals_ = module['deploy'].__globals__
        with patch.dict(globals_, {'build': Mock(side_effect=AssertionError('must not build'))}):
            for devices in ['List of devices attached\n', 'List of devices attached\none\tdevice\ntwo\tdevice\n']:
                with patch('subprocess.check_output', return_value=devices):
                    with self.assertRaises(RuntimeError): module['deploy'](None)
    def test_deploy_updates_only_the_dev_package_and_never_uninstalls(self):
        module = self.load(); calls = []
        with patch.dict(module['deploy'].__globals__, {'build':Mock(), 'start':Mock(), 'run':lambda args: calls.append([str(arg) for arg in args])}):
            with patch('subprocess.check_output',return_value='List of devices attached\nphone\tdevice\n'):
                module['deploy']('phone')
        self.assertEqual(calls[0][:5], ['adb','-s','phone','install','-r'])
        self.assertIn('org.handover.android.dev/org.handover.android.MainActivity',calls[1])
        self.assertFalse(any('uninstall' in call for call in calls))

    def test_apk_is_snapshotted_before_desktop_build_can_replace_gradle_output(self):
        module = self.load()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = root/'config'; config.mkdir()
            source = root/'android/app/build/outputs/apk/dev/app-dev.apk'
            source.parent.mkdir(parents=True); source.write_bytes(b'new-apk')
            sdk = root/'sdk/build-tools/1'; sdk.mkdir(parents=True); (sdk/'aapt2').touch()
            def output(args, **kwargs):
                if args[0] == 'git': return 'abc123\n' if 'rev-parse' in args else b''
                self.assertEqual(Path(args[-1]).read_bytes(), b'new-apk')
                return "package: name='org.handover.android.dev' versionCode='1234'"
            def command(args, **kwargs):
                if args[0] == 'cargo':
                    source.write_bytes(b'old-apk')
                    for name in module['BINARIES']:
                        binary = root/'target/debug'/name
                        binary.parent.mkdir(parents=True, exist_ok=True); binary.write_bytes(b'binary')
            values = {'CONFIG': config, 'DATA': root/'data', 'workspace': lambda: root,
                      'prepare': lambda: root/'key', 'run': command, 'install': Mock()}
            with patch.dict(module['build'].__globals__, values), patch.dict(os.environ, {'ANDROID_SDK_ROOT': str(root/'sdk')}), \
                patch('time.time', return_value=1577838034), patch('subprocess.check_output', side_effect=output), \
                patch('subprocess.run', return_value=SimpleNamespace(returncode=3)):
                module['build']()
            self.assertEqual((root/'data/current/handover-dev.apk').read_bytes(), b'new-apk')

    def test_failed_dev_start_restores_previously_active_stable_services(self):
        module = self.load(); calls = []
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            executable = root/'data/current/bin/handoverd'
            executable.parent.mkdir(parents=True); executable.touch()
            config = root/'config'; config.mkdir()
            def command(args, **kwargs):
                calls.append(args)
                if 'restart' in args: raise RuntimeError('synthetic startup failure')
            with patch.dict(module['start'].__globals__, {'CONFIG':config,'DATA':root/'data','run':command}), \
                patch('subprocess.run', return_value=SimpleNamespace(returncode=0)):
                with self.assertRaises(RuntimeError): module['start']()
            self.assertEqual(calls[-1], ['systemctl','--user','start','handoverd.service','handover-desktop.service'])

    def test_failed_active_rebuild_restores_dev_snapshot_and_saved_stable_state(self):
        module = self.load()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            data = root/'data'; data.mkdir()
            builds = data/'builds'; builds.mkdir()
            previous = builds/'old'; previous.mkdir()
            replacement = builds/'new'; replacement.mkdir()
            (data/'current').symlink_to(previous)
            config = root/'config'; config.mkdir()
            saved_stable = config/'previous-services.json'
            saved_stable.write_text('["handoverd.service"]')
            starts = []
            def start():
                starts.append((data/'current').resolve())
                if len(starts) == 1:
                    raise RuntimeError('synthetic Dev restart failure')
            with patch.dict(module['activate_build'].__globals__, {
                'DATA': data, 'install': Mock(), 'start': start, 'run': Mock()
            }), patch('subprocess.run', return_value=SimpleNamespace(returncode=0)):
                with self.assertRaisesRegex(RuntimeError, 'synthetic Dev restart failure'):
                    module['activate_build'](replacement)
            self.assertEqual((data/'current').resolve(), previous)
            self.assertEqual(starts, [replacement, previous])
            self.assertEqual(saved_stable.read_text(), '["handoverd.service"]')

    def test_first_build_does_not_attempt_active_dev_recovery(self):
        module = self.load()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            data = root/'data'
            destination = root/'build'
            destination.mkdir()
            start = Mock()
            with patch.dict(module['activate_build'].__globals__, {
                'DATA': data, 'install': Mock(), 'start': start, 'run': Mock()
            }), patch('subprocess.run', return_value=SimpleNamespace(returncode=3)):
                module['activate_build'](destination)
            self.assertEqual((data/'current').resolve(), destination)
            start.assert_not_called()

if __name__ == '__main__': unittest.main()
