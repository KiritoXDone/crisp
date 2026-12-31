//! Explicit translation POST and model list GET. No redirects, cookies or body logging.
#![forbid(unsafe_code)]

use crate::TranslationProvider;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs},
    time::{Duration, Instant},
};

pub const OLLAMA: &str = "http://127.0.0.1:11434/api/chat";
pub const OPENAI: &str = "https://api.openai.com/v1/chat/completions";
pub const DEEPL: &str = "https://api-free.deepl.com/v2/translate";
const BILIBILI: &str = "https://index-translate.bilibili.com/v1/chat/completions";
pub(crate) const LIMIT: usize = 1 << 20;

// Header names and versions come only from the selected wire protocol.
// All transports receive the same validated headers.
#[derive(Clone, Copy)]
enum Auth<'a> {
    None,
    Bearer(Option<&'a str>),
    Messages(Option<&'a str>),
    DeepL(&'a str),
}

impl Auth<'_> {
    fn headers(self, local: bool) -> io::Result<Vec<(&'static str, String)>> {
        let key = match self {
            Self::Bearer(key) | Self::Messages(key) => key,
            Self::DeepL(key) => Some(key),
            Self::None => return Ok(Vec::new()),
        };
        if (!local && key.is_none()) || key.is_some_and(|s| !valid_key(s)) {
            return Err(missing_key());
        }
        let mut headers = Vec::new();
        if matches!(self, Self::Messages(_)) {
            headers.push(("anthropic-version", "2023-06-01".to_owned()));
            if let Some(key) = key {
                headers.push(("x-api-key", key.to_owned()));
            }
        } else if let Some(key) = key {
            let scheme = if matches!(self, Self::DeepL(_)) {
                "DeepL-Auth-Key"
            } else {
                "Bearer"
            };
            headers.push(("Authorization", format!("{scheme} {key}")));
        }
        Ok(headers)
    }
}

pub struct HttpTransport {
    pub endpoint: String,
    pub timeout: Duration,
    pub allow_insecure_http: bool,
}

pub(crate) struct Endpoint<'a> {
    tls: bool,
    authority: &'a str,
    pub host: &'a str,
    pub port: u16,
    pub path: &'a str,
}

fn invalid_url() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "invalid translation endpoint (use an HTTP(S) URL without credentials or query)",
    )
}

impl Endpoint<'_> {
    pub(crate) fn local(&self) -> bool {
        self.host.eq_ignore_ascii_case("localhost")
            || self.host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    }
}

impl HttpTransport {
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            timeout: Duration::from_secs(20),
            allow_insecure_http: false,
        }
    }

    pub(crate) fn parse(&self) -> io::Result<Endpoint<'_>> {
        let url = &self.endpoint;
        if url.len() > 4096
            || !url.bytes().all(|b| b.is_ascii_graphic())
            || url.contains(['@', '#', '?', '\\', '"'])
        {
            return Err(invalid_url());
        }
        let (scheme, rest) = url.split_once("://").ok_or_else(invalid_url)?;
        let tls = match scheme {
            "http" => false,
            "https" => true,
            _ => return Err(invalid_url()),
        };
        let (authority, mut path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        if path.is_empty() {
            path = "/";
        }
        let (host, suffix) = if let Some(ip) = authority.strip_prefix('[') {
            let (ip, suffix) = ip.split_once(']').ok_or_else(invalid_url)?;
            ip.parse::<std::net::Ipv6Addr>()
                .map_err(|_| invalid_url())?;
            (ip, suffix)
        } else {
            let (host, suffix) = authority.split_at(authority.find(':').unwrap_or(authority.len()));
            if host.is_empty()
                || !host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
            {
                return Err(invalid_url());
            }
            (host, suffix)
        };
        let port = match suffix {
            "" if tls => 443,
            "" => 80,
            s => s
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .filter(|p| *p > 0)
                .ok_or_else(invalid_url)?,
        };
        let endpoint = Endpoint {
            tls,
            authority,
            host,
            port,
            path,
        };
        if !tls && !endpoint.local() && !self.allow_insecure_http {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "non-loopback HTTP requires HTTPS or allow_insecure_http",
            ));
        }
        Ok(endpoint)
    }

    fn post(&self, body: Value, auth: Auth<'_>) -> io::Result<Value> {
        self.json(Some(&body.to_string()), auth, "")
    }

    // Only the bounded model pager can add a query to the validated URL.
    fn json(&self, input: Option<&str>, auth: Auth<'_>, query: &str) -> io::Result<Value> {
        let mut url = self.parse()?;
        let mut headers = auth.headers(url.local())?;
        if input.is_none() {
            // Each picker opening asks for the current account's catalog.
            headers.push(("Cache-Control", "no-cache, no-store".to_owned()));
        }
        let timeout = self.timeout.min(Duration::from_secs(45));
        let path;
        if !query.is_empty() {
            path = format!("{}{query}", url.path);
            url.path = &path;
        }
        let (status, data) = if url.tls {
            #[cfg(not(windows))]
            let endpoint = format!("{}{query}", self.endpoint);
            #[cfg(target_os = "macos")]
            let result = crate::macos::https(&endpoint, &headers, input, timeout);
            #[cfg(windows)]
            let result = crate::http_windows::https(&url, &headers, input, timeout);
            #[cfg(target_os = "linux")]
            let result = curl(&endpoint, &headers, input, timeout);
            result?
        } else {
            plain(&url, &headers, input, timeout)?
        };
        if !(200..300).contains(&status) {
            return Err(io::Error::other(format!(
                "translation HTTP status {status}"
            )));
        }
        serde_json::from_slice(&data).map_err(|_| bad_response())
    }
}

