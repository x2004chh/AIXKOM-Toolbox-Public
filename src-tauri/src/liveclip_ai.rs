//! Blocking OpenAI-compatible transport. Run from a blocking task, never from the UI thread.
//! The native side owns credentials and binds each run to a single endpoint and model.
pub(crate) mod selection;

const LEGACY_PROMPT: &str = include_str!("liveclip_ai/fashion.txt");

// Credentials use a dedicated IPC channel and never enter bridge traces, task input or events.
#[tauri::command]
pub(crate) async fn liveclip_ai(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, crate::ShellState>,
    request: serde_json::Value,
) -> Result<serde_json::Value, String> {
    if window.label() != "main" || crate::liveclip_entry::runtime(&state).is_none() {
        return Err("AI 接口仅供本机剪辑工作台使用。".into());
    }
    if request["action"]=="preview" {
        let instance=crate::liveclip_entry::runtime(&state).and_then(|r|r.host.entered().ok().flatten()).ok_or("请先打开剪辑工作台")?;
        return tauri::async_runtime::spawn_blocking(move||instance.preview_ai(request)).await.map_err(|_|"预览失败")?;
    }
    let root = state.info.data_root.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let action = request["action"].as_str().ok_or("模型设置请求无效。")?;
        let mut data = settings(&root, action, &request)?;
        data["legacy_prompt"] = serde_json::Value::String(LEGACY_PROMPT.trim().into());
        Ok(data)
    })
    .await
    .map_err(|_| "模型设置操作失败，请重试。".to_owned())?
}

use reqwest::{
    Url,
    blocking::{Client, RequestBuilder},
    redirect::Policy,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    net::IpAddr,
    path::Path,
    time::Duration,
};

const BASALT: &str = "http://127.0.0.1:8093/v1";
const CONFIG_FILE: &str = "liveclip-ai.dpapi";
const CONFIG_ERROR: &str = "无法读取本机 AI 设置，请确认 Windows 用户，必要时清除后重新配置。";
const INVALID_URL: &str =
    "请输入不含账号、参数或密钥的接口地址。仅本机可使用 HTTP，其他地址须使用 HTTPS。";
const INVALID_RESPONSE: &str = "模型响应格式不符合 OpenAI 兼容接口，请检查地址与模型。";
const MAX_RESPONSE: u64 = 2 * 1024 * 1024;
type AiResult<T> = Result<T, String>;

// Intentionally no Debug impl. Only the explicit public summary crosses IPC.
#[derive(Serialize, Deserialize)]
struct Config {
    base_url: String,
    model: String,
    #[serde(default)]
    api_key: String,
    #[serde(default)]
    prompt: String,
}

fn endpoint(text: &str) -> AiResult<(String, bool)> {
    let raw = text.trim();
    if raw.len() > 2048
        || raw.contains(['\\', '?', '#', '@'])
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        || !raw.contains("://")
    {
        return Err(INVALID_URL.into());
    }
    let mut url = Url::parse(raw).map_err(|_| INVALID_URL)?;
    if !url.username().is_empty() || url.password().is_some() || url.port() == Some(0) {
        return Err(INVALID_URL.into());
    }
    // Do not send local model prompts to an address obtained via hostname lookup.
    if url.host_str() == Some("localhost") && url.scheme() == "http" {
        url.set_host(Some("127.0.0.1")).map_err(|_| INVALID_URL)?;
    }
    let host = url.host_str().ok_or(INVALID_URL)?.trim_matches(['[', ']']);
    let local = host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if !(url.scheme() == "https" || (url.scheme() == "http" && local)) {
        return Err(INVALID_URL.into());
    }
    let path = url.path().trim_end_matches('/');
    let path = path
        .strip_suffix("/chat/completions")
        .or_else(|| path.strip_suffix("/models"))
        .unwrap_or(path)
        .trim_end_matches('/');
    let base = format!(
        "{}{}",
        url.origin().ascii_serialization(),
        if path.is_empty() { "/v1" } else { path }
    );
    Ok((base, local))
}

fn valid_model(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control)
}

