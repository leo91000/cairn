import importlib.util
import json
from pathlib import Path
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location('release_verify', Path(__file__).parents[2] / 'deploy/beacon/release-verify.py')
VERIFY = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(VERIFY)


class ReleaseVerificationTests(unittest.TestCase):
    def test_forced_command_accepts_only_the_release_protocol(self):
        self.assertEqual(VERIFY.request('verify sha256:' + 'b' * 64), ['verify', 'sha256:' + 'b' * 64])
        for value in ['', 'bash', 'cat /etc/shadow', 'download ../beacon.dump', 'download ' + ('a' * 32) + '; id', 'prepare v0.56.2 ' + ('a' * 32), 'download ' + ('a' * 32), 'prepare v0.56.2 ' + ('a' * 32) + '\nid', 'prepare --help ' + ('a' * 32), 'worker v0.56.2 ' + ('a' * 32)]:
            with self.subTest(value=value), self.assertRaises(ValueError):
                VERIFY.request(value)

    def test_verification_requires_both_images_and_actual_execution_readiness(self):
        config = {'installation_project': 'installation'}
        expected = 'sha256:' + 'e' * 64
        other = 'sha256:' + 'f' * 64
        for manager, runner, ready in [
            (expected, expected, True),
            (expected, expected, False),
            (expected, other, True),
            (other, expected, True),
        ]:
            health = {'status': 'ok', 'maintenance': False, 'execution': {'ready': ready}}
            images = {
                'manager': ('manager-image', ['other@' + other, 'installation@' + manager]),
                'runner': ('runner-image', ['other@' + other, 'installation@' + runner]),
            }

            def output(*args):
                if args[:2] == ('docker', 'ps'):
                    return args[-1].removeprefix('label=com.docker.compose.service=')
                self.assertEqual(args[:3], ('docker', 'exec', 'manager'))
                return json.dumps(health)

            with self.subTest(manager=manager, runner=runner, ready=ready), \
                    patch.object(VERIFY, 'output', output), \
                    patch.object(VERIFY, 'image', side_effect=images.__getitem__):
                result = VERIFY.verify(config, expected)
                self.assertEqual(result['manager'], manager == expected)
                self.assertEqual(result['runner'], runner == expected)
                self.assertEqual(result['ready'], manager == expected and runner == expected and ready)


if __name__ == '__main__':
    unittest.main()
