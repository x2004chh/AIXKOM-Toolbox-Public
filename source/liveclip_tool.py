"""Launch the bundled LiveClip engine against the right workspace."""
from __future__ import annotations

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from threading import Lock


EXE_NAME = '直播切片工作台.exe'
LIVECLIP_VERSION = '1.8.3'
LOCAL_WORKSPACE = Path('E:/LiveClipStudio')
REQUIRED_APP_FILES = (EXE_NAME, 'resources/app.asar', 'resources/recording-tools/ffmpeg.exe')


def has_liveclip_app(app):
    return all((app / name).is_file() for name in REQUIRED_APP_FILES)


class LiveClipTool:
    def __init__(self, bundle, data_root, *, portable=False, windows=None, local_workspace=LOCAL_WORKSPACE):
        self.bundle = Path(bundle)
        self.data_root = Path(data_root)
        self.portable = portable
        self.windows = os.name == 'nt' if windows is None else windows
        self.local_workspace = Path(local_workspace)
        self._launch_lock = Lock()

    def _location(self):
        local = self.local_workspace
        use_local = not self.portable and (local / 'data' / 'studio.sqlite').is_file()
        if has_liveclip_app(self.bundle / 'app'):
            return self.bundle / 'app', local if use_local else self.data_root / 'liveclip', use_local
        if use_local and has_liveclip_app(local / 'app'):
            return local / 'app', local, True
        return None, self.data_root / 'liveclip', False

    def status(self):
        if not self.windows:
            return {'available': False, 'message': '直播录制与切片当前随 Windows 版提供。'}
        app, workspace, existing = self._location()
        if not app:
            return {'available': False, 'message': '录制与切片组件缺失，请重新解压完整的 Windows 工具箱成品。'}
        return {'available': True, 'version': LIVECLIP_VERSION, 'existing_workspace': existing,
                'workspace': str(workspace), 'videos_available': (workspace / 'videos').is_dir()}

    def _install_models(self, workspace):
        models = self.bundle / 'models'
        for source in models.rglob('*'):
            if not source.is_file():
                continue
            destination = workspace / 'models' / source.relative_to(models)
            if destination.is_file():
                continue
            destination.parent.mkdir(parents=True, exist_ok=True)
            fd, path = tempfile.mkstemp(prefix='.liveclip-', dir=destination.parent)
            os.close(fd)
            try:
                shutil.copyfile(source, path)
                # Another tool may have installed a model after the existence check.
                try:
                    os.rename(path, destination)
                except FileExistsError:
                    pass
            finally:
                Path(path).unlink(missing_ok=True)

    def launch(self):
        if not self.windows:
            return {'error': self.status()['message']}
        with self._launch_lock:
            app, workspace, existing = self._location()
            if not app:
                return {'error': self.status()['message']}
            try:
                if not existing:
                    self._install_models(workspace)
                env = {key: value for key, value in os.environ.items()
                       if key not in {'ELECTRON_RUN_AS_NODE', 'ELECTRON_RENDERER_URL', 'NODE_OPTIONS', 'AIX_VALIDATE_HIDDEN'}
                       and not key.startswith('_PYI_')}
                env['AIX_WORKSPACE_ROOT'] = str(workspace)
                env['AIX_STUDIO_DATA'] = str(workspace / 'data')
                subprocess.Popen([str(app / EXE_NAME)], cwd=app, env=env,
                                 stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            except OSError as exc:
                return {'error': f'无法打开录制与切片工作台：{exc}'}
            return {'ok': True}

    def open_videos(self):
        status = self.status()
        if not status.get('videos_available'):
            return {'error': '录像文件夹尚未创建。请先打开录制与切片工作台。'}
        try:
            os.startfile(str(Path(status['workspace']) / 'videos'))
        except OSError as exc:
            return {'error': f'无法打开录像文件夹：{exc}'}
        return {'ok': True}