impl Config {
    fn id(&self) -> String {
        let input = format!("{}\n{}", self.base_url, self.model);
        format!("{:x}", Sha256::digest(input.as_bytes()))
    }

    fn summary(&self) -> AiResult<Value> {
        let (_, local) = endpoint(&self.base_url)?;
        Ok(json!({
            "base_url":self.base_url, "model":self.model, "prompt":self.prompt,
            "has_key":!self.api_key.is_empty(), "local":local, "config_id":self.id(),
        }))
    }

    fn validate(&self) -> AiResult<()> {
        if !self.model.is_empty() && !valid_model(&self.model) {
            return Err("请输入有效的模型名称。".into());
        }
        if self.prompt.chars().count() > 4000 {
            return Err("自定义提示词不能超过 4000 个字符。".into());
        }
        if self.api_key.len() > 4096 || !self.api_key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("密钥含有空格、换行或无效字符。".into());
        }
        if self.api_key.len() >= 8
            && [&self.base_url, &self.model, &self.prompt]
                .iter()
                .any(|field| field.contains(&self.api_key))
        {
            return Err("请仅在密钥栏填写 API Key。".into());
        }
        Ok(())
    }

    fn load(root: &Path) -> AiResult<Self> {
        let path = root.join(CONFIG_FILE);
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Ok(Self {
                    base_url: BASALT.into(),
                    model: String::new(),
                    api_key: String::new(),
                    prompt: String::new(),
                });
            }
            Err(_) => return Err(CONFIG_ERROR.into()),
        };
        let mut data = Vec::new();
        file.take(65537)
            .read_to_end(&mut data)
            .map_err(|_| CONFIG_ERROR)?;
        if data.is_empty() || data.len() > 65536 {
            return Err(CONFIG_ERROR.into());
        }
        let plain = protect(&data, true)?;
        let mut config: Self = serde_json::from_slice(&plain).map_err(|_| CONFIG_ERROR)?;
        config.base_url = endpoint(&config.base_url)?.0;
        config.validate()?;
        Ok(config)
    }

    fn updated(mut self, payload: &Value) -> AiResult<Self> {
        let value = |k: &str| -> AiResult<Option<&str>> {
            payload
                .get(k)
                .filter(|v| !v.is_null())
                .map(|v| {
                    v.as_str()
                        .map(str::trim)
                        .ok_or_else(|| "AI 设置字段格式错误。".to_owned())
                })
                .transpose()
        };
        let (url, _) = endpoint(value("base_url")?.unwrap_or(&self.base_url))?;
        if url != self.base_url || payload["clear_key"] == true {
            self.api_key.clear();
        }
        self.base_url = url;
        if let Some(s) = value("api_key")?.filter(|s| !s.is_empty()) {
            self.api_key = s.to_owned();
        }
        if let Some(s) = value("model")? {
            self.model = s.to_owned();
        }
        if let Some(s) = value("prompt")? {
            self.prompt = s.to_owned();
        }
        self.validate()?;
        Ok(self)
    }

    fn save(&self, root: &Path) -> AiResult<()> {
        if self.model.is_empty() {
            return Err("请先填写或选择模型。".into());
        }
        let plain = serde_json::to_vec(self).map_err(|_| CONFIG_ERROR)?;
        let sealed = protect(&plain, false)?;
        let error = "无法在本机保存 AI 设置。";
        let mut file = tempfile::NamedTempFile::new_in(root).map_err(|_| error)?;
        file.write_all(&sealed).map_err(|_| error)?;
        file.as_file().sync_all().map_err(|_| error)?;
        file.persist(root.join(CONFIG_FILE)).map_err(|_| error)?;
        Ok(())
    }
}

