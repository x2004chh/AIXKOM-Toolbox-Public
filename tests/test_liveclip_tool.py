import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))
from liveclip_tool import EXE_NAME, REQUIRED_APP_FILES, LiveClipTool


class LiveClipToolTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        root = Path(self.temporary.name)
        self.bundle = root / 'bundle'
        self.data = root / 'toolbox-data'
        self.installed = root / 'existing'

    def write_file(self, path, data=b'fixture'):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)

    def bundle_application(self):
        for name in REQUIRED_APP_FILES:
            self.write_file(self.bundle / 'app' / name)

    def tool(self, **options):
        return LiveClipTool(self.bundle, self.data, local_workspace=self.installed, **options)

    def test_bundled_engine_reuses_existing_workspace(self):
        self.bundle_application()
        database = self.installed / 'data' / 'studio.sqlite'
        self.write_file(database, b'existing database')
        tool = self.tool(windows=True)
        self.assertTrue(tool.status()['existing_workspace'])
        with patch('liveclip_tool.subprocess.Popen') as spawn:
            self.assertTrue(tool.launch()['ok'])
        self.assertEqual(spawn.call_args.args[0], [str(self.bundle / 'app' / EXE_NAME)])
        self.assertEqual(spawn.call_args.kwargs['env']['AIX_STUDIO_DATA'], str(database.parent))
        self.assertEqual(database.read_bytes(), b'existing database')
        self.assertFalse(self.data.exists())

    def test_portable_launch_seeds_its_own_workspace_and_preserves_custom_models(self):
        self.bundle_application()
        self.write_file(self.installed / 'data' / 'studio.sqlite')
        self.write_file(self.bundle / 'models' / 'whisper' / 'ggml-model.bin')
        self.write_file(self.bundle / 'models' / 'whisper' / 'other.bin')
        workspace = self.data / 'liveclip'
        custom = workspace / 'models' / 'whisper' / 'ggml-model.bin'
        self.write_file(custom, b'custom model')
        with patch.dict(os.environ, {'ELECTRON_RUN_AS_NODE': '1', 'ELECTRON_RENDERER_URL': 'dev'}):
            with patch('liveclip_tool.subprocess.Popen') as spawn:
                self.assertTrue(self.tool(windows=True, portable=True).launch()['ok'])
        env = spawn.call_args.kwargs['env']
        self.assertEqual(env['AIX_WORKSPACE_ROOT'], str(workspace))
        self.assertNotIn('ELECTRON_RUN_AS_NODE', env)
        self.assertNotIn('ELECTRON_RENDERER_URL', env)
        self.assertEqual(custom.read_bytes(), b'custom model')
        self.assertEqual(custom.with_name('other.bin').read_bytes(), b'fixture')

    def test_incomplete_and_unsupported_installs_do_not_start_a_process(self):
        self.write_file(self.bundle / 'app' / EXE_NAME)
        with patch('liveclip_tool.subprocess.Popen') as spawn:
            for windows in (False, True):
                tool = self.tool(windows=windows)
                self.assertFalse(tool.status()['available'])
                self.assertIn('error', tool.launch())
        spawn.assert_not_called()
