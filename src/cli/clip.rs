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
            ["--limit", n, rest @ ..] => {
                search.limit = n.parse().map_err(io::Error::other)?;
                options = rest
            }
            _ => {
                return Err(io::Error::other(
                    "expected --favorites, --substring or --limit N",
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
        ["path", n] => Action::CopyPath { event_id: id(n)? },
        ["fav", n] => Action::ToggleFavorite { event_id: id(n)? },
        ["pin", n] => Action::TogglePin { event_id: id(n)? },
        ["delete", n] => Action::Delete { event_id: id(n)? },
        ["pause" | "resume"] => Action::SetPaused(args[0] == "pause"),
        ["prune"] => Action::PruneExpired,
        _ => return Err(io::Error::other(crate::USAGE)),
    };
    Ok(Message::HistoryAction(action))
}
