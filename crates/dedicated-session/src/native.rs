//! All COM interfaces, callbacks and HWNDs are owned by a dedicated STA.
use crate::session::{Error, Host, Result};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::HashMap,
    fs::OpenOptions,
    os::windows::fs::OpenOptionsExt,
    path::Path,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        UI::WindowsAndMessaging::*,
    },
    core::{Interface, PCWSTR, PWSTR, w},
};
type Close = Arc<dyn Fn(String) + Send + Sync>;
type Job = (String, String, Value, mpsc::SyncSender<Result<Value>>);
enum Event {
    Navigate(String, String),
    Close(String),
    Popup(
        String,
        ICoreWebView2NewWindowRequestedEventArgs,
        ICoreWebView2Deferral,
    ),
}
type Events = std::rc::Rc<RefCell<Vec<Event>>>;
fn permission_decision(interactive: bool, visible: bool) -> Option<COREWEBVIEW2_PERMISSION_STATE> {
    if !interactive || !visible {
        Some(COREWEBVIEW2_PERMISSION_STATE_DENY)
    } else {
        None
    }
}
thread_local! {static WINDOWS:RefCell<HashMap<isize,(String,Events)>>=RefCell::default();}
unsafe extern "system" fn procedure(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_CLOSE {
        WINDOWS.with(|all| {
            if let Some((slot, queue)) = all.borrow().get(&(hwnd.0 as isize)) {
                queue.borrow_mut().push(Event::Close(slot.clone()));
            }
        });
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, message, w, l) }
}
pub struct NativeHost {
    sender: Mutex<Option<mpsc::Sender<Job>>>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}
