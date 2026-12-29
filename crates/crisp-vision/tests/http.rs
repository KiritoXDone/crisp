#![forbid(unsafe_code)]

use crisp_vision::{
    DeepLProvider, HttpTransport, OcrSpan, OllamaProvider, OpenAiCompatProvider,
    TranslationProvider, translate_paragraphs,
};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
    time::{Duration, Instant},
};

fn mock(
    path: &'static str,
    response: String,
) -> (HttpTransport, thread::JoinHandle<(String, Value)>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}{path}", server.local_addr().unwrap());
    let handle = thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        let mut reader = BufReader::new(&stream);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut headers).unwrap(), 0);
        }
        assert!(headers.starts_with(&format!("POST {path} HTTP/1.1\r\n")));
        let len = headers
            .lines()
            .find_map(|s| s.strip_prefix("Content-Length: "))
            .unwrap()
            .parse()
            .unwrap();
        let mut data = vec![0; len];
        reader.read_exact(&mut data).unwrap();
        if response.is_empty() {
            thread::sleep(Duration::from_millis(350));
        } else {
            stream.write_all(response.as_bytes()).unwrap();
        }
        (headers, serde_json::from_slice(&data).unwrap())
    });
    (HttpTransport::new(url), handle)
}

fn ok(body: Value) -> String {
    let data = body.to_string();
    format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{data}",
        data.len()
    )
}

fn paragraph(provider: &dyn TranslationProvider) -> io::Result<String> {
    let span = OcrSpan {
        text: "Hello \x60cargo test\x60 my_var https://example.net /tmp/code".into(),
        x: 0.,
        y: 0.,
        w: 1.,
        h: 0.2,
        confidence: 1.,
    };
    Ok(translate_paragraphs(&[span], provider, Some("en"), "zh")?
        .blocks
        .remove(0)
        .translated)
}

#[test]
fn chunked_ollama_preserves_code_and_reordered_identifiers_without_sending_them() {
    let data =
        json!({"message":{"content":"你好 [[CRISP_1]] [[CRISP_0]] [[CRISP_2]] [[CRISP_3]]"}})
            .to_string();
    let (a, b) = data.split_at(5);
    let (mut http, server) = mock(
        "/api/chat",
        format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: Chunked\r\n\r\n5;ext=1\r\n{a}\r\n{:x}\r\n{b}\r\n0\r\n\r\n",
            b.len()
        ),
    );
    http.endpoint = http.endpoint.replace("127.0.0.1", "localhost");
    let provider = OllamaProvider {
        http,
        model: "test-model".into(),
    };
    assert_eq!(
        paragraph(&provider).unwrap(),
        "你好 my_var \x60cargo test\x60 https://example.net /tmp/code"
    );
    let (headers, body) = server.join().unwrap();
    assert!(!headers.contains("Authorization"));
    assert_eq!(body["stream"], false);
    assert_eq!(body["model"], "test-model");
    assert_eq!(
        body["messages"][1]["content"],
        "Hello [[CRISP_0]] [[CRISP_1]] [[CRISP_2]] [[CRISP_3]]"
    );
}

