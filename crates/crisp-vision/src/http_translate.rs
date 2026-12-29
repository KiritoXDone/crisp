//! A single JSON POST. No redirects, cookies, body logging or network discovery.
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
pub(crate) const LIMIT: usize = 1 << 20;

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

    fn post(&self, body: Value, key: Option<&str>, scheme: &str) -> io::Result<Value> {
        let url = self.parse()?;
        if !url.local() && scheme == "Bearer" && key.is_none() {
            return Err(missing_key());
        }
        if key.is_some_and(|s| !valid_key(s)) {
            return Err(missing_key());
        }
        let authorization = key.map(|s| format!("{scheme} {s}"));
        let auth = authorization.as_deref();
        let input = body.to_string();
        let timeout = self.timeout.min(Duration::from_secs(45));
        let (status, data) = if url.tls {
            #[cfg(target_os = "macos")]
            let result = crate::macos::https(&self.endpoint, auth, &input, timeout);
            #[cfg(windows)]
            let result = crate::http_windows::https(&url, auth, &input, timeout);
            #[cfg(target_os = "linux")]
            let result = curl(&self.endpoint, auth, &input, timeout);
            result?
        } else {
            plain(&url, auth, &input, timeout)?
        };
        if !(200..300).contains(&status) {
            return Err(io::Error::other(format!(
                "translation HTTP status {status}"
            )));
        }
        serde_json::from_slice(&data).map_err(|_| bad_response())
    }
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
    auth: Option<&str>,
    input: &str,
    timeout: Duration,
) -> io::Result<(u16, Vec<u8>)> {
    // Everything sensitive is a quoted stdin option. Disable .curlrc, URL
    // globbing and redirects so a request cannot be replayed to another host.
    fn quote(s: &str) -> String {
        s.replace('\\', "\\\\").replace('"', "\\\"")
    }
    let mut config = format!(
        "url = \"{}\"\nheader = \"Content-Type: application/json\"\ndata-binary = \"{}\"\n",
        quote(endpoint),
        quote(input)
    );
    if let Some(value) = auth {
        config.push_str(&format!("header = \"Authorization: {}\"\n", quote(value)));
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
    auth: Option<&str>,
    body: &str,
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
    let mut request = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n",
        url.path,
        url.authority,
        body.len()
    );
    if let Some(value) = auth {
        request.push_str(&format!("Authorization: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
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
    let prompt = format!(
        "Translate from {} to {target}. Preserve every [[CRISP_0]]-style token verbatim. Return only translated text.",
        source.unwrap_or("the detected language")
    );
    json!({"model":model, "stream":false, "messages":[{"role":"system","content":prompt},{"role":"user","content":text}]})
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
            .post(chat(&self.model, text, source, target), None, "")?;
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
            .post(chat(&self.model, text, source, target), key, "Bearer")?;
        translated(&reply["choices"][0]["message"]["content"], key)
    }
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
        let reply = self
            .http
            .post(payload, Some(&self.api_key), "DeepL-Auth-Key")?;
        translated(&reply["translations"][0]["text"], Some(&self.api_key))
    }
}