pub(crate) fn list_models(
    provider: &str,
    endpoint: &str,
    key: Option<&str>,
) -> io::Result<(Vec<String>, bool)> {
    use crisp_core::translation::{MAX_MODELS, route, strip_route, valid_model};
    let base =
        strip_route(endpoint, route(provider).ok_or_else(invalid_url)?).ok_or_else(invalid_url)?;
    let (path, auth) = match provider {
        "responses" | "openai" => ("/models", Auth::Bearer(key)),
        "messages" => ("/models", Auth::Messages(key)),
        "ollama" if key.is_none() => ("/api/tags", Auth::None),
        _ => return Err(invalid_url()),
    };
    let mut http = HttpTransport::new(format!("{base}{path}"));
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut query = String::new();
    let mut ids = std::collections::BTreeSet::new();
    let local = provider == "ollama";
    let acceptable =
        |name: &str| valid_model(name) && key.is_none_or(|secret| !name.contains(secret));
    // Ignore arbitrary URLs and labels from remote servers. A continuation
    // can only be a validated identifier on the very same endpoint.
    for _ in 0..12 {
        http.timeout = remaining(deadline)?;
        let page = http.json(None, auth, &query)?;
        let entries = page[if local { "models" } else { "data" }]
            .as_array()
            .ok_or_else(bad_response)?;
        for item in entries {
            let name = if local {
                item.get("name").or_else(|| item.get("model"))
            } else {
                item.get("id")
            };
            if let Some(id) = name.and_then(Value::as_str).filter(|id| acceptable(id)) {
                if ids.len() == MAX_MODELS && !ids.contains(id) {
                    return Ok((ids.into_iter().collect(), true));
                }
                ids.insert(id.to_owned());
            }
        }
        if local || page["has_more"].as_bool() != Some(true) {
            return Ok((ids.into_iter().collect(), false));
        }
        let last = page["last_id"]
            .as_str()
            .filter(|id| acceptable(id))
            .ok_or_else(bad_response)?;
        let field = if provider == "messages" {
            "after_id"
        } else {
            "after"
        };
        let next = format!("?{field}={}", last.replace('/', "%2F").replace(':', "%3A"));
        if next == query {
            return Err(bad_response());
        }
        query = next;
    }
    Ok((ids.into_iter().collect(), true))
}

pub(crate) fn valid_key(value: &str) -> bool {
    !value.is_empty() && value.len() <= 8192 && value.bytes().all(|b| b.is_ascii_graphic())
}

fn missing_key() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "missing or invalid translation API key",
    )
}

fn bad_response() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid or oversized translation response",
    )
}

