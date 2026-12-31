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

#[test]
fn managed_pack_translates_one_batch_and_preserves_independent_rows() {
    use crisp_vision::{BlockKind, TextBlock, translate::translate_blocks};

    let dir = tempfile::tempdir().unwrap();
    let pack = BergamotPackProvider::managed(dir.path());
    let root = &pack.pack_dir;
    let models = root.join("models");
    fs::create_dir_all(models.join("en-zh")).unwrap();
    // Sparse files meet the host's size checks. The stub replaces inference
    // and rejects any request containing code, unmasked paths or Chinese rows.
    let catalog: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("../../../tools/vision-pack/models.json")).unwrap();
    for item in catalog {
        let name = item["file"].as_str().unwrap();
        if name.starts_with("en-zh/") {
            fs::File::create(models.join(name))
                .unwrap()
                .set_len(item["size"].as_u64().unwrap())
                .unwrap();
        }
    }
    let install = |reply: &str| {
        let script = format!(
            r#"#!/bin/sh
set -e
IFS= read -r line
case "$line" in
    *'"text":["Read [[CRISP_0]]","Write [[CRISP_0]]"]'*) ;;
    *) exit 3;;
esac
echo called >> calls
echo '{reply}'
"#
        );
        let binary = root.join("helper");
        fs::write(&binary, &script).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(root.join("manifest.json"), json!({
            "schema":1,"name":"bergamot","binary":"helper","models_dir":"models",
            "binary_blake3":blake3::hash(script.as_bytes()).to_hex().as_str(),"pairs":[["en","zh"]]
        }).to_string()).unwrap();
    };
    let input: Vec<_> = [
        "Read /tmp/private.txt",
        "本机识别",
        "let secret = 1;",
        "Write /tmp/save.txt",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, text)| TextBlock {
        kind: if i == 2 {
            BlockKind::Code
        } else {
            BlockKind::Prose
        },
        text: text.to_owned(),
        x: 0.,
        y: i as f64 * 0.2,
        w: 0.9,
        h: 0.15,
        line_indices: vec![i],
    })
    .collect();
    let run = || translate_blocks(&input, &pack, None, "zh-CN");
    install(r#"{"translated":["阅读 [[CRISP_0]]","写入 [[CRISP_0]]"]}"#);
    // Do not launch the helper with a request its 1 MiB reader would reject.
    let too_long = "a".repeat(1 << 20);
    assert_eq!(
        pack.translate(&too_long, Some("en"), "zh")
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(!root.join("calls").exists());
    let rows = run().unwrap();
    assert_eq!(rows.len(), input.len());
    assert_eq!(fs::read_to_string(root.join("calls")).unwrap(), "called\n");
    assert_eq!(rows[0].translated, "阅读 /tmp/private.txt");
    assert_eq!(rows[1].translated, input[1].text);
    assert!(rows[2].preserved_code);
    assert_eq!(rows[2].translated, input[2].text);
    assert_eq!(rows[3].translated, "写入 /tmp/save.txt");
    for (row, block) in rows.iter().zip(&input) {
        assert_eq!(row.original, block.text);
        assert_eq!(row.y, block.y);
    }
    for reply in [
        r#"{"translated":["only one"]}"#,
        r#"{"translated":["","missing"]}"#,
        r#"{"translated":["bad","tokens"]}"#,
    ] {
        install(reply);
        assert!(run().is_err());
    }
}
