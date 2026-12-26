"""Exercise the embedded publish notices in a test-doubles WebView, no accounts."""
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path.cwd() / 'migration/r05'))
import compare_bridge as harness

harness.EXE = Path(sys.argv[1]) / 'aixkom-toolbox-rustdev.exe'
harness.TITLE = 'AIXKOM电商工具箱（自用版）'
with tempfile.TemporaryDirectory(prefix='publish-notices-') as tmp:
    scratch = Path(tmp)
    data = scratch / 'isolated'
    store = data / 'douyin-publish'
    store.mkdir(parents=True)
    (store / 'plan.json').write_text('{}')
    with harness.launch(scratch, data, interactive=False) as (_, _, page):
        assert Path(page.invoke('app_info')['data_root']).resolve() == data.resolve()
        harness.wait_until(lambda: page.click('抖音发布'))

        def js(code):
            return page.eval("""(()=>{const r=document.querySelector('[data-publish-root]')?.shadowRoot;
              if(!r)return false;const n=r.querySelector('button.publishNotice');""" + code + '})()')

        def wait(code, timeout=5):
            harness.wait_until(lambda: js('return ' + code), timeout=timeout)

        def show():
            js("""r.querySelector('[data-act="date:0"]').click();return true""")
            wait("n?.textContent.includes('已选日期')")
            assert js("return n.querySelector('svg') && n.getBoundingClientRect().width>0 && n.ariaLabel.includes('关闭通知')")

        wait("""!!r.querySelector('[data-act="date:0"]')""", 12)
        show()
        js("n.querySelector('svg').dispatchEvent(new MouseEvent('click',{bubbles:true}));return true")
        wait("!n")
        js("""r.querySelector('[data-act="nav:1"]').click();return true""")
        wait("!!r.querySelector('h1') && r.querySelector('h1').innerText==='排期日历'")
        assert js("return !n")
        js("""r.querySelector('[data-act="nav:0"]').click();return true""")
        wait("""!!r.querySelector('[data-act="date:0"]')""")
        assert js("return !n")
        show()
        js("n.querySelector('span').click();return true")
        wait("!n")
        print('PASS close by icon/text, same result on fresh action, no replay on navigation', flush=True)
        show()
        start = time.monotonic()
        wait("!n", 7)
        assert 3.4 < time.monotonic() - start < 6
        print('PASS 4s auto-dismiss', flush=True)
        # Test builds reject the local receipt request before opening any platform.
        js("Array.from(r.querySelectorAll('button')).find(b=>b.textContent==='同步已发布').click();return true")
        wait("n?.id==='failure' && n.textContent.includes('离线测试不连接抖音')")
        start = time.monotonic()
        wait("!n", 11)
        assert 7.3 < time.monotonic() - start < 10
        print('PASS 8s error auto-dismiss', flush=True)
        js("document.querySelector('.nc-trigger').click();return true")
        wait("document.querySelector('.nc-panel[open] .nc-feed')?.innerText.includes('已选日期')")
        assert js("return document.querySelector('.nc-feed article[data-error=true]')?.innerText.includes('离线测试不连接抖音')")
        assert js("return document.querySelector('.nc-feed').innerText.includes('抖音发布')")
        assert js("const d=document.querySelector('.nc-panel');return d.clientWidth>=300 && d.scrollWidth<=d.clientWidth")
        js("document.querySelector('.nc-tools button').click();return true")
        wait("!document.querySelector('.nc-trigger b') && !!document.querySelector('.nc-feed article')")
        js("document.querySelector('.nc-tools button:last-child').click();return true")
        wait("!!document.querySelector('.nc-confirm')")
        js("document.querySelector('.nc-confirm button:last-child').click();return true")
        wait("!!document.querySelector('.nc-empty')")
        assert js("return !!r.querySelector('[data-act=\"date:0\"]') && !document.querySelector('.nc-trigger b')")
        print('PASS notification center retains timed-out notices, marks read and clears in isolated profile', flush=True)
