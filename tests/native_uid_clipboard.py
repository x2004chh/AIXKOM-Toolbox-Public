"""Verify the real WinForms STA handoff with a private text data object as the copy target."""
import sys
import tempfile
import threading
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import clr
clr.AddReference('System.Windows.Forms')
from System import Action
from System.Threading import ApartmentState, Thread, ThreadStart
from System.Windows.Forms import Application, ApplicationContext, Clipboard, DataObject, Form

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))
from desktop import AppApi


def main():
    expected = '98765432101234567890'
    evidence = {}

    def run_ui():
        form, context, data = Form(), ApplicationContext(), DataObject()
        assert form.Handle.ToInt64() != 0
        assert callable(Clipboard.SetText)

        def set_text(value):
            evidence['ui_thread'] = not form.InvokeRequired
            evidence['sta'] = Thread.CurrentThread.GetApartmentState() == ApartmentState.STA
            data.SetText(value)

        with tempfile.TemporaryDirectory() as root:
            bridge = AppApi(data_root=root)
            bridge._window = SimpleNamespace(native=form)

            def worker():
                try:
                    # Only replace the global clipboard sink. Keep the real .NET delegate,
                    # WinForms Invoke, message pump, UTF-16 text serialization and readback.
                    sink = SimpleNamespace(Clipboard=SimpleNamespace(SetText=set_text))
                    with patch.dict(sys.modules, {'System.Windows.Forms': sink}):
                        evidence.update(bridge.copy_uid(expected))
                    form.Invoke(Action(lambda: evidence.update(readback=data.GetText())))
                except Exception as exc:
                    evidence.update(error=str(exc))
                finally:
                    form.Invoke(Action(context.ExitThread))

            threading.Thread(target=worker, daemon=True).start()
            Application.Run(context)
        form.Dispose()

    thread = Thread(ThreadStart(run_ui))
    thread.IsBackground = True
    thread.SetApartmentState(ApartmentState.STA)
    thread.Start()
    if not thread.Join(15000) or evidence != {'ok': True, 'sta': True, 'ui_thread': True, 'readback': expected}:
        raise RuntimeError(f'Clipboard bridge verification failed: {evidence}')
    print('Real WinForms STA handoff and exact 20-digit text readback passed using an isolated data object.')


if __name__ == '__main__':
    main()