#[cfg(target_os = "linux")]
fn curl(
    endpoint: &str,
    headers: &[(&str, String)],
    input: Option<&str>,
    timeout: Duration,
) -> io::Result<(u16, Vec<u8>)> {
    // Everything sensitive is a quoted stdin option. Disable .curlrc, URL
    // globbing and redirects so a request cannot be replayed to another host.
    fn quote(s: &str) -> String {
        s.replace('\\', "\\\\").replace('"', "\\\"")
    }
    let mut config = format!("url = \"{}\"\n", quote(endpoint));
    if let Some(body) = input {
        config.push_str(&format!(
            "header = \"Content-Type: application/json\"\ndata-binary = \"{}\"\n",
            quote(body)
        ));
    }
    for (name, value) in headers {
        config.push_str(&format!("header = \"{name}: {}\"\n", quote(value)));
    }
    let mut cmd = std::process::Command::new("curl");
    cmd.args([
        "--disable",
        "--globoff",
        "--proto",
        "=https",
        "--tlsv1.2",
        "--silent",
        "--show-error",
        "--max-time",
        &timeout.as_secs().max(1).to_string(),
        "--max-filesize",
        &LIMIT.to_string(),
        "--write-out",
        "%{http_code}",
        "--config",
        "-",
    ]);
    let mut data = crate::child::exchange(&mut cmd, config.into_bytes(), LIMIT + 3, timeout)?;
    let end = data.len().checked_sub(3).ok_or_else(bad_response)?;
    let code = std::str::from_utf8(&data[end..])
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or_else(bad_response)?;
    data.truncate(end);
    Ok((code, data))
}

// Reset the socket timeout on each syscall, never the total deadline.
struct Socket(TcpStream, Instant);

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or(io::ErrorKind::TimedOut.into())
}

impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.set_read_timeout(Some(remaining(self.1)?))?;
        self.0.read(buf).map_err(|e| {
            if e.kind() == io::ErrorKind::WouldBlock {
                io::ErrorKind::TimedOut.into()
            } else {
                e
            }
        })
    }
}

fn plain(
    url: &Endpoint<'_>,
    headers: &[(&str, String)],
    body: Option<&str>,
    timeout: Duration,
) -> io::Result<(u16, Vec<u8>)> {
    let deadline = Instant::now() + timeout;
    // Never trust a DNS record for "localhost" to decide where user text goes.
    let addresses = if url.host.eq_ignore_ascii_case("localhost") {
        vec![
            SocketAddr::from(([127, 0, 0, 1], url.port)),
            SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, url.port)),
        ]
    } else {
        (url.host, url.port).to_socket_addrs()?.collect()
    };
    let mut connection = Err(io::ErrorKind::AddrNotAvailable.into());
    for addr in addresses {
        connection =
            TcpStream::connect_timeout(&addr, remaining(deadline)?.min(Duration::from_secs(4)));
        if connection.is_ok() {
            break;
        }
    }
    let mut stream = connection?;
    let method = if body.is_some() { "POST" } else { "GET" };
    let mut request = format!(
        "{method} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        url.path, url.authority
    );
    if let Some(data) = body {
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            data.len()
        ));
    }
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body.unwrap_or_default());
    let mut data = request.as_bytes();
    while !data.is_empty() {
        stream.set_write_timeout(Some(remaining(deadline)?))?;
        let sent = stream.write(data)?;
        if sent == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        data = &data[sent..];
    }
    response(BufReader::new(Socket(stream, deadline)))
}

fn response(mut reader: BufReader<Socket>) -> io::Result<(u16, Vec<u8>)> {
    let mut budget = 65536usize;
    let mut line = |reader: &mut BufReader<Socket>| -> io::Result<String> {
        let mut s = String::new();
        reader.take(budget.min(8192) as u64).read_line(&mut s)?;
        if !s.ends_with("\r\n") {
            return Err(bad_response());
        }
        budget -= s.len();
        s.truncate(s.len() - 2);
        Ok(s)
    };
    let status = line(&mut reader)?;
    let mut words = status.split_ascii_whitespace();
    if !matches!(words.next(), Some("HTTP/1.1" | "HTTP/1.0")) {
        return Err(bad_response());
    }
    let code = words
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(bad_response)?;
    if !(200..300).contains(&code) {
        return Ok((code, vec![]));
    }
    let mut length = None;
    let mut chunked = false;
    loop {
        let header = line(&mut reader)?;
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').ok_or_else(bad_response)?;
        if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return Err(bad_response());
            }
            length = Some(value.trim().parse::<usize>().map_err(|_| bad_response())?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            if chunked || !value.trim().eq_ignore_ascii_case("chunked") {
                return Err(bad_response());
            }
            chunked = true;
        }
    }
    let mut data = Vec::new();
    if chunked && length.is_some() {
        return Err(bad_response());
    }
    if !chunked && length.is_none() {
        reader.take(LIMIT as u64 + 1).read_to_end(&mut data)?;
        if data.len() > LIMIT {
            return Err(bad_response());
        }
    } else {
        loop {
            let size = match length {
                Some(n) => n,
                None => {
                    let s = line(&mut reader)?;
                    usize::from_str_radix(s.split(';').next().unwrap().trim(), 16)
                        .map_err(|_| bad_response())?
                }
            };
            if size == 0 {
                if chunked {
                    while !line(&mut reader)?.is_empty() {}
                }
                break;
            }
            let offset = data.len();
            if size > LIMIT - offset {
                return Err(bad_response());
            }
            data.resize(offset + size, 0);
            reader.read_exact(&mut data[offset..])?;
            if !chunked {
                break;
            }
            if !line(&mut reader)?.is_empty() {
                return Err(bad_response());
            }
        }
    }
    Ok((code, data))
}

