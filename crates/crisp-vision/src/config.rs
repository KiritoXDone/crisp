//! Persistent preferences contain references only. Environment overrides and
//! key material are resolved inside the vision worker for each request.
#![forbid(unsafe_code)]

mod key;

use crate::{
    AppleTranslationProvider, Availability, BergamotPackProvider, DeepLProvider, HttpTransport,
    OfflineGlossaryProvider, OllamaProvider, OpenAiCompatProvider, TranslationProvider,
    apple_translation_availability,
    http_translate::{DEEPL, OLLAMA, OPENAI, valid_key},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    env,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    str::FromStr,
};

#[derive(Clone, Copy, Default, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    #[default]
    Auto,
    Apple,
    Bergamot,
    #[serde(alias = "marian")]
    Firefox,
    Bilibili,
    Ollama,
    OpenAi,
    Responses,
    Messages,
    DeepL,
    Glossary,
}

impl FromStr for ProviderKind {
    type Err = io::Error;
    fn from_str(input: &str) -> io::Result<Self> {
        match input {
            "auto" => Ok(Self::Auto),
            "apple" => Ok(Self::Apple),
            "bergamot" => Ok(Self::Bergamot),
            "firefox" | "marian" => Ok(Self::Firefox),
            "bilibili" => Ok(Self::Bilibili),
            "ollama" => Ok(Self::Ollama),
            "openai" => Ok(Self::OpenAi),
            "responses" => Ok(Self::Responses),
            "messages" => Ok(Self::Messages),
            "deepl" => Ok(Self::DeepL),
            "glossary" => Ok(Self::Glossary),
            _ => Err(io::Error::other("unknown translation provider")),
        }
    }
}

#[derive(Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TranslationConfig {
    pub provider: ProviderKind,
    pub endpoint: Option<String>,
    pub model: Option<String>,
    pub api_key_file: Option<PathBuf>,
    pub api_key_env: Option<String>,
    pub pack_dir: Option<PathBuf>,
    pub allow_insecure_http: bool,
}

fn setting(name: &str) -> io::Result<Option<String>> {
    env::var_os(name)
        .map(|s| {
            s.into_string()
                .map_err(|_| io::Error::other("invalid translation environment"))
        })
        .transpose()
}

fn invalid() -> io::Error {
    io::Error::other("invalid translate.json or translation setting")
}
fn key_error() -> io::Error {
    io::Error::other("set an API key environment variable or private key file (0600)")
}

impl TranslationConfig {
    /// An explicitly saved `auto` is an offline preference, including on upgrade.
    /// An environment-selected service or pack also takes precedence.
    pub fn needs_choice(dir: &Path) -> io::Result<bool> {
        Ok(env::var_os("CRISP_TRANSLATE_PROVIDER").is_none()
            && env::var_os("CRISP_TRANSLATE_PACK_DIR").is_none()
            && !dir.join("translate.json").try_exists()?)
    }

    /// A second window may still have the prompt open. Never replace a
    /// newer choice or send the pending text to a different destination.
    pub fn choose_first(dir: &Path, provider: ProviderKind) -> io::Result<Self> {
        if !matches!(provider, ProviderKind::Auto | ProviderKind::Bilibili) {
            return Err(invalid());
        }
        let changed = || io::Error::other("Translation settings changed. Please translate again.");
        if !Self::needs_choice(dir)? {
            return Err(changed());
        }
        let config = Self {
            provider,
            ..Self::default()
        };
        config
            .stage(dir)?
            .persist_noclobber(dir.join("translate.json"))
            .map_err(|e| match e.error.kind() {
                io::ErrorKind::AlreadyExists => changed(),
                _ => e.error,
            })?;
        Ok(config)
    }

