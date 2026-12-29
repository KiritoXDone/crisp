#![forbid(unsafe_code)]

use crisp_vision::{ProviderKind, TranslationConfig};
use std::fs;

#[test]
fn preferences_are_atomic_private_and_never_contain_key_material() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let path = dir.join("translate.json");
    let key = dir.join("key");
    fs::write(&key, "secret-value\r\n").unwrap();
    let config = TranslationConfig {
        provider: ProviderKind::DeepL,
        api_key_file: Some(key.clone()),
        ..Default::default()
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(config.save(dir).is_err());
        fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    }
    config.save(dir).unwrap();
    let stored = fs::read_to_string(&path).unwrap();
    assert!(!stored.contains("secret-value"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    let mut config = TranslationConfig::read(dir).unwrap();
    assert_eq!(config.resolve(dir).unwrap().name(), "deepl");
    config.endpoint = Some("http://remote.example/".into());
    assert!(config.save(dir).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), stored);
    config.allow_insecure_http = true;
    config.save(dir).unwrap();
    config.select(ProviderKind::OpenAi);
    assert!(
        config.api_key_file.is_none() && config.endpoint.is_none() && !config.allow_insecure_http
    );
    assert!(config.resolve(dir).is_err());
    config.select(ProviderKind::Auto);
    assert_eq!(config.resolve(dir).unwrap().name(), "auto");
    fs::write(&path, r#"{"provider":"auto","api_key":"secret-value"}"#).unwrap();
    assert!(TranslationConfig::read(dir).is_err());
}

#[test]
fn environment_applies_only_when_loading_for_execution() {
    let dir = tempfile::tempdir().unwrap();
    if std::env::var_os("CRISP_TRANSLATE_TEST_CHILD").is_some() {
        let config = TranslationConfig::load(dir.path()).unwrap();
        assert_eq!(config.provider, ProviderKind::OpenAi);
        assert_eq!(config.model.as_deref(), Some("fixture"));
        assert_eq!(
            config.pack_dir.as_deref(),
            Some(std::path::Path::new("fixture-pack"))
        );
        assert_eq!(config.resolve(dir.path()).unwrap().name(), "openai");
        assert_eq!(
            TranslationConfig::read(dir.path()).unwrap().provider,
            ProviderKind::Auto
        );
        assert!(
            !serde_json::to_string(&config)
                .unwrap()
                .contains("secret-value")
        );
        return;
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("environment_applies_only_when_loading_for_execution")
        .env("CRISP_TRANSLATE_TEST_CHILD", "1")
        .env("CRISP_TRANSLATE_PROVIDER", "openai")
        .env("CRISP_TRANSLATE_API_KEY", "secret-value")
        .env("CRISP_TRANSLATE_ENDPOINT", "https://example.net")
        .env("CRISP_TRANSLATE_PACK_DIR", "fixture-pack")
        .env("CRISP_TRANSLATE_MODEL", "fixture")
        .status()
        .unwrap();
    assert!(status.success());
}