pub struct OllamaProvider {
    pub http: HttpTransport,
    pub model: String,
}
pub struct OpenAiCompatProvider {
    pub http: HttpTransport,
    pub model: String,
    pub api_key: Option<String>,
}
pub struct DeepLProvider {
    pub http: HttpTransport,
    pub api_key: String,
}

fn translated(text: &Value, secret: Option<&str>) -> io::Result<String> {
    text.as_str()
        .filter(|s| !s.trim().is_empty() && !secret.is_some_and(|key| s.contains(key)))
        .map(str::to_owned)
        .ok_or_else(bad_response)
}

fn chat(model: &str, text: &str, source: Option<&str>, target: &str) -> Value {
    let prompt = instructions(source, target);
    json!({"model":model, "stream":false, "messages":[{"role":"system","content":prompt},{"role":"user","content":text}]})
}

fn instructions(source: Option<&str>, target: &str) -> String {
    format!(
        "Translate from {} to {target}. Preserve every [[CRISP_0]]-style token verbatim. Return only translated text.",
        source.unwrap_or("the detected language")
    )
}

impl TranslationProvider for OllamaProvider {
    fn name(&self) -> &str {
        "ollama"
    }
    fn ascii_placeholders(&self) -> bool {
        true
    }
    fn translate(&self, text: &str, source: Option<&str>, target: &str) -> io::Result<String> {
        let reply = self
            .http
            .post(chat(&self.model, text, source, target), Auth::None)?;
        translated(&reply["message"]["content"], None)
    }
}
impl TranslationProvider for OpenAiCompatProvider {
    fn name(&self) -> &str {
        "openai"
    }
    fn ascii_placeholders(&self) -> bool {
        true
    }
    fn translate(&self, text: &str, source: Option<&str>, target: &str) -> io::Result<String> {
        let key = self.api_key.as_deref();
        let reply = self
            .http
            .post(chat(&self.model, text, source, target), Auth::Bearer(key))?;
        translated(&reply["choices"][0]["message"]["content"], key)
    }
}

// Deliberately separate from configurable OpenAI-compatible servers. Selecting
// this provider can only send text to Bilibili's public translation endpoint.
pub(crate) struct Bilibili;

impl Bilibili {
    fn request(text: &str, source: Option<&str>, target: &str) -> Value {
        let target = match target {
            "zh" | "zh-Hans" | "zh-CN" => "Simplified Chinese",
            "zh-Hant" | "zh-TW" => "Traditional Chinese",
            "en" => "English",
            _ => target,
        };
        let prompt = format!("{}\n\n{text}", instructions(source, target));
        json!({
            "model":"Index-Translate-9B",
            "messages":[{"role":"user", "content":prompt}],
            "temperature":0, "max_tokens":4096, "stream":false,
            "chat_template_kwargs":{"enable_thinking":false},
        })
    }

    fn response(reply: &Value) -> io::Result<String> {
        let choice = &reply["choices"][0];
        if !reply["error"].is_null() || choice["finish_reason"] != "stop" {
            return Err(bad_response());
        }
        translated(&choice["message"]["content"], None)
    }
}

impl TranslationProvider for Bilibili {
    fn name(&self) -> &str {
        "bilibili"
    }

    fn ascii_placeholders(&self) -> bool {
        true
    }

    fn translate(&self, text: &str, source: Option<&str>, target: &str) -> io::Result<String> {
        let reply =
            HttpTransport::new(BILIBILI).post(Self::request(text, source, target), Auth::None)?;
        Self::response(&reply)
    }
}

