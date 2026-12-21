"""Apply the quality guard only to the isolated bundled copy."""
import shutil
from pathlib import Path


def install(module):
    path = module / "services" / "recorder.py"
    text = path.read_text(encoding="utf-8")
    shutil.copyfile(Path(__file__).with_name("quality_guard.py"), path.with_name("quality_guard.py"))

    def once(before, after):
        nonlocal text
        if text.count(before) != 1:
            raise ValueError(f"Check recorder.py before packaging: {before}")
        text = text.replace(before, after, 1)

    once("from ..adapters import resolve", "from ..adapters import resolve\nfrom .quality_guard import Guard, eligible")
    once('if p.suffix in MEDIA_EXTENSIONS and re.fullmatch',
         'if p.suffix in MEDIA_EXTENSIONS and not p.with_suffix(".checking").exists() and re.fullmatch')
    once('def _spawn(self) -> None:', 'def _spawn(self, *, trial=False) -> None:')
    once('        if task and task.record_danmaku:\n            self.sidecars = RecordingSidecars',
         '''        if trial:
            if not eligible(task) or self.current_output.exists() or self.current_output.is_symlink():
                raise ValueError("Quality test output unavailable")
            marker = self.current_output.with_suffix(".checking")
            marker.touch(exist_ok=False)
            self._trial_marker = marker
        if task and task.record_danmaku:
            self.sidecars = RecordingSidecars''')
    once('"-progress", "pipe:1", "-y"]', '"-progress", "pipe:1", "-n" if trial else "-y"]')
    once('        bus.emit("record.spawned",', '        if not trial:\n            bus.emit("record.spawned",')
    once('                    self.output_seconds = max(self.output_seconds, progress_seconds)',
         '''                    self.output_seconds = max(self.output_seconds, progress_seconds)
                    owner = getattr(self, "_forward_to", None)
                    if owner is not None and owner.proc is proc:
                        owner.output_seconds = self.output_seconds''')
    once('            if ERR_HINTS.search(line):', '            if ERR_HINTS.search(line) and not hasattr(self, "_trial_marker"):')
    once('    def _watch(self) -> str:', '''    def _watch(self) -> str:
        guard = Guard(self)
        try:
            return self._watch_quality(guard)
        finally:
            guard.close()

    def _watch_quality(self, guard) -> str:''')
    once('            if task and task.naming_enabled and self.naming_session_id:\n                self._register_named_closed(writing=True)',
         '''            if guard.tick(task):
                last_mtime, last_size = self._newest_size()
                last_change = time.time()
                seen_growth = True
            if task and task.naming_enabled and self.naming_session_id:
                self._register_named_closed(writing=True)''')
    once('                    if not e.name.startswith("seg_") or Path(e.name).suffix not in MEDIA_EXTENSIONS:',
         '''                    if not e.name.startswith("seg_") or Path(e.name).suffix not in MEDIA_EXTENSIONS or Path(e.path).with_suffix(".checking").exists():''')
    visible = 'e.name.startswith("seg_") and Path(e.name).suffix in MEDIA_EXTENSIONS'
    if text.count(visible) != 3:
        raise ValueError("Check recorder segment counters")
    text = text.replace(visible, visible + ' and not Path(e.path).with_suffix(".checking").exists()')
    once('        return (max(nums) + 1) if nums else 1',
         '''        for marker in self.out_dir.glob("seg_*.checking"):
            match = re.fullmatch(r"seg_(\\d+)\\.checking", marker.name)
            if match:
                nums.append(int(match.group(1)))
        return (max(nums) + 1) if nums else 1''')
    path.write_text(text, encoding="utf-8")
