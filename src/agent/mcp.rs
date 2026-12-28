//! Volatile grants. Only the authenticated control endpoint handles changes.
//! A tool call is authorized by its method before parsing arguments or doing I/O.
use super::{Agent, Client, failure};
use crisp_ipc::{self as ipc, CaptureMode, ErrorCode, McpCapability as Cap, Message};
use serde_json::Value;
use std::path::Path;

#[derive(Default)]
pub(super) struct Grants {
    capture: bool,
    history: bool,
    ocr: bool,
}

impl Grants {
    pub fn set(&mut self, capability: Cap, enabled: bool) -> Message {
        match capability {
            Cap::Status => return Message::Error(ErrorCode::InvalidRequest),
            Cap::ScreenCapture => self.capture = enabled,
            Cap::ClipboardHistory => self.history = enabled,
            Cap::Ocr => self.ocr = enabled,
        }
        Message::Pong
    }

    fn authorize(&self, call: &ipc::McpCallDto) -> Result<Cap, ErrorCode> {
        let (capability, allowed) = match call.method.as_str() {
            "crisp_status" => (Cap::Status, true),
            "crisp_capture" => (Cap::ScreenCapture, self.capture),
            "crisp_history_search" => (Cap::ClipboardHistory, self.history),
            "crisp_ocr" => (Cap::Ocr, self.ocr),
            _ => return Err(ErrorCode::PermissionDenied),
        };
        if !allowed || capability != call.capability {
            return Err(ErrorCode::PermissionDenied);
        }
        Ok(capability)
    }
}

fn wrap(message: Message) -> Message {
    let body = match message {
        Message::StatusResponse(s) => serde_json::to_string(&s),
        Message::HistorySearchResults(s) => serde_json::to_string(&s),
        Message::VisionResponse(s) => serde_json::to_string(&s),
        Message::Error(_) => return message,
        _ => return Message::Error(ErrorCode::InvalidRequest),
    };
    match body {
        Ok(json_body) if json_body.len() < ipc::MAX_FRAME - 64 => {
            Message::McpCallResult(ipc::McpCallResultDto {
                ok: true,
                json_body,
            })
        }
        _ => Message::Error(ErrorCode::InvalidRequest),
    }
}

impl Agent {
    pub fn mcp_call(&mut self, client: Client) {
        let Message::McpCall(call) = &client.request.message else {
            unreachable!()
        };
        let cap = match self.grants.authorize(call) {
            Ok(cap) => cap,
            Err(code) => return client.reply(Message::Error(code)),
        };
        let invalid = Message::Error(ErrorCode::InvalidRequest);
        let Ok(Value::Object(mut args)) =
            serde_json::from_str(call.argument.as_deref().unwrap_or("{}"))
        else {
            return client.reply(invalid);
        };
        let result = match cap {
            Cap::Status if args.is_empty() => self.status(),
            Cap::Status => invalid,
            Cap::ScreenCapture => {
                let mode = match args.remove("mode") {
                    None => CaptureMode::Region,
                    Some(Value::String(mode)) => match mode.as_str() {
                        "region" => CaptureMode::Region,
                        "monitor" => CaptureMode::FullMonitor,
                        "all" => CaptureMode::AllMonitors,
                        _ => return client.reply(invalid),
                    },
                    _ => return client.reply(invalid),
                };
                if !args.is_empty() {
                    return client.reply(invalid);
                }
                self.capture_live(mode).unwrap_or_else(Message::Error)
            }
            Cap::ClipboardHistory => {
                let Some(Value::String(query)) = args.remove("query") else {
                    return client.reply(invalid);
                };
                let limit = args.remove("limit").unwrap_or(Value::from(50));
                let substring = args.remove("substring").unwrap_or(Value::Bool(false));
                let favorites = args.remove("favorites").unwrap_or(Value::Bool(false));
                let (Some(n), Some(substring), Some(favorites_only)) =
                    (limit.as_u64(), substring.as_bool(), favorites.as_bool())
                else {
                    return client.reply(invalid);
                };
                if !(1..=ipc::MAX_HITS as u64).contains(&n)
                    || query.len() > ipc::MAX_QUERY_BYTES
                    || !args.is_empty()
                {
                    return client.reply(invalid);
                }
                let search = ipc::HistorySearchDto {
                    query,
                    limit: n as u16,
                    substring,
                    favorites_only,
                    cursor: None,
                    tag: None,
                    folder_id: None,
                };
                self.search(&search)
                    .map(Message::HistorySearchResults)
                    .unwrap_or_else(failure)
            }
            Cap::Ocr => {
                let Some(Value::String(path)) = args.remove("path") else {
                    return client.reply(invalid);
                };
                if !args.is_empty() || !Path::new(&path).is_absolute() {
                    return client.reply(invalid);
                }
                // OCR is not an alternate interface to the history blob store.
                let Ok(canonical) = Path::new(&path).canonicalize() else {
                    return client.reply(invalid);
                };
                if canonical.starts_with(
                    self.data
                        .canonicalize()
                        .unwrap_or_else(|_| self.data.clone()),
                ) || self
                    .desktop
                    .host
                    .as_ref()
                    .and_then(|p| p.exports.as_ref())
                    .is_some_and(|root| match root.path().canonicalize() {
                        Ok(root) => canonical.starts_with(root),
                        Err(_) => true,
                    })
                {
                    return client.reply(Message::Error(ErrorCode::PermissionDenied));
                }
                self.ocr_file(
                    &canonical,
                    Box::new(move |agent, message| {
                        let reply = if agent.grants.ocr {
                            wrap(message)
                        } else {
                            Message::Error(ErrorCode::PermissionDenied)
                        };
                        client.reply(reply)
                    }),
                );
                return;
            }
        };
        client.reply(wrap(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn privilege_comes_from_the_method() {
        let mut grants = Grants::default();
        grants.set(Cap::ClipboardHistory, true);
        for (capability, method) in [
            (Cap::Status, "crisp_capture"),
            (Cap::ClipboardHistory, "crisp_ocr"),
            (Cap::Status, "crisp_history_search"),
            (Cap::Status, "grant"),
        ] {
            assert_eq!(
                grants.authorize(&ipc::McpCallDto {
                    capability,
                    method: method.into(),
                    argument: None
                }),
                Err(ErrorCode::PermissionDenied)
            );
        }
    }
}
