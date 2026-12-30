//! Shared bounds for the model picker and its ephemeral worker response.
pub const MAX_MODELS: usize = 2048;

pub fn valid_model(name: &str) -> bool {
    name.len() <= 256
        && name.split(['/', ':']).all(|part| {
            part.as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
}

pub fn route(provider: &str) -> Option<&'static str> {
    Some(match provider {
        "openai" => "/chat/completions",
        "responses" => "/responses",
        "messages" => "/messages",
        "ollama" => "/api/chat",
        "deepl" => "/translate",
        _ => return None,
    })
}

// The host in https://messages must never be mistaken for a path segment.
pub fn strip_route<'a>(url: &'a str, path: &str) -> Option<&'a str> {
    let prefix = url.strip_suffix(path)?;
    let (_, rest) = prefix.split_once("://")?;
    (!rest.is_empty()).then_some(prefix)
}