    /// Only read persisted settings when editing them. Never save the environment.
    pub fn read(dir: &Path) -> io::Result<Self> {
        let path = dir.join("translate.json");
        match fs::metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Ok(meta) if meta.is_file() && meta.len() <= 65536 => {}
            _ => return Err(invalid()),
        }
        serde_json::from_slice(&fs::read(path)?).map_err(|_| invalid())
    }

    pub fn load(dir: &Path) -> io::Result<Self> {
        Self::read(dir)?.with_environment()
    }

    fn with_environment(self) -> io::Result<Self> {
        let mut config = self;
        if let Some(kind) = setting("CRISP_TRANSLATE_PROVIDER")? {
            config.select(kind.parse()?);
        }
        if let Some(value) = env::var_os("CRISP_TRANSLATE_PACK_DIR") {
            config.pack_dir = Some(value.into());
        }
        // Credentials and destinations in the environment belong to custom
        // connections. The public service has a fixed URL and needs no key.
        if config.provider == ProviderKind::Bilibili {
            config.validate()?;
            return Ok(config);
        }
        if let Some(value) = setting("CRISP_TRANSLATE_ENDPOINT")? {
            config.set_endpoint(value);
        }
        if let Some(value) = setting("CRISP_TRANSLATE_MODEL")? {
            config.model = Some(value);
        }
        if env::var_os("CRISP_TRANSLATE_API_KEY").is_some() {
            config.api_key_env = Some("CRISP_TRANSLATE_API_KEY".into());
            config.api_key_file = None;
        } else if let Some(path) = env::var_os("CRISP_TRANSLATE_API_KEY_FILE") {
            config.api_key_env = None;
            config.api_key_file = Some(path.into());
        }
        config.validate()?;
        Ok(config)
    }

    /// Keep the editable, persisted references separate from process overrides.
    /// Only the worker resolves those references to secrets.
    pub fn settings_status(dir: &Path) -> io::Result<serde_json::Value> {
        let saved = Self::read(dir)?;
        let effective = saved.clone().with_environment()?;
        let mut report = effective.status(dir);
        report["needs_choice"] = json!(Self::needs_choice(dir)?);
        if saved != effective {
            report["saved_config"] = json!(saved);
        }
        Ok(report)
    }

    /// Do not forward a saved key to a newly configured server. An explicit
    /// key reference in the same update is applied after the URL.
    pub fn set_endpoint(&mut self, endpoint: String) {
        let default = match self.provider {
            ProviderKind::OpenAi => OPENAI,
            ProviderKind::DeepL => DEEPL,
            ProviderKind::Ollama => OLLAMA,
            _ => "",
        };
        if self.endpoint.as_deref().unwrap_or(default) != endpoint {
            self.api_key_env = None;
            self.api_key_file = None;
        }
        self.endpoint = Some(endpoint);
    }

    pub fn select(&mut self, provider: ProviderKind) {
        // A different service must not inherit the last service's endpoint or credentials.
        if self.provider != provider
            && (provider == ProviderKind::Bilibili
                || matches!(
                    self.provider,
                    ProviderKind::OpenAi
                        | ProviderKind::Responses
                        | ProviderKind::Messages
                        | ProviderKind::DeepL
                        | ProviderKind::Ollama
                ))
        {
            self.endpoint = None;
            self.model = None;
            self.api_key_env = None;
            self.api_key_file = None;
            self.allow_insecure_http = false;
        }
        self.provider = provider;
    }

    fn validate(&self) -> io::Result<()> {
        if self.provider == ProviderKind::Bilibili
            && (self.endpoint.is_some()
                || self.model.is_some()
                || self.api_key_env.is_some()
                || self.api_key_file.is_some()
                || self.allow_insecure_http)
        {
            return Err(io::Error::other(
                "bilibili uses a fixed public service without connection settings",
            ));
        }
        if self.api_key_env.is_some() && self.api_key_file.is_some()
            || self.api_key_env.as_deref().is_some_and(|s| {
                s.is_empty()
                    || s.len() > 256
                    || s.as_bytes()[0].is_ascii_digit()
                    || !s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            })
            || self.model.as_ref().is_some_and(|s| {
                s.trim().is_empty() || s.len() > 256 || s.chars().any(char::is_control)
            })
            || [&self.api_key_file, &self.pack_dir]
                .into_iter()
                .flatten()
                .any(|p| p.as_os_str().is_empty() || p.as_os_str().len() > 4096)
        {
            return Err(invalid());
        }
        if self.endpoint.is_some() {
            self.http("").parse()?;
        }
        Ok(())
    }

    fn stage(&self, dir: &Path) -> io::Result<tempfile::NamedTempFile> {
        self.validate()?;
        if self.api_key_file.is_some() {
            self.key()?;
        }
        Self::ensure_dir(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            temp.as_file()
                .set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        temp.write_all(&serde_json::to_vec_pretty(self)?)?;
        temp.as_file().sync_all()?;
        Ok(temp)
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        let temp = self.stage(dir)?;
        let previous = Self::read(dir).ok().and_then(|cfg| cfg.api_key_file);
        temp.persist(dir.join("translate.json"))
            .map_err(|e| e.error)?;
        if let Some(path) = previous
            && Some(&path) != self.api_key_file.as_ref()
        {
            key::retire(dir, &path);
        }
        Ok(())
    }

    fn ensure_dir(dir: &Path) -> io::Result<()> {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(dir)?;
        Ok(())
    }

    /// Read-only lookup. Never apply environment endpoint overrides to a
    /// draft key, or send the stored credential to an edited URL.
    pub fn models(
        dir: &Path,
        provider: &str,
        endpoint: &str,
        key: Option<&str>,
        use_saved_key: bool,
    ) -> io::Result<(Vec<String>, bool)> {
        let saved;
        let key = if use_saved_key {
            let config = Self::read(dir)?;
            if key.is_some()
                || config.provider != provider.parse()?
                || config.endpoint.as_deref().unwrap_or(
                    if config.provider == ProviderKind::OpenAi {
                        OPENAI
                    } else {
                        ""
                    },
                ) != endpoint
            {
                return Err(key_error());
            }
            saved = config.key()?.ok_or_else(key_error)?;
            Some(saved.as_str())
        } else {
            key
        };
        crate::http_translate::list_models(provider, endpoint, key)
    }

    fn key(&self) -> io::Result<Option<String>> {
        let key = if let Some(name) = &self.api_key_env {
            env::var(name).map_err(|_| key_error())?
        } else if let Some(path) = &self.api_key_file {
            if !path.is_file() {
                return Err(key_error());
            }
            let file = File::open(path).map_err(|_| key_error())?;
            let meta = file.metadata()?;
            if !meta.is_file() || meta.len() > 8194 {
                return Err(key_error());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.mode() & 0o077 != 0 || meta.uid() != rustix::process::geteuid().as_raw() {
                    return Err(key_error());
                }
            }
            let mut s = String::new();
            file.take(8195)
                .read_to_string(&mut s)
                .map_err(|_| key_error())?;
            s.truncate(s.trim_end_matches(['\r', '\n']).len());
            s
        } else {
            return Ok(None);
        };
        if !valid_key(&key) {
            return Err(key_error());
        }
        Ok(Some(key))
    }

    fn http(&self, default: &str) -> HttpTransport {
        let mut http = HttpTransport::new(self.endpoint.as_deref().unwrap_or(default));
        http.allow_insecure_http = self.allow_insecure_http;
        http
    }

    fn custom_pack(&self, dir: &Path) -> Option<BergamotPackProvider> {
        let path = dir.join("packs/translate");
        self.pack_dir
            .clone()
            .or_else(|| path.symlink_metadata().ok().map(|_| path))
            .map(BergamotPackProvider::new)
    }

    pub fn resolve(&self, dir: &Path) -> io::Result<Box<dyn TranslationProvider>> {
        self.validate()?;
        Ok(match self.provider {
            ProviderKind::Auto | ProviderKind::Firefox => Box::new(Offline {
                automatic: self.provider == ProviderKind::Auto,
                custom: self.custom_pack(dir),
                managed: BergamotPackProvider::managed(dir),
                legacy: BergamotPackProvider::legacy(dir),
            }),
            ProviderKind::Bilibili => Box::new(crate::http_translate::Bilibili),
            ProviderKind::Apple => Box::new(AppleTranslationProvider),
            ProviderKind::Bergamot => Box::new(
                self.custom_pack(dir)
                    .unwrap_or_else(|| BergamotPackProvider::managed(dir)),
            ),
            ProviderKind::Glossary => Box::new(OfflineGlossaryProvider),
            ProviderKind::Ollama => Box::new(OllamaProvider {
                http: self.http(OLLAMA),
                model: self.model.clone().unwrap_or_else(|| "llama3.2".into()),
            }),
            ProviderKind::OpenAi => {
                let http = self.http(OPENAI);
                let api_key = self.key()?;
                if api_key.is_none() && !http.parse()?.local() {
                    return Err(key_error());
                }
                Box::new(OpenAiCompatProvider {
                    http,
                    model: self.model.clone().unwrap_or_else(|| "gpt-4o-mini".into()),
                    api_key,
                })
            }
            ProviderKind::Responses | ProviderKind::Messages => {
                use crate::http_translate::{TextApi, TextProtocol};
                let http = HttpTransport::new(self.endpoint.as_deref().ok_or_else(invalid)?);
                let api_key = self.key()?;
                if api_key.is_none() && !http.parse()?.local() {
                    return Err(key_error());
                }
                let model = self.model.clone().ok_or_else(invalid)?;
                let protocol = if self.provider == ProviderKind::Responses {
                    TextProtocol::Responses
                } else {
                    TextProtocol::Messages
                };
                Box::new(TextApi {
                    protocol,
                    http,
                    model,
                    api_key,
                })
            }
            ProviderKind::DeepL => Box::new(DeepLProvider {
                http: self.http(DEEPL),
                api_key: self.key()?.ok_or_else(key_error)?,
            }),
        })
    }

    /// Report client configuration readiness without contacting an HTTP server.
    pub fn status(&self, dir: &Path) -> serde_json::Value {
        let ready = |kind| {
            if self.provider != kind {
                return Availability::NeedsUserGesture;
            }
            if self.resolve(dir).is_err() {
                return Availability::NeedsPermission;
            }
            Availability::Available
        };
        let managed = BergamotPackProvider::managed(dir);
        let forward = managed.availability("en", "zh");
        let reverse = managed.availability("zh", "en");
        let legacy = BergamotPackProvider::legacy(dir);
        let custom = self.custom_pack(dir);
        let custom_ready = custom.as_ref().map(|pack| pack.availability("en", "zh"));
        json!({
            "config":self,
            "http_probe":false,
            "bergamot_directions":{"en-zh":forward, "zh-en":reverse},
            "custom_pack":custom_ready,
            "legacy_directions":{"en-zh":legacy.availability("en","zh"), "zh-en":legacy.availability("zh","en")},
            "pair":["en","zh"],
            "providers":{
                "apple":apple_translation_availability(Some("en"),"zh-Hans"),
                "bergamot":custom_ready.unwrap_or(forward),
                "firefox":forward,
                "ppocr":crate::OcrPackProvider::from_dir(dir.join("packs/ppocr")).availability(),
                "bilibili":ready(ProviderKind::Bilibili),
                "ollama":ready(ProviderKind::Ollama),
                "openai":ready(ProviderKind::OpenAi),
                "responses":ready(ProviderKind::Responses),
                "messages":ready(ProviderKind::Messages),
                "deepl":ready(ProviderKind::DeepL),
                "glossary":Availability::Available,
            }
        })
    }
}