#[test]
fn openai_supports_local_servers_with_or_without_auth_and_rejects_corruption() {
    for key in [None, Some("test-key")] {
        let (http, server) = mock(
            "/v1/chat/completions",
            ok(json!({"choices":[{"message":{"content":"你好"}}]})),
        );
        let provider = OpenAiCompatProvider {
            http,
            model: "local".into(),
            api_key: key.map(String::from),
        };
        if key.is_none() {
            assert_eq!(provider.translate("Hello", None, "zh").unwrap(), "你好");
        } else {
            assert_eq!(
                paragraph(&provider).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        let (headers, body) = server.join().unwrap();
        assert_eq!(
            headers.contains("Authorization: Bearer test-key\r\n"),
            key.is_some()
        );
        assert_eq!(body["model"], "local");
        assert!(!body.to_string().contains("test-key"));
    }
}

#[test]
fn deepl_uses_authorization_and_maps_language_variants() {
    for (tag, expected) in [
        ("zh", "ZH-HANS"),
        ("zh-Hans", "ZH-HANS"),
        ("zh-Hant", "ZH-HANT"),
        ("en", "EN-US"),
        ("ja-JP", "JA"),
    ] {
        let (http, server) = mock(
            "/v2/translate",
            ok(json!({"translations":[{"text":"example"}]})),
        );
        let provider = DeepLProvider {
            http,
            api_key: "test-key".into(),
        };
        assert_eq!(
            provider.translate("hello", Some("fr-FR"), tag).unwrap(),
            "example"
        );
        let (headers, body) = server.join().unwrap();
        assert!(headers.contains("Authorization: DeepL-Auth-Key test-key\r\n"));
        assert_eq!(
            body,
            json!({"text":["hello"],"source_lang":"FR","target_lang":expected})
        );
    }
}

#[test]
fn invalid_transport_settings_fail_before_connecting() {
    for endpoint in [
        "http://example.net/",
        "http://localhost.example.net/",
        "http://127.0.0.1@elsewhere/",
        "http://[::1]oops/",
        "http://localhost/\r\nX: y",
        "https://user:secret@host",
    ] {
        let p = OllamaProvider {
            http: HttpTransport::new(endpoint),
            model: "x".into(),
        };
        let err = p.translate("hello", None, "en").unwrap_err();
        assert!(matches!(
            err.kind(),
            io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidInput
        ));
        assert!(!err.to_string().contains("secret"));
    }
    let p = OpenAiCompatProvider {
        http: HttpTransport::new("https://example.net/"),
        api_key: None,
        model: "x".into(),
    };
    assert_eq!(
        p.translate("hello", None, "en").unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[test]
fn errors_do_not_echo_auth_and_length_chunk_and_time_limits_are_enforced() {
    for (reply, expected) in [
        (
            "HTTP/1.1 401 Denied\r\nContent-Length: 6\r\n\r\nsecret",
            "401",
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Length: 1048577\r\n\r\n",
            "oversized",
        ),
        (
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n100001\r\n",
            "oversized",
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n",
            "invalid",
        ),
        ("", ""),
    ] {
        let (mut http, server) = mock("/", reply.into());
        http.timeout = Duration::from_millis(120);
        let p = DeepLProvider {
            http,
            api_key: "secret".into(),
        };
        let start = Instant::now();
        let err = p.translate("hello", None, "ja").unwrap_err();
        if reply.is_empty() {
            assert_eq!(err.kind(), io::ErrorKind::TimedOut);
            assert!(start.elapsed() < Duration::from_millis(330));
        }
        assert!(!err.to_string().contains("secret"));
        assert!(err.to_string().contains(expected), "{err}");
        server.join().unwrap();
    }
}

#[test]
fn http_request_excludes_nested_fences_and_spaced_paths() {
    let prose =
        r#"See "/Users/team/Secret Project Details.txt" and C:\Team\Private\ Plan.txt today"#;
    let lines = [
        "````text",
        "```",
        "private example",
        "```",
        "still private",
        "````",
        prose,
    ];
    let spans: Vec<_> = lines
        .iter()
        .enumerate()
        .map(|(i, line)| OcrSpan {
            text: line.to_string(),
            x: 0.,
            y: i as f64 * 0.1,
            w: 0.9,
            h: 0.08,
            confidence: 1.,
        })
        .collect();
    let masked = "See [[CRISP_0]] and [[CRISP_1]] today";
    let (http, server) = mock("/api/chat", ok(json!({"message": {"content": masked}})));
    let provider = OllamaProvider {
        http,
        model: "test-model".into(),
    };
    let result = translate_paragraphs(&spans, &provider, Some("en"), "zh").unwrap();
    let (_, body) = server.join().unwrap();
    assert_eq!(body["messages"][1]["content"], masked);
    assert_eq!(result.blocks[0].translated, lines[..6].join("\n"));
    assert_eq!(result.blocks[1].translated, prose);
}
