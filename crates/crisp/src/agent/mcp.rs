//! Volatile grants. Only the authenticated control endpoint handles changes.
//! A tool call is authorized by its method before parsing arguments or doing I/O.
use super::{Agent, Client, failure};
use crisp_ipc::{self as ipc, CaptureMode, ErrorCode, McpCapability as Cap, Message};
use ipc::local_file::{identity, open_directory, open_input, verified_input_path};
use serde_json::Value;
use std::{fs::File, io, path::Path};

fn ocr_input(path: &str, data: &Path, exports: Option<&Path>) -> io::Result<File> {
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    // Reject UNC, device namespaces and traversal before even resolving roots.
    if !Path::new(path).is_absolute()
        || matches!(path.as_bytes(), [b'/' | b'\\', b'/' | b'\\', ..])
        || path.split(['/', '\\']).any(|part| part == "..")
    {
        return Err(denied());
    }
    let path = Path::new(path);
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            || path.components().any(
                |c| matches!(c, Component::Normal(name) if name.to_string_lossy().contains(':')),
            )
        {
            return Err(denied());
        }
        // Do not traverse a junction to a different drive or remote share.
        for dir in path
            .ancestors()
            .skip(1)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            open_directory(dir)?;
        }
    }
    let protected = std::iter::once(data)
        .chain(exports)
        .map(|root| identity(&open_directory(&root.canonicalize()?)?))
        .collect::<io::Result<Vec<_>>>()?;
    let file = open_input(path)?;
    let actual = verified_input_path(&file)?;
    if !actual.is_absolute() {
        return Err(denied());
    }
    // Compare directory identities, including aliases on case-insensitive
    // volumes. Failure to inspect any ancestor denies the request.
    for parent in actual.ancestors().skip(1) {
        if protected.contains(&identity(&open_directory(parent)?)?) {
            return Err(denied());
        }
    }
    if verified_input_path(&file)? != actual {
        return Err(denied());
    }
    Ok(file)
}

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
                let exports = self
                    .desktop
                    .host
                    .as_ref()
                    .and_then(|p| p.exports.as_ref())
                    .map(|root| root.path());
                let Ok(file) = ocr_input(&path, &self.data, exports) else {
                    return client.reply(Message::Error(ErrorCode::PermissionDenied));
                };
                self.analyze_file(
                    Ok(file),
                    crisp_ipc::VisionJobKind::Full,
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

#[cfg(all(test, unix))]
#[test]
fn ocr_uses_the_authorized_object_only() -> io::Result<()> {
    use std::{
        fs,
        io::Read,
        os::unix::fs::{PermissionsExt, symlink},
    };
    let root = tempfile::tempdir()?;
    let data = root.path().join("data");
    let exports = root.path().join("exports");
    fs::create_dir(&data)?;
    fs::create_dir(&exports)?;
    let input = root.path().join("input.png");
    let protected = data.join("secret.png");
    fs::write(&protected, b"private")?;
    let open = |path: &Path| ocr_input(path.to_str().unwrap(), &data, Some(&exports));
    for bad in [r"\\host\file.png", "//host/a.png", "/tmp/../x.png"] {
        assert_eq!(
            open(Path::new(bad)).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }
    assert!(open(&protected).is_err());
    fs::hard_link(&protected, &input)?;
    assert!(open(&input).is_err());
    fs::remove_file(&input)?;
    symlink(&protected, &input)?;
    assert!(open(&input).is_err());
    fs::remove_file(&input)?;
    fs::write(&input, b"user")?;
    // Exercise both policies regardless of the machine's default umask.
    fs::set_permissions(&input, fs::Permissions::from_mode(0o664))?;
    assert!(open(&input).is_err());
    fs::set_permissions(&input, fs::Permissions::from_mode(0o600))?;
    let mut authorized = open(&input)?;
    fs::rename(&input, exports.join("moved.png"))?;
    assert!(open(&exports.join("moved.png")).is_err());
    symlink(&protected, &input)?;
    let mut bytes = Vec::new();
    authorized.read_to_end(&mut bytes)?;
    assert_eq!(bytes, b"user");
    fs::remove_file(&input)?;
    fs::write(&input, b"user")?;
    fs::set_permissions(&input, fs::Permissions::from_mode(0o600))?;
    fs::remove_dir_all(&exports)?;
    assert!(open(&input).is_err());
    Ok(())
}
