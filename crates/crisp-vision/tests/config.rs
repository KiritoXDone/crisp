#![forbid(unsafe_code)]

use crisp_vision::{ProviderKind, TranslationConfig};
use std::fs;

#[test]
fn first_translation_requires_a_choice_once_and_stale_windows_cannot_replace_it() {
    for provider in [ProviderKind::Bilibili, ProviderKind::Auto] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert!(TranslationConfig::needs_choice(dir).unwrap());
        assert!(TranslationConfig::choose_first(dir, ProviderKind::DeepL).is_err());
        assert!(!dir.join("translate.json").exists());
        let selected = TranslationConfig::choose_first(dir, provider).unwrap();
        assert_eq!(selected.provider, provider);
        assert!(!TranslationConfig::needs_choice(dir).unwrap());
        for other in [ProviderKind::Bilibili, ProviderKind::Auto] {
            assert!(TranslationConfig::choose_first(dir, other).is_err());
            assert_eq!(TranslationConfig::read(dir).unwrap().provider, provider);
        }
        assert!(!dir.join("packs").exists());
    }
}

#[test]
fn bilibili_is_opt_in_with_no_custom_endpoint_credentials_or_model_downloads() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut config = TranslationConfig::default();
    assert_eq!(config.resolve(dir).unwrap().name(), "auto");
    config.select(ProviderKind::OpenAi);
    config.set_endpoint("https://example.invalid/v1/chat/completions".into());
    config.model = Some("private".into());
    config.api_key_file = Some(dir.join("unreadable"));
    config.select("bilibili".parse().unwrap());
    assert!(config.endpoint.is_none() && config.api_key_file.is_none() && config.model.is_none());
    config.save(dir).unwrap();
    let stored = TranslationConfig::read(dir).unwrap();
    assert_eq!(stored.resolve(dir).unwrap().name(), "bilibili");
    assert!(!dir.join("packs").exists());
    for field in ["endpoint", "model", "api_key_file", "api_key_env"] {
        let mut invalid = serde_json::to_value(&stored).unwrap();
        invalid[field] = "custom".into();
        let invalid: TranslationConfig = serde_json::from_value(invalid).unwrap();
        assert!(invalid.resolve(dir).is_err());
        assert!(invalid.save(dir).is_err());
    }
    config.select(ProviderKind::OpenAi);
    assert!(config.resolve(dir).is_err());
}

#[test]
fn public_service_ignores_private_connection_environment() {
    if std::env::var_os("CRISP_TEST_PUBLIC_SERVICE").is_some() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let config = TranslationConfig::load(dir).unwrap();
        assert!(!TranslationConfig::needs_choice(dir).unwrap());
        assert!(TranslationConfig::choose_first(dir, ProviderKind::Auto).is_err());
        assert_eq!(config.resolve(dir).unwrap().name(), "bilibili");
        assert!(config.endpoint.is_none() && config.model.is_none());
        assert!(config.api_key_file.is_none() && config.api_key_env.is_none());
        assert!(!dir.join("translate.json").exists());
        return;
    }
    // Keep process-wide environment changes out of concurrently running tests.
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "public_service_ignores_private_connection_environment",
        ])
        .env("CRISP_TEST_PUBLIC_SERVICE", "1")
        .env("CRISP_TRANSLATE_PROVIDER", "bilibili")
        .env("CRISP_TRANSLATE_API_KEY", "private-key")
        .env("CRISP_TRANSLATE_ENDPOINT", "https://example.invalid")
        .env("CRISP_TRANSLATE_MODEL", "private-model")
        .status()
        .unwrap();
    assert!(status.success());
}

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
        let status = TranslationConfig::settings_status(dir.path()).unwrap();
        assert_eq!(status["config"]["provider"], "openai");
        assert_eq!(status["config"]["model"], "fixture");
        assert_eq!(status["saved_config"]["provider"], "auto");
        assert!(status["saved_config"]["model"].is_null());
        assert!(status["saved_config"]["api_key_env"].is_null());
        assert!(!status.to_string().contains("secret-value"));
        assert_eq!(status["http_probe"], false);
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

#[test]
fn desktop_keys_survive_reload_rotate_and_are_removed_without_touching_external_files() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let external = dir.join("user-key");
    fs::write(&external, "user-managed").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&external, fs::Permissions::from_mode(0o600)).unwrap();
    }
    TranslationConfig {
        provider: ProviderKind::OpenAi,
        api_key_file: Some(external.clone()),
        ..Default::default()
    }
    .save(dir)
    .unwrap();
    let store = |key: &str| {
        TranslationConfig::store_api_key(
            dir,
            ProviderKind::OpenAi,
            "https://api.example.test/v1/chat/completions",
            Some("demo"),
            key,
        )
    };
    store("first-demo-key").unwrap();
    let saved = TranslationConfig::read(dir).unwrap();
    let first = saved.api_key_file.as_ref().unwrap();
    assert_ne!(first, &external);
    assert!(saved.resolve(dir).is_ok());
    assert_eq!(fs::read_to_string(first).unwrap(), "first-demo-key");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            first.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            first
                .parent()
                .unwrap()
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    let json = fs::read_to_string(dir.join("translate.json")).unwrap();
    assert!(!json.contains("first-demo-key"));
    assert!(store("not a key").is_err());
    assert!(
        TranslationConfig::store_api_key(
            dir,
            ProviderKind::OpenAi,
            "http://other.test",
            None,
            "second-demo-key"
        )
        .is_err()
    );
    assert!(first.exists());
    assert_eq!(
        fs::read_to_string(dir.join("translate.json")).unwrap(),
        json
    );
    let second = store("second-demo-key").unwrap().api_key_file.unwrap();
    assert_ne!(first, &second);
    assert!(!first.exists());
    assert_eq!(fs::read_to_string(&second).unwrap(), "second-demo-key");
    assert!(
        !fs::read_to_string(dir.join("translate.json"))
            .unwrap()
            .contains("second-demo-key")
    );
    TranslationConfig::default().save(dir).unwrap();
    assert!(!second.exists());
    assert_eq!(fs::read_to_string(external).unwrap(), "user-managed");
}

#[test]
fn managed_translation_preserves_older_preferences_and_bypasses_custom_adapters() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.join("translate.json");
    let original =
        serde_json::json!({"provider":"marian","pack_dir":dir.join("custom")}).to_string();
    fs::write(&path, &original).unwrap();
    let config = TranslationConfig::read(dir).unwrap();
    assert_eq!(config.provider, ProviderKind::Firefox);
    assert_eq!(
        "marian".parse::<ProviderKind>().unwrap(),
        ProviderKind::Firefox
    );
    assert_eq!(
        "firefox".parse::<ProviderKind>().unwrap(),
        ProviderKind::Firefox
    );
    let mut custom = config.clone();
    custom.select(ProviderKind::Bergamot);
    let translate = |c: &TranslationConfig| {
        c.resolve(dir)
            .unwrap()
            .translate("Read the manual.", None, "zh")
            .unwrap_err()
    };
    assert!(
        translate(&config)
            .get_ref()
            .unwrap()
            .is::<crisp_vision::MissingTranslationPack>()
    );
    assert_eq!(translate(&custom).kind(), std::io::ErrorKind::Unsupported);
    custom.pack_dir = None;
    assert!(
        translate(&custom)
            .get_ref()
            .unwrap()
            .is::<crisp_vision::MissingTranslationPack>()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert!(!dir.join("packs").exists());
}