// DPAPI protects the whole endpoint + model + key tuple under the current Windows user.
pub(crate) fn protect(bytes: &[u8], decrypt: bool) -> AiResult<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into().map_err(|_| CONFIG_ERROR)?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // SAFETY: DPAPI borrows the input bytes during the call and allocates one output buffer.
    let success = unsafe {
        if decrypt {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null_mut(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptProtectData(
                &input,
                null(),
                null(),
                null_mut(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if success == 0 || output.pbData.is_null() {
        return Err(CONFIG_ERROR.into());
    }
    // SAFETY: copy the returned bytes before releasing the DPAPI allocation exactly once.
    unsafe {
        let data = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(data)
    }
}

pub(crate) struct Session {
    client: Client,
    config: Config,
    local: bool,
}

impl Session {
    fn new(config: Config) -> AiResult<Self> {
        let (_, local) = endpoint(&config.base_url)?;
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(180))
            .build()
            .map_err(|_| "模型连接初始化失败。")?;
        Ok(Self {
            client,
            config,
            local,
        })
    }

    pub(crate) fn id(&self) -> String {
        self.config.id()
    }
    pub(crate) fn is_local(&self) -> bool {
        self.local
    }
    pub(crate) fn prompt(&self) -> &str {
        &self.config.prompt
    }

    fn request(&self, mut request: RequestBuilder) -> AiResult<Value> {
        if !self.config.api_key.is_empty() {
            request = request.bearer_auth(&self.config.api_key);
        }
        let response = request.send().map_err(|err| {
            if err.is_timeout() {
                "模型响应超时，请重试或缩短单次分析的字幕。"
            } else if self.local {
                "无法连接本机模型，请检查服务是否已启动、端口是否正确。"
            } else {
                "无法连接模型服务，请检查接口地址、证书和网络。"
            }
        })?;
        let status = response.status();
        if !status.is_success() {
            let error = match status.as_u16() {
                300..=399 => "出于密钥保护，未跟随重定向，请填写最终接口地址。",
                401 | 403 => "模型服务拒绝授权，请检查 API Key。",
                404 => "接口或模型不存在，请检查服务地址与模型 ID。",
                408 | 504 => "模型服务超时，请稍后重试。",
                413 => "模型请求过大，请缩短分析内容。",
                429 => "模型服务繁忙或额度不足，请稍后重试。",
                _ => "模型服务未能处理请求，请检查兼容接口、模型和上下文长度。",
            };
            return Err(format!(
                "{error} (HTTP {status_code})",
                status_code = status.as_u16()
            ));
        }
        let mut bytes = Vec::new();
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "读取模型响应失败。")?;
        if bytes.len() as u64 > MAX_RESPONSE {
            return Err("模型响应过大。".into());
        }
        serde_json::from_slice(&bytes).map_err(|_| INVALID_RESPONSE.into())
    }

    pub(crate) fn publisher_model(&self) -> AiResult<String> {
        if !self.local || !self.models()?.contains(&self.config.model){return Err("未检测到已配置的本机模型".into());}
        Ok(self.config.model.clone())
    }
    fn models(&self) -> AiResult<Vec<String>> {
        let request = self
            .client
            .get(format!("{}/models", self.config.base_url))
            .timeout(Duration::from_secs(18));
        let data = self.request(request)?;
        let rows = data["data"].as_array().ok_or(INVALID_RESPONSE)?;
        let mut ids = Vec::new();
        for row in rows {
            if let Some(id) = row["id"].as_str().filter(|s| valid_model(s)) {
                if self.config.api_key.len() >= 8 && id.contains(&self.config.api_key) {
                    return Err(INVALID_RESPONSE.into());
                }
                if !ids.iter().any(|x| x == id) {
                    ids.push(id.to_owned());
                }
            }
            if ids.len() == 512 {
                break;
            }
        }
        if ids.is_empty() {
            return Err("接口未返回可用模型，可手动填写模型 ID 测试。".into());
        }
        Ok(ids)
    }

    pub(crate) fn chat(&self, system: &str, user: &str) -> AiResult<String> {
        self.complete(system, user, 4096)
    }

    fn complete(&self, system: &str, user: &str, max_tokens: u32) -> AiResult<String> {
        if system.len().saturating_add(user.len()) > 512 * 1024 {
            return Err("单次分析内容过长，请缩短字幕。".into());
        }
        let mut body = json!({
            "model":self.config.model, "stream":false, "temperature":0.1,
            "max_tokens":max_tokens,
            "messages":[{"role":"system","content":system},{"role":"user","content":user}]
        });
        if self.local && self.config.model.to_ascii_lowercase().contains("qwen") {
            body["chat_template_kwargs"] = json!({"enable_thinking":false});
        }
        let request = self
            .client
            .post(format!("{}/chat/completions", self.config.base_url))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(&body).map_err(|_| "无法准备模型请求。")?);
        let response = self.request(request)?;
        let choice = &response["choices"][0];
        if choice["finish_reason"] == "length" {
            return Err("模型输出达到长度上限，请减少选段数量或缩短提示。".into());
        }
        let message = &choice["message"];
        let raw = message["content"].as_str().unwrap_or_default().trim();
        let text = raw.rsplit_once("</think>").map_or(raw, |(_, s)| s.trim());
        if text.starts_with("<think>")
            || (text.is_empty()
                && (raw.contains("</think>")
                    || message["reasoning_content"].is_string()
                    || message["reasoning"].is_string()))
        {
            return Err("模型仅返回了思考过程，请关闭深度思考或切换模型后重试。".into());
        }
        if text.is_empty()
            || (self.config.api_key.len() >= 8 && text.contains(&self.config.api_key))
        {
            return Err(INVALID_RESPONSE.into());
        }
        Ok(text.to_owned())
    }
}

pub(crate) fn session(root: &Path) -> AiResult<Session> {
    let config = Config::load(root)?;
    if config.model.is_empty() {
        return Err("请先在录制与切片设置中配置 AI 接口和模型。".into());
    }
    Session::new(config)
}

pub(crate) fn settings(root: &Path, action: &str, payload: &Value) -> AiResult<Value> {
    match action {
        "get" => Config::load(root)?.summary(),
        "clear" => {
            match fs::remove_file(root.join(CONFIG_FILE)) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(_) => return Err("清除 AI 设置失败。".into()),
            }
            Config::load(root)?.summary()
        }
        "save" => {
            let config = Config::load(root)?.updated(payload)?;
            config.save(root)?;
            config.summary()
        }
        "probe" => {
            let config = Config::load(root)?.updated(payload)?;
            let mut summary = config.summary()?;
            let client = Session::new(config)?;
            summary["models"] = if client.config.model.is_empty() {
                json!(client.models()?)
            } else {
                client.complete(
                    "只返回一个 JSON 对象，不要解释。/no_think",
                    r#"连接测试。请回复 {"ok":true}。"#,
                    768,
                )?;
                json!([client.config.model])
            };
            Ok(summary)
        }
        _ => Err("未知的模型设置操作。".into()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        thread,
    };

    pub(crate) fn local_response(
        status: u16,
        extra: &str,
        data: Value,
    ) -> (String, thread::JoinHandle<(String, bool, Vec<u8>)>) {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        let extra = extra.to_owned();
        let handle = thread::spawn(move || {
            let (mut stream, _) = socket.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&stream);
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut length = 0;
            let mut auth = false;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                let lower = line.trim().to_ascii_lowercase();
                if let Some(n) = lower.strip_prefix("content-length: ") {
                    length = n.parse().unwrap();
                }
                if lower == "authorization: bearer example-liveclip-token" {
                    auth = true;
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let text = data.to_string();
            write!(stream,"HTTP/1.1 {status} Test\r\nConnection: close\r\nContent-Length: {}\r\n{extra}\r\n{text}",text.len()).unwrap();
            (first, auth, body)
        });
        (format!("http://{addr}/v1"), handle)
    }

    #[test]
    fn http_must_be_local_and_credentials_are_not_urls() {
        for bad in [
            "http://external.example/v1",
            "http://localhost.example",
            "http://localhost:0",
            "http://127.0.0.1@external.example",
            "https://user:pass@example.org",
            "https://example.org/?key=secret",
            "https://example.org/#test",
            "file:///tmp/test",
            "http://192.168.0.1",
        ] {
            assert!(endpoint(bad).is_err());
        }
        assert_eq!(
            endpoint("http://localhost:8093/").unwrap(),
            (BASALT.to_owned(), true)
        );
        assert!(endpoint("http://[::1]:8080/v1").unwrap().1);
        assert_eq!(
            endpoint("https://provider.example/proxy/v1/chat/completions").unwrap(),
            ("https://provider.example/proxy/v1".to_owned(), false)
        );
    }

    #[test]
    fn dpapi_hides_the_key_and_does_not_reuse_it_on_endpoint_change() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let config = json!({"base_url":BASALT,"model":"mock","api_key":"example-liveclip-token","prompt":"看版型"});
        let saved = settings(root, "save", &config).unwrap();
        assert_eq!(saved["has_key"], true);
        assert!(!saved.to_string().contains("example-liveclip-token"));
        let sealed = fs::read(root.join(CONFIG_FILE)).unwrap();
        assert!(!String::from_utf8_lossy(&sealed).contains("example-liveclip-token"));
        let client = session(root).unwrap();
        assert!(client.is_local());
        assert_eq!(client.id(), saved["config_id"]);
        assert_eq!(client.prompt(), "看版型");
        let same = settings(root, "save", &json!({"base_url":BASALT,"api_key":""})).unwrap();
        assert_eq!(same["has_key"], true);
        let changed =
            settings(root, "save", &json!({"base_url":"https://example.org/v1"})).unwrap();
        assert_eq!(changed["has_key"], false);
        assert_ne!(changed["config_id"], saved["config_id"]);
        assert_eq!(client.id(), saved["config_id"]);
        assert!(session(root).unwrap().config.api_key.is_empty());
        fs::write(root.join(CONFIG_FILE), b"broken").unwrap();
        assert!(settings(root, "get", &Value::Null).is_err());
        let cleared = settings(root, "clear", &Value::Null).unwrap();
        assert_eq!(cleared["model"], "");
        assert!(session(root).is_err());
    }

    #[test]
    fn local_models_probe_is_ephemeral_and_chat_accepts_only_message_content() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (url, received) = local_response(
            200,
            "",
            json!({"data":[{"id":"qwen-test"},{"id":"qwen-test"}]}),
        );
        let probe = settings(
            root,
            "probe",
            &json!({"base_url":url,"model":"","api_key":"example-liveclip-token"}),
        )
        .unwrap();
        assert_eq!(probe["models"], json!(["qwen-test"]));
        let (line, auth, _) = received.join().unwrap();
        assert!(line.starts_with("GET /v1/models ") && auth);
        assert!(!root.join(CONFIG_FILE).exists());

        let (url, received) = local_response(
            200,
            "",
            json!({"choices":[{"message":{"content":"<think>内部</think>\n{\"clips\":[]}"}}]}),
        );
        settings(
            root,
            "save",
            &json!({"base_url":url,"model":"Qwen-test","api_key":"example-liveclip-token"}),
        )
        .unwrap();
        let text = session(root)
            .unwrap()
            .chat("做选段", "一段合成字幕")
            .unwrap();
        assert_eq!(text, "{\"clips\":[]}");
        let (line, auth, body) = received.join().unwrap();
        assert!(line.starts_with("POST /v1/chat/completions ") && auth);
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["messages"][1]["content"], "一段合成字幕");
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
        assert!(!body.to_string().contains("example-liveclip-token"));
    }

    #[test]
    fn redirect_or_provider_error_does_not_leak_credentials() {
        let dir = tempfile::tempdir().unwrap();
        for status in [302, 401] {
            let (url, received) = local_response(
                status,
                "Location: http://127.0.0.1:1/\r\n",
                json!({"error":"example-liveclip-token"}),
            );
            let err = settings(
                dir.path(),
                "probe",
                &json!({"base_url":url,"model":"mock","api_key":"example-liveclip-token"}),
            )
            .unwrap_err();
            assert!(err.contains(&status.to_string()));
            assert!(!err.contains("example-liveclip-token"));
            received.join().unwrap();
        }
    }
}