impl Host for NativeHost {
    fn call(&self, method: &str, slot: &str, args: &Value) -> Result<Value> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.sender
            .lock()
            .unwrap()
            .as_ref()
            .ok_or_else(|| Error::new("专用浏览器已关闭。", "browser_closed", ""))?
            .send((method.into(), slot.into(), args.clone(), tx))
            .map_err(|_| Error::new("专用浏览器已关闭。", "browser_closed", ""))?;
        rx.recv_timeout(Duration::from_secs(50)).map_err(|_| {
            Error::new(
                "专用浏览器等待超时，请检查官方页面是否已加载。",
                "browser_timeout",
                "",
            )
        })?
    }
    fn close(&self) {
        self.sender.lock().unwrap().take();
        if let Some(thread) = self.thread.lock().unwrap().take() {
            let _ = thread.join();
        }
    }
}
impl Drop for NativeHost {
    fn drop(&mut self) {
        self.close();
    }
}
fn failure(_: impl std::fmt::Display) -> Error {
    Error::new("专用浏览器操作未完成。", "", "")
}
pub fn create(root: &Path, close: Close) -> Result<Arc<dyn Host>> {
    for name in [
        "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
        "WEBVIEW2_USER_DATA_FOLDER",
        "WEBVIEW2_BROWSER_EXECUTABLE_FOLDER",
    ] {
        if std::env::var_os(name).is_some() {
            return Err(Error::new(
                "请清除 WebView2 环境覆盖后重新启动专用浏览器。",
                "",
                "",
            ));
        }
    }
    let root = root.to_owned();
    let (sender, receiver) = mpsc::channel::<Job>();
    let (started, ready) = mpsc::sync_channel(1);
    let thread=std::thread::Builder::new().name("Qianchuan dedicated browser STA".into()).spawn(move||{
        let outcome=(||->Result<()>{
            std::fs::create_dir_all(&root).map_err(failure)?;
            let _lock=OpenOptions::new().read(true).write(true).create(true).truncate(false).share_mode(0).open(root.join("session.lock")).map_err(|e|if matches!(e.raw_os_error(),Some(32|33)){Error::new("另一份工具箱正在使用抖店和千川的登录。可切回已打开的工具箱继续，或在它退出后点「重新核对状态」。","session_busy","")}else{failure(e)})?;
            #[cfg(all(test,not(feature="test-doubles")))]
            Err::<(),_>(Error::new("测试构建禁止启动原生专用会话。","",""))?;
            unsafe {CoInitializeEx(None,COINIT_APARTMENTTHREADED).ok().map_err(failure)?;}
            struct Apartment;impl Drop for Apartment {fn drop(&mut self){unsafe {CoUninitialize();}}}let _apartment=Apartment;
            let events=std::rc::Rc::new(RefCell::new(Vec::new()));
            let mut state=Sta{environment:None,surfaces:HashMap::new(),events,close,popup:0,arguments:String::new(),stats:Default::default()};
            let options:ICoreWebView2EnvironmentOptions=CoreWebView2EnvironmentOptions::default().into();
            #[cfg(feature="test-doubles")]
            {
                // Tests must supply a running audit proxy. No fallback to official pages.
                let port=std::env::var("R15A_AUDIT_PROXY_PORT").ok().and_then(|v|v.parse::<u16>().ok()).ok_or_else(||Error::new("后台测试缺少回环审计代理。","",""))?;
                unsafe {options.SetAdditionalBrowserArguments(*CoTaskMemPWSTR::from(crate::offline::arguments(port).as_str()).as_ref().as_pcwstr()).map_err(failure)?;}
            }
            let folder=CoTaskMemPWSTR::from(root.join("webview").to_string_lossy().as_ref());let (tx,rx)=mpsc::channel();
            let done=CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move|hr,env|{let _=tx.send(hr.and_then(|_|env.ok_or_else(windows::core::Error::from_thread)));Ok(())}));
            unsafe {CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(),*folder.as_ref().as_pcwstr(),&options,&done).map_err(failure)?;}
            state.environment=Some(state.wait(&rx)??);
            let mut readback=PWSTR::null();
            unsafe {options.AdditionalBrowserArguments(&mut readback).map_err(failure)?;}
            state.arguments=CoTaskMemPWSTR::from(readback).to_string();
            let _=started.send(Ok(()));
            loop {
                state.pump()?;
                match receiver.recv_timeout(Duration::from_millis(12)) {
                    Ok((method,slot,args,reply))=>{let result=state.call(&method,&slot,&args);let _=reply.send(result);}
                    Err(mpsc::RecvTimeoutError::Timeout)=>{},Err(mpsc::RecvTimeoutError::Disconnected)=>break,
                }
            }
            Ok(())
        })();if let Err(error)=outcome{let _=started.send(Err(error));}
    }).map_err(failure)?;
    match ready.recv_timeout(Duration::from_secs(18)) {
        Ok(Ok(())) => Ok(Arc::new(NativeHost {
            sender: Mutex::new(Some(sender)),
            thread: Mutex::new(Some(thread)),
        })),
        Ok(Err(e)) => {
            drop(sender);
            let _ = thread.join();
            Err(e)
        }
        Err(_) => {
            drop(sender);
            Err(Error::new(
                "启动专用浏览器超时，请核对 Windows WebView2 运行时。",
                "",
                "",
            ))
        }
    }
}
impl From<windows::core::Error> for Error {
    fn from(e: windows::core::Error) -> Self {
        failure(e)
    }
}
struct Surface {
    hwnd: HWND,
    controller: ICoreWebView2Controller,
    core: ICoreWebView2,
    root: String,
}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            let _ = self.controller.Close();
            let _ = DestroyWindow(self.hwnd);
        }
        WINDOWS.with(|all| {
            all.borrow_mut().remove(&(self.hwnd.0 as isize));
        });
    }
}
struct Sta {
    stats: std::rc::Rc<RefCell<HashMap<&'static str, u64>>>,
    arguments: String,
    environment: Option<ICoreWebView2Environment>,
    surfaces: HashMap<String, Surface>,
    events: Events,
    close: Close,
    popup: u64,
}
impl Sta {
    fn wait<T>(&mut self, rx: &mpsc::Receiver<T>) -> Result<T> {
        let start = Instant::now();
        loop {
            if let Ok(result) = rx.try_recv() {
                return Ok(result);
            }
            if start.elapsed() > Duration::from_secs(25) {
                return Err(Error::new(
                    "专用浏览器等待超时，请检查官方页面是否已加载。",
                    "browser_timeout",
                    "",
                ));
            }
            self.pump()?;
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn pump(&mut self) -> Result<()> {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let events = std::mem::take(&mut *self.events.borrow_mut());
        for event in events {
            match event {
                Event::Navigate(slot, address) => {
                    let _ = self.call("navigate", &slot, &json!(address));
                }
                Event::Close(slot) => {
                    if let Some(s) = self.surfaces.get(&slot) {
                        let root = s.root.clone();
                        if !root.is_empty() {
                            if root == slot {
                                let _ = self.call("hide", &root, &Value::Null);
                                (self.close)(slot.trim_start_matches("login-").into());
                            } else {
                                self.surfaces.remove(&slot);
                            }
                        }
                    }
                }
                Event::Popup(parent, args, deferral) => {
                    let result: Result<()> = (|| {
                        let Some(source) = self.surfaces.get(&parent) else {
                            return Ok(());
                        };
                        let root = source.root.clone();
                        if root.is_empty() || !unsafe { IsWindowVisible(source.hwnd).as_bool() } {
                            return Ok(());
                        }
                        self.popup += 1;
                        let name = format!("auth-popup-{}", self.popup);
                        self.surface(&name, &root)?;
                        let child = &self.surfaces[&name];
                        unsafe {
                            args.SetNewWindow(&child.core).map_err(failure)?;
                        }
                        #[cfg(not(feature = "test-doubles"))]
                        unsafe {
                            let _ = ShowWindow(child.hwnd, SW_SHOW);
                        }
                        Ok(())
                    })();
                    unsafe {
                        let _ = deferral.Complete();
                    }
                    result?;
                }
            }
        }
        Ok(())
    }
    fn surface(&mut self, slot: &str, root: &str) -> Result<()> {
        if self.surfaces.contains_key(slot) {
            return Ok(());
        }
        let interactive = !root.is_empty();
        let owner = if interactive && slot != root {
            self.surfaces.get(root).map(|s| s.hwnd)
        } else {
            None
        };
        let x = if interactive {
            unsafe { (GetSystemMetrics(SM_CXSCREEN) - 1280).max(0) / 2 }
        } else {
            0
        };
        let y = if interactive {
            unsafe { (GetSystemMetrics(SM_CYSCREEN) - 830).max(0) / 2 }
        } else {
            0
        };
        let hwnd = unsafe {
            CreateWindowExW(
                if owner.is_some() {
                    WS_EX_TOOLWINDOW
                } else {
                    WINDOW_EX_STYLE(0)
                },
                w!("STATIC"),
                w!("AIXKOM 工具箱 · 商家官方登录"),
                if interactive {
                    WS_OVERLAPPEDWINDOW
                } else {
                    WS_POPUP
                },
                x,
                y,
                1280,
                830,
                owner,
                None,
                None,
                None,
            )
            .map_err(failure)?
        };
        struct Pending(HWND);
        impl Drop for Pending {
            fn drop(&mut self) {
                if !self.0.0.is_null() {
                    unsafe {
                        let _ = DestroyWindow(self.0);
                    }
                }
            }
        }
        let mut pending = Pending(hwnd);
        WINDOWS.with(|all| {
            all.borrow_mut()
                .insert(hwnd.0 as isize, (slot.into(), self.events.clone()));
        });
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, procedure as *const () as isize);
        }
        let (tx, rx) = mpsc::channel();
        let done =
            CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, value| {
                let _ =
                    tx.send(hr.and_then(|_| value.ok_or_else(windows::core::Error::from_thread)));
                Ok(())
            }));
        unsafe {
            self.environment
                .as_ref()
                .unwrap()
                .CreateCoreWebView2Controller(hwnd, &done)
                .map_err(failure)?;
        }
        let controller = self.wait(&rx)??;
        let core = unsafe { controller.CoreWebView2().map_err(failure)? };
        unsafe {
            controller
                .SetBounds(RECT {
                    left: 0,
                    top: 0,
                    right: if slot == "worker-catalog" { 1500 } else { 1280 },
                    bottom: if slot == "worker-catalog" { 7200 } else { 830 },
                })
                .map_err(failure)?;
            let settings = core.Settings().map_err(failure)?;
            settings.SetAreHostObjectsAllowed(false).map_err(failure)?;
            settings.SetIsWebMessageEnabled(false).map_err(failure)?;
            settings.SetAreDevToolsEnabled(false).map_err(failure)?;
            settings
                .SetAreDefaultContextMenusEnabled(interactive)
                .map_err(failure)?;
            settings
                .SetAreDefaultScriptDialogsEnabled(interactive)
                .map_err(failure)?;
            settings
                .SetIsStatusBarEnabled(interactive)
                .map_err(failure)?;
            #[cfg(feature = "test-doubles")]
            {
                settings
                    .cast::<ICoreWebView2Settings8>()
                    .map_err(failure)?
                    .SetIsReputationCheckingRequired(false)
                    .map_err(failure)?;
            }
        }
        if ["worker", "business-draft", "business-editor"].contains(&slot) {
            let (tx, rx) = mpsc::channel();
            let done = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
                move |hr, _| {
                    let _ = tx.send(hr);
                    Ok(())
                },
            ));
            unsafe {
                core.AddScriptToExecuteOnDocumentCreated(
                    *CoTaskMemPWSTR::from(include_str!("draft_clock.js"))
                        .as_ref()
                        .as_pcwstr(),
                    &done,
                )?;
            }
            self.wait(&rx)??;
        }
        let navigation_stats = self.stats.clone();
        let policy = NavigationStartingEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                unsafe {
                    let mut uri = PWSTR::null();
                    args.Uri(&mut uri)?;
                    if !allowed(&CoTaskMemPWSTR::from(uri).to_string()) {
                        *navigation_stats
                            .borrow_mut()
                            .entry("navigation_denied")
                            .or_default() += 1;
                        args.SetCancel(true)?;
                    }
                }
            }
            Ok(())
        }));
        let permission_stats = self.stats.clone();
        let permissions = PermissionRequestedEventHandler::create(Box::new(move |_, args| {
            if let Some(state) =
                permission_decision(interactive, unsafe { IsWindowVisible(hwnd).as_bool() })
                && let Some(args) = args
            {
                unsafe {
                    args.SetState(state)?;
                    *permission_stats
                        .borrow_mut()
                        .entry("permission_denied")
                        .or_default() += 1;
                }
            }
            Ok(())
        }));
        let events = self.events.clone();
        let name = slot.to_owned();
        let popup_stats = self.stats.clone();
        let popup = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                unsafe {
                    args.SetHandled(true)?;
                    *popup_stats.borrow_mut().entry("popup_handled").or_default() += 1;
                    let mut uri = PWSTR::null();
                    args.Uri(&mut uri)?;
                    let uri = CoTaskMemPWSTR::from(uri).to_string();
                    if !allowed(&uri) {
                        return Ok(());
                    }
                    if interactive && IsWindowVisible(hwnd).as_bool() {
                        events.borrow_mut().push(Event::Popup(
                            name.clone(),
                            args.clone(),
                            args.GetDeferral()?,
                        ));
                    } else if !interactive && !name.starts_with("verify-") && uri != "about:blank" {
                        events.borrow_mut().push(Event::Navigate(name.clone(), uri));
                    }
                }
            }
            Ok(())
        }));
        let download = DownloadStartingEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                unsafe {
                    args.SetCancel(true)?;
                }
            }
            Ok(())
        }));
        let basic = BasicAuthenticationRequestedEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                unsafe {
                    args.SetCancel(true)?;
                }
            }
            Ok(())
        }));
        let external = LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                unsafe {
                    args.SetCancel(true)?;
                }
            }
            Ok(())
        }));
        let close_events = self.events.clone();
        let close_slot = slot.to_owned();
        let close = WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
            if interactive {
                close_events
                    .borrow_mut()
                    .push(Event::Close(close_slot.clone()));
            }
            Ok(())
        }));
        unsafe {
            let mut token = 0;
            core.add_NavigationStarting(&policy, &mut token)?;
            core.add_PermissionRequested(&permissions, &mut token)?;
            core.add_NewWindowRequested(&popup, &mut token)?;
            core.cast::<ICoreWebView2_4>()?
                .add_DownloadStarting(&download, &mut token)?;
            core.cast::<ICoreWebView2_10>()?
                .add_BasicAuthenticationRequested(&basic, &mut token)?;
            core.cast::<ICoreWebView2_18>()?
                .add_LaunchingExternalUriScheme(&external, &mut token)?;
            core.add_WindowCloseRequested(&close, &mut token)?;
        }
        self.surfaces.insert(
            slot.into(),
            Surface {
                hwnd,
                controller,
                core,
                root: root.into(),
            },
        );
        pending.0 = HWND::default();
        Ok(())
    }
    fn call(&mut self, method: &str, slot: &str, args: &Value) -> Result<Value> {
        let root = if slot.starts_with("login-") { slot } else { "" };
        self.surface(slot, root)?;
        let core = self.surfaces[slot].core.clone();
        match method {
            "editor_handle" if slot == "business-editor" => {
                Ok(json!(self.surfaces[slot].hwnd.0 as usize))
            }
            #[cfg(feature = "test-doubles")]
            "audit" => {
                let mut pid = 0;
                let mut flags = Vec::new();
                unsafe {
                    core.BrowserProcessId(&mut pid)?;
                    let settings = core.Settings()?;
                    let mut flag = windows::core::BOOL::default();
                    settings.AreHostObjectsAllowed(&mut flag)?;
                    flags.push(flag.as_bool());
                    settings.IsWebMessageEnabled(&mut flag)?;
                    flags.push(flag.as_bool());
                    settings.AreDevToolsEnabled(&mut flag)?;
                    flags.push(flag.as_bool());
                    settings
                        .cast::<ICoreWebView2Settings8>()?
                        .IsReputationCheckingRequired(&mut flag)?;
                    flags.push(flag.as_bool());
                }
                let visible = self
                    .surfaces
                    .values()
                    .any(|s| unsafe { IsWindowVisible(s.hwnd).as_bool() });
                Ok(
                    json!({"browser_pid":pid,"options_readback":self.arguments,"disabled_settings":flags,"visible":visible,"events":*self.stats.borrow()}),
                )
            }
            "url" => {
                let mut uri = PWSTR::null();
                unsafe {
                    core.Source(&mut uri)?;
                }
                let address = CoTaskMemPWSTR::from(uri).to_string();
                #[cfg(feature = "test-doubles")]
                let address = logical_address(&address, slot);
                Ok(json!(address))
            }
            "show" => {
                if !slot.starts_with("login-") {
                    return Err(Error::new("后台面板不能显示。", "", ""));
                }
                #[cfg(feature = "test-doubles")]
                return Err(Error::new("后台测试不允许显示登录面板。", "", ""));
                #[cfg(not(feature = "test-doubles"))]
                {
                    let mut family: Vec<_> = self
                        .surfaces
                        .iter()
                        .filter(|(_, s)| s.root == slot)
                        .collect();
                    family.sort_by_key(|(name, _)| {
                        name.rsplit('-')
                            .next()
                            .and_then(|v| v.parse::<u64>().ok())
                            .unwrap_or_default()
                    });
                    unsafe {
                        for (_, surface) in &family {
                            let _ = ShowWindow(surface.hwnd, SW_SHOW);
                        }
                        let _ = SetForegroundWindow(
                            family
                                .last()
                                .map(|(_, s)| s.hwnd)
                                .unwrap_or(self.surfaces[slot].hwnd),
                        );
                    }
                    Ok(Value::Null)
                }
            }
            "hide" => {
                for s in self.surfaces.values().filter(|s| s.root == slot) {
                    unsafe {
                        let _ = ShowWindow(s.hwnd, SW_HIDE);
                    }
                }
                Ok(Value::Null)
            }
            "navigate" => {
                let address = args.as_str().unwrap_or_default();
                #[cfg(feature = "test-doubles")]
                let mapped = fixture_address(address);
                #[cfg(feature = "test-doubles")]
                let address = mapped.as_str();
                if !allowed(address) {
                    return Err(Error::new("仅允许导航到商家官方页面。", "", ""));
                }
                let (tx, rx) = mpsc::channel();
                let requested = std::rc::Rc::new(std::cell::Cell::new(None));
                let mut raw_source = PWSTR::null();
                unsafe {
                    core.Source(&mut raw_source)?;
                }
                let source = CoTaskMemPWSTR::from(raw_source).to_string();
                let logical_source = logical_plan_address(&source);
                let logical_target = logical_plan_address(address);
                let original = crate::address::plan(&logical_source);
                let target_plan = crate::address::plan(&logical_target);
                let fragment_move =
                    original
                        .as_ref()
                        .zip(target_plan.as_ref())
                        .is_some_and(|(a, b)| {
                            a[0] == b[0]
                                && (!a[1].as_array().is_none_or(Vec::is_empty)
                                    || !b[1].as_array().is_none_or(Vec::is_empty))
                        });
                if fragment_move && navigation_same(&source, address) {
                    let ready = self.call(
                        "evaluate",
                        slot,
                        &json!({"function":"()=>document.readyState!=='loading'","args":null}),
                    )?;
                    if ready == true {
                        return Ok(Value::Null);
                    }
                }
                let starting_id = requested.clone();
                let target = address.to_owned();
                let starting = NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        unsafe {
                            let mut raw = PWSTR::null();
                            args.Uri(&mut raw)?;
                            let uri = CoTaskMemPWSTR::from(raw).to_string();
                            if starting_id.get().is_none() && navigation_same(&uri, &target) {
                                let mut id = 0;
                                args.NavigationId(&mut id)?;
                                starting_id.set(Some(id));
                            }
                        }
                    }
                    Ok(())
                }));
                let completed_tx = tx.clone();
                let completed_id = requested.clone();
                let done = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                    let mut ok = windows::core::BOOL::default();
                    if let Some(args) = args {
                        unsafe {
                            let mut id = 0;
                            args.NavigationId(&mut id)?;
                            if completed_id.get() != Some(id) {
                                return Ok(());
                            }
                            args.IsSuccess(&mut ok)?;
                        }
                    }
                    let _ = completed_tx.send(ok.as_bool());
                    Ok(())
                }));
                let mut token = 0;
                let mut starting_token = 0;
                let changed_core = core.clone();
                let changed_target = address.to_owned();
                let changed = SourceChangedEventHandler::create(Box::new(move |_, args| {
                    if fragment_move
                        && requested.get().is_none()
                        && let Some(args) = args
                    {
                        unsafe {
                            let mut new_document = windows::core::BOOL::default();
                            args.IsNewDocument(&mut new_document)?;
                            let mut current = PWSTR::null();
                            changed_core.Source(&mut current)?;
                            if !new_document.as_bool()
                                && navigation_same(
                                    &CoTaskMemPWSTR::from(current).to_string(),
                                    &changed_target,
                                )
                            {
                                let _ = tx.send(true);
                            }
                        }
                    }
                    Ok(())
                }));
                let mut changed_token = 0;
                unsafe {
                    core.add_NavigationStarting(&starting, &mut starting_token)?;
                    core.add_NavigationCompleted(&done, &mut token)?;
                    if fragment_move {
                        core.add_SourceChanged(&changed, &mut changed_token)?;
                    }
                    core.Navigate(*CoTaskMemPWSTR::from(address).as_ref().as_pcwstr())?;
                }
                let result = self.wait(&rx);
                unsafe {
                    core.remove_NavigationCompleted(token)?;
                    core.remove_NavigationStarting(starting_token)?;
                    if fragment_move {
                        core.remove_SourceChanged(changed_token)?;
                    }
                }
                if !result? {
                    return Err(Error::new(
                        "官方页面加载失败，请检查网络或专用登录状态。",
                        "navigation_failed",
                        "",
                    ));
                }
                if fragment_move {
                    let known = target_plan
                        .as_ref()
                        .map(|p| p[1].clone())
                        .unwrap_or(Value::Null);
                    let function = format!(
                        "()=>document.readyState!=='loading'&&({})({},location.href,{})",
                        include_str!("address_match.js"),
                        serde_json::to_string(address).unwrap(),
                        known
                    );
                    let end = Instant::now() + Duration::from_secs(3);
                    loop {
                        let ready =
                            self.call("evaluate", slot, &json!({"function":function,"args":null}))?;
                        let mut current = PWSTR::null();
                        unsafe {
                            core.Source(&mut current)?;
                        }
                        if ready == true
                            && navigation_same(&CoTaskMemPWSTR::from(current).to_string(), address)
                        {
                            break;
                        }
                        if Instant::now() >= end {
                            return Err(Error::new(
                                "同页导航尚未得到业务页面回显。",
                                "navigation_timeout",
                                "",
                            ));
                        }
                        self.pump()?;
                    }
                }
                Ok(Value::Null)
            }
            "evaluate" => {
                let mut raw_address = PWSTR::null();
                unsafe {
                    core.Source(&mut raw_address)?;
                }
                let address = CoTaskMemPWSTR::from(raw_address).to_string();
                if !dom_allowed(&address) {
                    return Err(Error::new(
                        "页面不在已核实的商家业务站点，请在专用窗口完成官方登录。",
                        "",
                        "",
                    ));
                }
                let function = args["function"]
                    .as_str()
                    .ok_or_else(|| Error::new("未提供页面观察函数。", "", ""))?;
                let proof = if crate::address::probe(function, &args["args"]) {
                    #[cfg(feature = "test-doubles")]
                    let logical = logical_address(&address, slot);
                    #[cfg(not(feature = "test-doubles"))]
                    let logical = address.clone();
                    crate::address::plan(&logical)
                        .map(|v| v[1].clone())
                        .unwrap_or(Value::Null)
                } else {
                    Value::Null
                };
                let parameters = args["args"].clone();
                #[cfg(feature = "test-doubles")]
                let parameters = {
                    let mut p = parameters;
                    if function == include_str!("accounts.js") && p["origin"] == crate::session::QC
                    {
                        p["origin"] = json!(fixture_address(crate::session::QC));
                    }
                    p
                };
                #[cfg(feature = "test-doubles")]
                let mapped_function = function
                    .replace(crate::session::SHOP, &fixture_address(crate::session::SHOP))
                    .replace(crate::session::QC, &fixture_address(crate::session::QC));
                #[cfg(feature = "test-doubles")]
                let function = mapped_function.as_str();
                let code = format!(
                    "(()=>{{if(!({})({},location.href,{}))return {{before:true}};try{{return {{v:({})({})}}}}catch(e){{return {{problem:String(e.message||e).slice(0,200)}}}}}})()",
                    include_str!("address_match.js"),
                    serde_json::to_string(&address).unwrap(),
                    proof,
                    function,
                    parameters
                );
                let (tx, rx) = mpsc::channel();
                let done = ExecuteScriptCompletedHandler::create(Box::new(move |hr, v| {
                    let _ = tx.send(hr.map(|_| v));
                    Ok(())
                }));
                unsafe {
                    core.ExecuteScript(
                        *CoTaskMemPWSTR::from(code.as_str()).as_ref().as_pcwstr(),
                        &done,
                    )?;
                }
                let raw = self.wait(&rx)??;
                let payload: Value = serde_json::from_str(&raw).map_err(failure)?;
                if payload["before"] == true {
                    let mut e = Error::new(
                        "官方页面地址已在操作前更新，本次尚未执行。",
                        "page_loading",
                        "",
                    );
                    e.executed = Some(false);
                    return Err(e);
                }
                if let Some(problem) = payload["problem"].as_str() {
                    return Err(Error::new(
                        format!("官方页面控件读取失败：{problem}"),
                        "",
                        "",
                    ));
                }
                Ok(payload["v"].clone())
            }
            _ => Err(Error::new("未知的专用浏览器命令。", "", "")),
        }
    }
}
fn navigation_same(current: &str, target: &str) -> bool {
    #[cfg(feature = "test-doubles")]
    {
        let mapped = fixture_address(crate::session::QC);
        let decode = |s: &str| {
            s.strip_prefix(&mapped)
                .map(|tail| format!("{}{tail}", crate::session::QC))
                .unwrap_or_else(|| s.to_owned())
        };
        crate::address::same(&decode(current), &decode(target))
    }
    #[cfg(not(feature = "test-doubles"))]
    crate::address::same(current, target)
}
fn logical_plan_address(address: &str) -> String {
    #[cfg(feature = "test-doubles")]
    if let Some(tail) = address.strip_prefix(&fixture_address(crate::session::QC)) {
        return format!("{}{tail}", crate::session::QC);
    }
    address.to_owned()
}
#[cfg(feature = "test-doubles")]
fn fixture_address(address: &str) -> String {
    let Some(port) = std::env::var("R15A_FIXTURE_PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
    else {
        return address.into();
    };
    for origin in [crate::session::SHOP, crate::session::QC] {
        if let Some(path) = address.strip_prefix(origin)
            && (path.is_empty()
                || path.starts_with('/')
                || path.starts_with('?')
                || path.starts_with('#'))
        {
            return format!("http://127.0.0.1:{port}{path}");
        }
    }
    address.into()
}
#[cfg(feature = "test-doubles")]
fn logical_address(address: &str, slot: &str) -> String {
    if address == "about:blank" || !allowed(address) {
        return address.into();
    }
    let Ok(uri) = url::Url::parse(address) else {
        return address.into();
    };
    let origin = if slot.contains("catalog") {
        crate::session::SHOP
    } else {
        crate::session::QC
    };
    format!(
        "{origin}{}{}{}",
        uri.path(),
        uri.query().map(|q| format!("?{q}")).unwrap_or_default(),
        uri.fragment().map(|q| format!("#{q}")).unwrap_or_default()
    )
}
pub fn allowed(address: &str) -> bool {
    if address == "about:blank" {
        return true;
    }
    let Ok(u) = url::Url::parse(address) else {
        return false;
    };
    if !u.username().is_empty() || u.password().is_some() {
        return false;
    }
    #[cfg(feature = "test-doubles")]
    {
        let port = std::env::var("R15A_FIXTURE_PORT")
            .ok()
            .and_then(|v| v.parse::<u16>().ok());
        port.is_some()
            && u.scheme() == "http"
            && u.host_str() == Some("127.0.0.1")
            && u.port() == port
    }
    #[cfg(not(feature = "test-doubles"))]
    {
        let host = u.host_str().unwrap_or_default();
        u.scheme() == "https"
            && u.port_or_known_default() == Some(443)
            && ([
                "jinritemai.com",
                "douyin.com",
                "oceanengine.com",
                "toutiao.com",
                "bytedance.com",
            ]
            .iter()
            .any(|base| host == *base || host.ends_with(&format!(".{base}")))
                || host == "www.shoppingads.cn")
    }
}
fn dom_allowed(address: &str) -> bool {
    #[cfg(feature = "test-doubles")]
    {
        allowed(address) && address != "about:blank"
    }
    #[cfg(not(feature = "test-doubles"))]
    {
        allowed(address)
            && url::Url::parse(address).is_ok_and(|u| {
                ["fxg.jinritemai.com", "qianchuan.jinritemai.com"]
                    .contains(&u.host_str().unwrap_or_default())
            })
    }
}

#[cfg(test)]
mod security_tests {
    use super::*;
    #[cfg(not(feature = "test-doubles"))]
    #[test]
    fn default_test_build_refuses_native_runtime_after_lock() {
        let root = tempfile::tempdir().unwrap();
        let error = match create(root.path(), Arc::new(|_| {})) {
            Err(error) => error,
            Ok(host) => {
                host.close();
                panic!("default test constructed a native host")
            }
        };
        assert_eq!(error.message, "测试构建禁止启动原生专用会话。");
        assert!(error.code.is_empty() && error.kind.is_empty());
        assert!(!root.path().join("webview").exists());
        let _released = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(root.path().join("session.lock"))
            .unwrap();
    }
    #[test]
    fn profile_in_use_is_reported_before_any_runtime_or_window_creation() {
        let root = tempfile::tempdir().unwrap();
        let _owner = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(root.path().join("session.lock"))
            .unwrap();
        let error = match create(root.path(), Arc::new(|_| {})) {
            Err(error) => error,
            Ok(host) => {
                host.close();
                panic!("exclusive profile lock was ignored")
            }
        };
        assert_eq!(error.code, "session_busy");
        assert_eq!(
            error.message,
            "另一份工具箱正在使用抖店和千川的登录。可切回已打开的工具箱继续，或在它退出后点「重新核对状态」。"
        );
        assert!(!root.path().join("webview").exists());
    }
    #[test]
    fn every_hidden_permission_event_is_denied_including_login() {
        for interactive in [false, true] {
            for visible in [false, true] {
                let result = permission_decision(interactive, visible);
                if interactive && visible {
                    assert!(result.is_none());
                } else {
                    assert_eq!(result, Some(COREWEBVIEW2_PERMISSION_STATE_DENY));
                }
            }
        }
    }
    #[cfg(not(feature = "test-doubles"))]
    #[test]
    fn navigation_policy_matches_original_hosts_and_rejects_lookalikes() {
        for address in [
            "about:blank",
            "https://fxg.jinritemai.com/ffa/g/list",
            "https://sso.douyin.com/login",
            "https://www.shoppingads.cn/",
        ] {
            assert!(allowed(address), "{address}");
        }
        for address in [
            "http://fxg.jinritemai.com/",
            "https://fxg.jinritemai.com.evil/",
            "https://user:pass@fxg.jinritemai.com/",
            "https://fxg.jinritemai.com:444/",
            "https://sub.www.shoppingads.cn/",
            "javascript:alert(1)",
        ] {
            assert!(!allowed(address), "{address}");
        }
    }
}
