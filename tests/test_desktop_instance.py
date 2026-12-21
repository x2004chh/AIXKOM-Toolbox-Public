"""Windows-only activation tests. Each process uses a temporary data directory."""
import json
import multiprocessing
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from desktop_instance import DesktopInstance


def launcher(root, qianchuan, pipe):
    with pipe, DesktopInstance(root) as instance:
        if not instance.acquire_or_activate(qianchuan):
            pipe.send(('forwarded', os.getpid()))
            return
        pipe.send(('owner', os.getpid()))
        while True:
            cmd = pipe.recv()
            if cmd == 'exit':
                return
            if cmd == 'listen':
                instance.listen(lambda route: pipe.send(('activated', route)))
            if cmd in ('closing','cancel_close'):
                instance.set_closing(cmd=='closing')
                pipe.send(('closing',cmd=='closing'))


@unittest.skipUnless(os.name=='nt','requires real Windows kernel objects')
class DesktopInstanceTests(unittest.TestCase):
    def setUp(self):
        self.folder=tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.root=Path(self.folder.name)/'数据'
        self.root.mkdir()
        self.context=multiprocessing.get_context('spawn')

    def launch(self,root,route=False):
        parent,child=self.context.Pipe()
        job=self.context.Process(target=launcher,args=(str(root),route,child))
        job.start()
        child.close()
        def close():
            if job.is_alive():
                try:parent.send('exit')
                except OSError:pass
                job.join(2)
            if job.is_alive():
                job.terminate()
                job.join(3)
            parent.close()
        self.addCleanup(close)
        self.assertTrue(parent.poll(8),'launcher did not report')
        result=parent.recv()
        return result[0],job,parent

    def test_early_qianchuan_and_later_plain_launches_reach_only_their_data_directory(self):
        result,owner,events=self.launch(self.root)
        self.assertEqual(result,'owner')
        other,_,foreign=self.launch(self.root.parent/'other')
        self.assertEqual(other,'owner')
        foreign.send('listen')
        forwarded,_,_=self.launch(self.root/'..'/self.root.name,True)
        self.assertEqual(forwarded,'forwarded')
        events.send('listen')
        self.assertTrue(events.poll(4))
        self.assertEqual(events.recv(),('activated',True))
        self.assertFalse(foreign.poll(.05))
        self.assertEqual(self.launch(self.root)[0],'forwarded')
        self.assertTrue(events.poll(4))
        self.assertEqual(events.recv(),('activated',False))
        events.send('exit')
        owner.join(4)
        self.assertEqual(owner.exitcode,0)
        self.assertEqual(self.launch(self.root)[0],'owner')

    def test_abandoned_mutex_is_claimed_after_owner_crashes(self):
        result,owner,_=self.launch(self.root)
        self.assertEqual(result,'owner')
        with DesktopInstance(self.root) as next_launch:
            owner.terminate()
            owner.join(4)
            self.assertFalse(owner.is_alive())
            self.assertTrue(next_launch.acquire_or_activate(True))
            self.assertEqual(self.launch(self.root)[0],'forwarded')

    def test_launch_during_shutdown_takes_over_or_activates_if_close_was_cancelled(self):
        from concurrent.futures import ThreadPoolExecutor, TimeoutError
        for cancelled in (True,False):
            with self.subTest(cancelled=cancelled):
                root=self.root/str(cancelled)
                _,_,owner=self.launch(root)
                owner.send('closing')
                self.assertEqual(owner.recv(),('closing',True))
                with ThreadPoolExecutor(max_workers=1) as pool:
                    pending=pool.submit(self.launch,root,True)
                    try:
                        with self.assertRaises(TimeoutError):pending.result(.25)
                    finally:
                        owner.send('cancel_close' if cancelled else 'exit')
                    self.assertEqual(pending.result(5)[0],'forwarded' if cancelled else 'owner')

    def test_main_forwards_before_opening_storage_and_self_test_bypasses_activation(self):
        import desktop
        self.assertEqual(self.launch(self.root)[0],'owner')
        with patch.object(desktop,'default_data_root',return_value=self.root), patch.object(desktop,'_run_desktop') as open_window:
            with patch.object(sys,'argv',['toolbox.exe','--qianchuan']):
                self.assertEqual(desktop.main(),0)
            open_window.assert_not_called()
            report=self.root/'isolated-report.json'
            with patch.object(sys,'argv',['toolbox.exe','--self-test',str(report)]), \
                    patch('qianchuan_local_oauth.check_authorization_transport',side_effect=RuntimeError('isolated self-test')):
                self.assertEqual(desktop.main(),1)
            self.assertEqual(json.loads(report.read_text(encoding='utf-8'))['error'],'isolated self-test')
            open_window.assert_not_called()
        self.assertFalse((self.root/'qianchuan.sqlite3').exists())