#[test]
fn public_translation_is_text_only_and_requires_a_complete_result() {
    let request = Bilibili::request("Read [[CRISP_0]]", None, "zh");
    assert_eq!(request["model"], "Index-Translate-9B");
    assert_eq!(request["chat_template_kwargs"]["enable_thinking"], false);
    assert_eq!(request["stream"], false);
    let messages = request["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["role"], "user");
    let prompt = messages[0]["content"].as_str().unwrap();
    assert!(prompt.contains("Simplified Chinese") && prompt.ends_with("Read [[CRISP_0]]"));
    assert!(Auth::None.headers(false).unwrap().is_empty());
    assert!(Auth::Bearer(None).headers(false).is_err());

    let mut reply =
        json!({"choices":[{"finish_reason":"stop","message":{"content":"请阅读 [[CRISP_0]]"}}]});
    assert_eq!(Bilibili::response(&reply).unwrap(), "请阅读 [[CRISP_0]]");
    reply["choices"][0]["finish_reason"] = json!("length");
    assert!(Bilibili::response(&reply).is_err());
    assert!(Bilibili::response(&json!({"error":"busy"})).is_err());
}

impl TranslationProvider for DeepLProvider {
    fn name(&self) -> &str {
        "deepl"
    }
    fn ascii_placeholders(&self) -> bool {
        true
    }
    fn translate(&self, text: &str, source: Option<&str>, target: &str) -> io::Result<String> {
        let tag = target.replace('_', "-").to_ascii_uppercase();
        let target = match tag.as_str() {
            "ZH" | "ZH-HANS" | "ZH-CN" | "ZH-SG" => "ZH-HANS",
            "ZH-HANT" | "ZH-TW" | "ZH-HK" => "ZH-HANT",
            "EN" => "EN-US",
            "EN-US" | "EN-GB" | "PT-BR" | "PT-PT" => &tag,
            _ => tag.split('-').next().unwrap(),
        };
        let mut payload = json!({"target_lang":target, "text":[text]});
        if let Some(lang) = source {
            payload["source_lang"] =
                Value::String(lang.split(['-', '_']).next().unwrap().to_ascii_uppercase());
        }
        let reply = self.http.post(payload, Auth::DeepL(&self.api_key))?;
        translated(&reply["translations"][0]["text"], Some(&self.api_key))
    }
}

/// The two block-oriented protocols differ in request shape and auth. Only
/// final text blocks are translation results. Never display tool calls,
/// reasoning, a refusal, or a partial answer as a successful translation.
pub(crate) enum TextProtocol {
    Responses,
    Messages,
}

pub(crate) struct TextApi {
    pub protocol: TextProtocol,
    pub http: HttpTransport,
    pub model: String,
    pub api_key: Option<String>,
}

impl TranslationProvider for TextApi {
    fn name(&self) -> &str {
        match self.protocol {
            TextProtocol::Responses => "responses",
            TextProtocol::Messages => "messages",
        }
    }
    fn ascii_placeholders(&self) -> bool {
        true
    }
    fn translate(&self, text: &str, source: Option<&str>, target: &str) -> io::Result<String> {
        let key = self.api_key.as_deref();
        let prompt = instructions(source, target);
        let mut output = String::new();
        let mut append = |blocks: &Value, kind: &str| -> io::Result<()> {
            for block in blocks.as_array().ok_or_else(bad_response)? {
                if block["type"] == "refusal" {
                    return Err(bad_response());
                }
                if block["type"] == kind {
                    output.push_str(block["text"].as_str().ok_or_else(bad_response)?);
                }
            }
            Ok(())
        };
        match self.protocol {
            TextProtocol::Responses => {
                let body = json!({"model":self.model,"instructions":prompt,"input":text,"store":false,"stream":false});
                let reply = self.http.post(body, Auth::Bearer(key))?;
                if reply["status"].as_str().is_some_and(|s| s != "completed")
                    || !reply["error"].is_null()
                {
                    return Err(bad_response());
                }
                if let Some(items) = reply["output"].as_array() {
                    for item in items {
                        if item["type"] == "message"
                            && item["role"].as_str().is_none_or(|r| r == "assistant")
                        {
                            if item["status"].as_str().is_some_and(|s| s != "completed") {
                                return Err(bad_response());
                            }
                            append(&item["content"], "output_text")?;
                        }
                    }
                } else {
                    // Some compatible gateways expose the aggregated text.
                    return translated(&reply["output_text"], key);
                }
            }
            TextProtocol::Messages => {
                let body = json!({"model":self.model,"system":prompt,"max_tokens":4096,"stream":false,
                    "messages":[{"role":"user","content":text}]});
                let reply = self.http.post(body, Auth::Messages(key))?;
                if reply["stop_reason"]
                    .as_str()
                    .is_some_and(|s| !matches!(s, "end_turn" | "stop_sequence"))
                    || !reply["error"].is_null()
                {
                    return Err(bad_response());
                }
                append(&reply["content"], "text")?;
            }
        }
        if output.trim().is_empty() || key.is_some_and(|secret| output.contains(secret)) {
            return Err(bad_response());
        }
        Ok(output)
    }
}
