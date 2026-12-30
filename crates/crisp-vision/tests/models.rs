//! Use real loopback requests to check URL construction, credential scope,
//! pagination and error isolation without a cloud account or a live key.
#![forbid(unsafe_code)]

use crisp_vision::{ProviderKind, TranslationConfig};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    thread,
    time::Duration,
};

fn json_response(data: Value) -> String {
    let text = data.to_string();
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{text}",
        text.len()
    )
}

fn service(responses: Vec<String>) -> (String, thread::JoinHandle<Vec<String>>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/gateway/v1", server.local_addr().unwrap());
    let requests = thread::spawn(move || {
        responses
            .into_iter()
            .map(|response| {
                let (mut stream, _) = server.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut headers = String::new();
                let mut reader = BufReader::new(&stream);
                while !headers.ends_with("\r\n\r\n") {
                    assert_ne!(reader.read_line(&mut headers).unwrap(), 0);
                }
                assert!(reader.buffer().is_empty(), "unexpected request body");
                assert!(!headers.to_lowercase().contains("content-length:"));
                assert!(!headers.to_lowercase().contains("transfer-encoding:"));
                stream.write_all(response.as_bytes()).unwrap();
                headers
            })
            .collect()
    });
    (base, requests)
}

#[test]
fn discovery_uses_the_draft_protocol_and_only_follows_local_pagination_cursors() {
    for (name, route, cursor) in [
        ("responses", "responses", "after"),
        ("messages", "messages", "after_id"),
        ("openai", "chat/completions", "after"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (base, requests) = service(vec![
            json_response(
                json!({"data":[{"id":"z-1"},{"id":"x/a:1"},{"id":"bad\nheader"},{"id":"../../other"},{"id":"sensitive-key"},{"id":"z-1"}],"has_more":true,"last_id":"x/a:1","next":"http://not-a-provider.invalid"}),
            ),
            json_response(
                json!({"data":[{"id":"z-1"},{"id":"A.2"},{"name":"not-an-id"}],"has_more":false}),
            ),
        ]);
        let (ids, truncated) = TranslationConfig::models(
            dir.path(),
            name,
            &format!("{base}/{route}"),
            Some("sensitive-key"),
            false,
        )
        .unwrap();
        assert_eq!(ids, ["A.2", "x/a:1", "z-1"]);
        assert!(!truncated);
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
        let calls = requests.join().unwrap();
        assert_eq!(calls.len(), 2);
        for (index, req) in calls.iter().enumerate() {
            assert!(req.contains("\r\nCache-Control: no-cache, no-store\r\n"));
            let query = if index == 0 {
                String::new()
            } else {
                format!("?{cursor}=x%2Fa%3A1")
            };
            assert!(req.starts_with(&format!("GET /gateway/v1/models{query} HTTP/1.1\r\n")));
            if name == "messages" {
                assert!(req.contains("\r\nx-api-key: sensitive-key\r\n"));
                assert!(req.contains("\r\nanthropic-version: 2023-06-01\r\n"));
                assert!(!req.contains("Authorization:"));
            } else {
                assert!(req.contains("\r\nAuthorization: Bearer sensitive-key\r\n"));
                assert!(!req.contains("x-api-key:"));
            }
        }
    }
}

#[test]
fn saved_credentials_never_follow_a_new_url_or_protocol_and_listing_does_not_save() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let (base, requests) = service(vec![json_response(json!({"data":[{"id":"new-model"}]}))]);
    let endpoint = format!("{base}/responses");
    TranslationConfig::store_api_key(
        dir,
        ProviderKind::Responses,
        &endpoint,
        Some("old-model"),
        "local-secret",
    )
    .unwrap();
    let before = std::fs::read(dir.join("translate.json")).unwrap();
    for (name, other) in [
        ("responses", format!("{base}/different/responses")),
        ("messages", format!("{base}/messages")),
        ("openai", endpoint.clone()),
    ] {
        assert!(TranslationConfig::models(dir, name, &other, None, true).is_err());
    }
    assert!(
        TranslationConfig::models(dir, "responses", &endpoint, Some("two-keys"), true).is_err()
    );
    let (ids, truncated) =
        TranslationConfig::models(dir, "responses", &endpoint, None, true).unwrap();
    assert_eq!(ids, ["new-model"]);
    assert!(!truncated);
    let req = requests.join().unwrap().pop().unwrap();
    assert!(req.starts_with("GET /gateway/v1/models HTTP/1.1\r\n"));
    assert!(req.contains("\r\nAuthorization: Bearer local-secret\r\n"));
    assert_eq!(std::fs::read(dir.join("translate.json")).unwrap(), before);
}

#[test]
fn ollama_uses_tags_and_handles_names_aliases_and_an_empty_directory() {
    let dir = tempfile::tempdir().unwrap();
    let (base, requests) = service(vec![
        json_response(
            json!({"models":[{"name":"llama3.2:latest","model":"ignored"},{"model":"org/qwen:8b"}]}),
        ),
        json_response(json!({"models":[]})),
    ]);
    let endpoint = format!("{base}/api/chat");
    let read = || TranslationConfig::models(dir.path(), "ollama", &endpoint, None, false).unwrap();
    assert_eq!(read().0, ["llama3.2:latest", "org/qwen:8b"]);
    assert_eq!(read(), (vec![], false));
    for req in requests.join().unwrap() {
        assert!(req.starts_with("GET /gateway/v1/api/tags HTTP/1.1\r\n"));
        assert!(!req.contains("Authorization:") && !req.contains("x-api-key:"));
    }
}

#[test]
fn redirects_malformed_results_and_unsafe_continuations_are_never_followed_or_echoed() {
    let dir = tempfile::tempdir().unwrap();
    let (base, requests) = service(vec![
        "HTTP/1.1 307 Redirect\r\nLocation: http://127.0.0.1:1/other\r\nContent-Length: 0\r\n\r\n"
            .into(),
        "HTTP/1.1 401 Unauthorized\r\nContent-Length: 8\r\n\r\nvery-key".into(),
        json_response(json!({"data":"very-key"})),
        json_response(json!({"data":[],"has_more":true,"last_id":"bad?query=very-key"})),
        json_response(json!({"data":[],"has_more":true,"last_id":"very-key"})),
    ]);
    let endpoint = format!("{base}/messages");
    for status in [Some(307), Some(401), None, None, None] {
        let err =
            TranslationConfig::models(dir.path(), "messages", &endpoint, Some("very-key"), false)
                .unwrap_err()
                .to_string();
        assert!(!err.contains("very-key"));
        if let Some(status) = status {
            assert_eq!(err, format!("translation HTTP status {status}"));
        }
    }
    assert_eq!(requests.join().unwrap().len(), 5);
}

#[test]
fn large_lists_are_bounded_and_report_truncation() {
    let dir = tempfile::tempdir().unwrap();
    let limit = crisp_core::translation::MAX_MODELS;
    let ids: Vec<_> = (0..=limit)
        .map(|i| json!({"id":format!("model-{i}")}))
        .collect();
    let (base, requests) = service(vec![json_response(json!({"data":ids}))]);
    let (models, truncated) = TranslationConfig::models(
        dir.path(),
        "responses",
        &format!("{base}/responses"),
        None,
        false,
    )
    .unwrap();
    assert_eq!(models.len(), limit);
    assert!(truncated);
    assert_eq!(requests.join().unwrap().len(), 1);
}
