#![forbid(unsafe_code)]
#![cfg(unix)]

use crisp_vision::{Availability::*, BergamotPackProvider, TranslationProvider};
use serde_json::json;
use std::{
    fs, io,
    os::unix::fs::{PermissionsExt, symlink},
    time::{Duration, Instant},
};

#[test]
fn only_verified_contained_executables_and_supported_pairs_run() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("pack");
    let mut pack = BergamotPackProvider::new(&root);
    assert_eq!(pack.availability("en", "zh"), Unsupported);
    fs::create_dir_all(root.join("models")).unwrap();
    let binary = root.join("bergamot-cli");
    let script = r#"#!/bin/sh
set -e
test -z "$HOME" && test -z "$CRISP_TRANSLATE_API_KEY"
IFS= read -r line
case "$line" in
    *'"text":"hang"'*) exec /bin/sleep 10 ;;
esac
for entry in '"source":"en"' '"target":"zh"' '"text":"Hello [[CRISP_0]]"' '/models"'; do
    case "$line" in *"$entry"*) ;; *) exit 2;; esac
done
echo '{"translated":"你好 [[CRISP_0]]"}'
"#;
    fs::write(&binary, script).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let manifest = root.join("manifest.json");
    let install = |exe: &str, models: &str, hash: &str| {
        fs::write(
            &manifest,
            json!({"schema":1,"name":"bergamot","binary":exe,"models_dir":models,
            "binary_blake3":hash,"pairs":[["en","zh"]]})
            .to_string(),
        )
        .unwrap();
    };
    let hash = blake3::hash(script.as_bytes()).to_hex();
    install("bergamot-cli", "models", &hash);
    assert_eq!(pack.availability("en", "zh"), Available);
    assert_eq!(pack.availability("zh", "en"), Unsupported);
    assert_eq!(
        pack.translate("Hello [[CRISP_0]]", None, "zh").unwrap(),
        "你好 [[CRISP_0]]"
    );
    pack.timeout = Duration::from_millis(120);
    let start = Instant::now();
    assert_eq!(
        pack.translate("hang", None, "zh").unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert!(start.elapsed() < Duration::from_secs(2));
    fs::copy(&binary, dir.path().join("outside")).unwrap();
    symlink("../outside", root.join("link")).unwrap();
    symlink("..", root.join("escape")).unwrap();
    for (exe, models) in [
        ("../outside", "models"),
        ("link", "models"),
        ("bergamot-cli", "escape"),
        ("bergamot-cli", "../pack/models"),
    ] {
        install(exe, models, &hash);
        assert_eq!(pack.availability("en", "zh"), Unsupported);
    }
    install("bergamot-cli", "models", &"0".repeat(64));
    assert_eq!(pack.availability("en", "zh"), Unsupported);
    assert_eq!(
        pack.translate("Hello", None, "zh").unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    fs::rename(&manifest, dir.path().join("manifest.json")).unwrap();
    symlink("../manifest.json", manifest).unwrap();
    assert_eq!(pack.availability("en", "zh"), Unsupported);
}
