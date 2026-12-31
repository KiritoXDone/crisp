use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[cfg(target_os = "macos")]
const MARKER: &str = "<string>com.kiritoxdone.crisp.login</string>";
#[cfg(target_os = "linux")]
const MARKER: &str = "X-Crisp-Autostart=true";

fn home(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

pub(super) fn registration(exe: &Path, change: Option<bool>) -> io::Result<bool> {
    #[cfg(target_os = "macos")]
    let file = home("HOME")
        .ok_or(io::ErrorKind::NotFound)?
        .join("Library/LaunchAgents/com.kiritoxdone.crisp.login.plist");
    #[cfg(target_os = "linux")]
    let file = home("XDG_CONFIG_HOME")
        .or_else(|| home("HOME").map(|p| p.join(".config")))
        .ok_or(io::ErrorKind::NotFound)?
        .join("autostart/crisp.desktop");
    let path = exe
        .to_str()
        .filter(|s| exe.is_absolute() && !s.chars().any(char::is_control))
        .ok_or(io::ErrorKind::InvalidInput)?;
    apply(&file, &entry(path), change)
}

#[cfg(any(target_os = "macos", test))]
fn plist(path: &str) -> String {
    let path = path
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <key>Label</key><string>com.kiritoxdone.crisp.login</string>
    <key>ProgramArguments</key>
    <array><string>{path}</string><string>--autostart</string></array>
    <key>LimitLoadToSessionType</key><string>Aqua</string>
    <key>RunAtLoad</key><true/>
</dict>
</plist>
"#
    )
}

#[cfg(any(target_os = "linux", test))]
fn desktop(path: &str) -> String {
    // Desktop Entry string unescaping precedes Exec argument unquoting.
    // Percent signs must survive field-code expansion too.
    let mut arg = String::new();
    for c in path.chars() {
        match c {
            '\\' => arg.push_str(r"\\\\"),
            '"' | '$' | '`' => {
                arg.push_str(r"\\");
                arg.push(c);
            }
            '%' => arg.push_str("%%"),
            _ => arg.push(c),
        }
    }
    format!(
        "[Desktop Entry]\nType=Application\nName=Crisp\nExec=\"{arg}\" --autostart\nTerminal=false\nX-Crisp-Autostart=true\n"
    )
}

#[cfg(target_os = "linux")]
use desktop as entry;
#[cfg(target_os = "macos")]
use plist as entry;

fn read(path: &Path) -> io::Result<Option<String>> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Ok(meta) if meta.is_file() && meta.len() <= 64 * 1024 => {
            let value = fs::read_to_string(path)?;
            if !value.contains(MARKER) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            Ok(Some(value))
        }
        Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
        Err(e) => Err(e),
    }
}

fn apply(path: &Path, expected: &str, change: Option<bool>) -> io::Result<bool> {
    let current = read(path)?;
    let on = current.as_deref() == Some(expected);
    match change {
        None => return Ok(on),
        Some(true) if !on => {
            let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
            fs::create_dir_all(parent)?;
            let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
            tmp.write_all(expected.as_bytes())?;
            tmp.as_file().sync_all()?;
            if current.is_some() {
                tmp.persist(path)?;
            } else {
                tmp.persist_noclobber(path)?;
            }
        }
        Some(false) if current.is_some() => fs::remove_file(path)?,
        _ => return Ok(on),
    }
    Ok(read(path)?.as_deref() == Some(expected))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registrations_are_independent_of_shell_expansion() {
        let xml = plist("/Apps/A & <B>/Crisp.app/Contents/MacOS/crisp");
        assert!(xml.contains("A &amp; &lt;B&gt;"));
        assert!(xml.contains("<string>--autostart</string>"));
        let line = desktop(r#"/Apps/图 片 %u $HOME "x" \x"#);
        assert!(
            line.lines()
                .any(|s| s == r#"Exec="/Apps/图 片 %%u \\$HOME \\"x\\" \\\\x" --autostart"#)
        );
    }

    #[test]
    fn isolated_login_item_roundtrips_and_preserves_unrelated_files() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("sub/item");
        let text = entry("/Apps/a & b/crisp");
        assert!(!apply(&file, &text, None).unwrap());
        assert!(!file.exists());
        for _ in 0..2 {
            assert!(apply(&file, &text, Some(true)).unwrap());
            assert!(apply(&file, &text, None).unwrap());
        }
        let moved = entry("/Apps/new/crisp");
        assert!(!apply(&file, &moved, None).unwrap());
        assert!(apply(&file, &moved, Some(true)).unwrap());
        for _ in 0..2 {
            assert!(!apply(&file, &moved, Some(false)).unwrap());
        }
        fs::write(&file, "unrelated").unwrap();
        for change in [Some(true), Some(false)] {
            assert!(apply(&file, &text, change).is_err());
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), "unrelated");
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(apply(&link, &text, Some(true)).is_err());
        assert!(link.is_symlink());
    }
}
