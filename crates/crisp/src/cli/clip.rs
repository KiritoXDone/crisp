use crisp_core::EventId;
use crisp_ipc::{HistoryActionDto as Action, HistorySearchDto, Message};
use std::io;

pub fn query(text: &str, mut options: &[&str]) -> io::Result<HistorySearchDto> {
    let mut search = HistorySearchDto {
        query: text.into(),
        substring: false,
        favorites_only: false,
        tag: None,
        folder_id: None,
        limit: 50,
        cursor: None,
    };
    while !options.is_empty() {
        match options {
            ["--favorites", rest @ ..] => {
                search.favorites_only = true;
                options = rest
            }
            ["--substring", rest @ ..] => {
                search.substring = true;
                options = rest
            }
            ["--tag", tag, rest @ ..] => {
                search.tag = Some((*tag).into());
                options = rest
            }
            ["--folder", folder, rest @ ..] => {
                search.folder_id = Some(folder.parse().map_err(io::Error::other)?);
                options = rest
            }
            ["--limit", n, rest @ ..] => {
                search.limit = n.parse().map_err(io::Error::other)?;
                options = rest
            }
            _ => {
                return Err(io::Error::other(
                    "expected --favorites, --substring, --folder ID, --tag TAG or --limit N",
                ));
            }
        }
    }
    Ok(search)
}

pub fn request(args: &[&str]) -> io::Result<Message> {
    let id = |value: &str| value.parse().map(EventId).map_err(io::Error::other);
    let action = match args {
        [] => return Ok(Message::Clip),
        ["status"] => return Ok(Message::ClipboardStatusRequest),
        ["list", rest @ ..] => return Ok(Message::HistorySearch(query("", rest)?)),
        ["search", text, rest @ ..] => return Ok(Message::HistorySearch(query(text, rest)?)),
        ["paste", n] | ["paste", n, "--plain"] => Action::Paste {
            event_id: id(n)?,
            plain_text: args.len() == 3,
        },
        ["path", "--json"] => return Ok(Message::OwnedImagePathRequest),
        ["path", n] => Action::CopyPath { event_id: id(n)? },
        ["fav", n] => Action::ToggleFavorite { event_id: id(n)? },
        ["pin", n] => Action::TogglePin { event_id: id(n)? },
        ["delete", n] => Action::Delete { event_id: id(n)? },
        ["pause" | "resume"] => Action::SetPaused(args[0] == "pause"),
        ["prune"] => Action::PruneExpired,
        ["rules", args @ ..] => {
            use crisp_ipc::SettingsRequest::*;
            return Ok(Message::SettingsRequest(match args {
                [] | ["list"] => ListActionRules,
                ["remove", id] => RemoveActionRule((*id).into()),
                ["set", id, trigger, pattern, action]
                | ["set", id, trigger, pattern, action, "off"] => {
                    SetActionRule(crisp_ipc::ActionRuleDto {
                        id: (*id).into(),
                        trigger: (*trigger).into(),
                        match_pattern: (*pattern).into(),
                        action: (*action).into(),
                        enabled: args.len() == 5,
                    })
                }
                _ => return Err(io::Error::other(crate::USAGE)),
            }));
        }
        _ => return organization(args).map(Message::HistoryOrgRequest),
    };
    Ok(Message::HistoryAction(action))
}

pub(crate) fn kind(value: &str) -> io::Result<crisp_ipc::TextTransformKind> {
    use crisp_ipc::TextTransformKind::*;
    match value.to_ascii_lowercase().replace(['-', '_'], "").as_str() {
        "trim" => Ok(Trim),
        "plaintext" | "plain" => Ok(PlainText),
        "jsonpretty" => Ok(JsonPretty),
        "jsonminify" => Ok(JsonMinify),
        "urlencode" => Ok(UrlEncode),
        "urldecode" => Ok(UrlDecode),
        "base64encode" => Ok(Base64Encode),
        "base64decode" => Ok(Base64Decode),
        "uppercase" | "upper" => Ok(Uppercase),
        "lowercase" | "lower" => Ok(Lowercase),
        "titlecase" | "title" => Ok(TitleCase),
        _ => Err(io::Error::other("unknown text transform")),
    }
}

fn organization(args: &[&str]) -> io::Result<crisp_ipc::HistoryOrgRequest> {
    use crisp_ipc::HistoryOrgRequest::*;
    let id = |s: &str| s.parse().map(EventId).map_err(io::Error::other);
    let folder = |s: &str| s.parse().map_err(io::Error::other);
    Ok(match args {
        ["folders"] | ["folders", "list"] => ListFolders,
        ["folders", "create", name] | ["folders", "create", name, _] => CreateFolder {
            name: (*name).into(),
            parent_id: args.get(3).map(|n| folder(n)).transpose()?,
        },
        ["folders", "delete", n] => DeleteFolder(folder(n)?),
        ["folders", "move", n, f] => MoveToFolder {
            event_id: id(n)?,
            folder_id: if *f == "-" { None } else { Some(folder(f)?) },
        },
        ["tags" | "tag", "add", n, tag] => AddTag {
            event_id: id(n)?,
            tag: (*tag).into(),
        },
        ["tags" | "tag", "remove", n, tag] => RemoveTag {
            event_id: id(n)?,
            tag: (*tag).into(),
        },
        ["snippets"] | ["snippets", "list"] => ListSnippets,
        ["snippets", "set", n, key] => SetSnippet {
            event_id: id(n)?,
            shortcut: (*key).into(),
        },
        ["snippets", "remove", n] => RemoveSnippet(id(n)?),
        ["timeline", n] => GetTimeline(id(n)?),
        ["formats", n] => GetFormats(id(n)?),
        ["transform", n, k] => ApplyTransform {
            event_id: id(n)?,
            transform: kind(k)?,
        },
        ["queue"] | ["queue", "status"] => QueueStatus,
        ["queue", "enqueue" | "add", n] => QueueEnqueue(id(n)?),
        ["queue", "clear"] => QueueClear,
        ["queue", "next" | "pop"] => QueuePopNext,
        ["semantic", text] | ["semantic", text, "--limit", _] => SemanticSearch {
            query: (*text).into(),
            limit: args
                .get(3)
                .unwrap_or(&"50")
                .parse()
                .map_err(io::Error::other)?,
        },
        _ => return Err(io::Error::other(crate::USAGE)),
    })
}
