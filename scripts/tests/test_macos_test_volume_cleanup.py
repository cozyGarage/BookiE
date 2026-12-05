from pathlib import Path
import os
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / 'scripts/detach-test-volume.sh'


class MacOsTestVolumeCleanupTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.bin = self.root / 'bin'
        self.bin.mkdir()
        self.mountpoint = self.root / 'volume'
        self.mountpoint.mkdir()
        self.state = self.root / 'mount-state'
        self.calls = self.root / 'hdiutil-calls'
        self.state.write_text('yes')
        self.write_command(
            'mount',
            '#!/usr/bin/env bash\n'
            'if [ "$(cat "$MOUNT_STATE")" = yes ]; then\n'
            '  printf "/dev/disk5s1 on %s (apfs, local)\\n" "$MOUNTPOINT"\n'
            'fi\n',
        )
        self.write_command(
            'hdiutil',
            '#!/usr/bin/env bash\n'
            'printf "%s\\n" "$*" >> "$HDIUTIL_CALLS"\n'
            'if [ "${2:-}" = -force ]; then\n'
            '  printf no > "$MOUNT_STATE"\n'
            '  exit 0\n'
            'fi\n'
            'if [ "$FIRST_DETACH_MODE" = busy-unmounted ]; then\n'
            '  printf no > "$MOUNT_STATE"\n'
            'fi\n'
            'exit 1\n',
        )

    def write_command(self, name, content):
        path = self.bin / name
        path.write_text(content)
        path.chmod(0o755)

    def detach(self, first_detach_mode):
        env = dict(os.environ)
        env.update(
            {
                'PATH': f'{self.bin}:{env["PATH"]}',
                'MOUNTPOINT': str(self.mountpoint),
                'MOUNT_STATE': str(self.state),
                'HDIUTIL_CALLS': str(self.calls),
                'FIRST_DETACH_MODE': first_detach_mode,
            }
        )
        return subprocess.run(['bash', str(SCRIPT), str(self.mountpoint)], env=env, capture_output=True, text=True)

    def test_completed_detach_is_not_retried_after_a_busy_error(self):
        result = self.detach('busy-unmounted')

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.calls.read_text().splitlines(), [f'detach {self.mountpoint}'])

    def test_still_mounted_volume_uses_force_detach(self):
        result = self.detach('busy-mounted')

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self.calls.read_text().splitlines(),
            [f'detach {self.mountpoint}', f'detach -force {self.mountpoint}'],
        )

    def test_already_unmounted_volume_is_safe_to_clean_again(self):
        self.state.write_text('no')
        result = self.detach('busy-mounted')

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(self.calls.exists())


if __name__ == '__main__':
    unittest.main()
