"""Receive full local paths through pywebview's native WebView2 drag/drop bridge.

See https://pywebview.flowrl.com/examples/drag_drop for the underlying API.
The frontend controls the import options; this adapter only forwards native paths.
"""
import json
import os

from webview.dom import DOMEventHandler


def dropped_paths(event):
    paths, known = [], set()
    for item in event.get('dataTransfer', {}).get('files', []):
        path = item.get('pywebviewFullPath')
        if not isinstance(path, str) or not os.path.isabs(path):
            continue
        key = os.path.normcase(os.path.abspath(path))
        if key not in known:
            paths.append(path)
            known.add(key)
    return paths


def bind_native_drop(window):
    def ignore_drag(_event):
        pass

    def on_drop(event):
        paths = dropped_paths(event)
        # An internal image drag or plain text is never treated as a local file.
        if not paths:
            if event.get('dataTransfer', {}).get('files'):
                window.evaluate_js("window.dispatchEvent(new CustomEvent('aixkom-drop-error', {detail:{message:'未能读取拖入文件的本机路径，请使用添加图片或文件夹按钮。'}}))")
            return
        payload = json.dumps({'paths': paths}, ensure_ascii=True)
        window.evaluate_js(f"window.dispatchEvent(new CustomEvent('aixkom-files-dropped', {{detail:{payload}}}))")

    window.dom.document.events.dragenter += DOMEventHandler(ignore_drag, prevent_default=True)
    window.dom.document.events.dragover += DOMEventHandler(ignore_drag, prevent_default=True, debounce=250)
    window.dom.document.events.drop += DOMEventHandler(on_drop, prevent_default=True)