struct Offline {
    automatic: bool,
    custom: Option<BergamotPackProvider>,
    managed: BergamotPackProvider,
    legacy: BergamotPackProvider,
}

impl TranslationProvider for Offline {
    fn name(&self) -> &str {
        if self.automatic { "auto" } else { "firefox" }
    }
    fn ascii_placeholders(&self) -> bool {
        true
    }
    fn local_batch(&self, target: &str) -> Option<&BergamotPackProvider> {
        let engine = self.managed.local_batch(target)?;
        // Keep provider choice per paragraph when a system or custom engine
        // could handle it. Only the managed helper supports paragraph arrays.
        if self.automatic && (self.custom.is_some() || cfg!(target_os = "macos")) {
            return None;
        }
        Some(engine)
    }
    fn translate(&self, text: &str, source: Option<&str>, target: &str) -> io::Result<String> {
        if self.automatic {
            match AppleTranslationProvider.translate(text, source, target) {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::Unsupported
                    ) => {}
                result => return result,
            }
            if let Some(pack) = &self.custom {
                match pack.translate(text, source, target) {
                    Err(e) if e.kind() == io::ErrorKind::Unsupported => {}
                    result => return result,
                }
            }
        }
        match self.managed.translate(text, source, target) {
            // Never mask a damaged or failed Bergamot installation. Only a
            // genuinely absent direction may reuse a pre-upgrade engine.
            Err(missing)
                if missing
                    .get_ref()
                    .is_some_and(|e| e.is::<crate::MissingTranslationPack>()) =>
            {
                match self.legacy.translate(text, source, target) {
                    Err(e) if e.kind() == io::ErrorKind::Unsupported => Err(missing),
                    result => result,
                }
            }
            result => result,
        }
    }
}
