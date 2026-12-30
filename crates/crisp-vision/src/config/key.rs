//! Provision a private credential reference for the single-field desktop form.
//! Never overwrite or delete a key file provided by the user.
use super::{Path, ProviderKind, TranslationConfig, fs, io, valid_key};
use std::{fs::OpenOptions, io::Write};

const PREFIX: &str = ".crisp-translation-";
const RANDOM: usize = 24;

impl TranslationConfig {
    /// Publish the settings last. If writing either file fails, the previous
    /// configuration and its key remain usable and TempDir removes the draft.
    pub fn store_api_key(
        dir: &Path,
        provider: ProviderKind,
        endpoint: &str,
        model: Option<&str>,
        key: &str,
    ) -> io::Result<Self> {
        if !matches!(
            provider,
            ProviderKind::OpenAi
                | ProviderKind::Responses
                | ProviderKind::Messages
                | ProviderKind::DeepL
        ) || !valid_key(key)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid translation API key",
            ));
        }
        let mut config = Self::read(dir)?;
        config.select(provider);
        if matches!(provider, ProviderKind::Responses | ProviderKind::Messages) && model.is_none() {
            return Err(super::invalid());
        }
        config.set_endpoint(endpoint.to_owned());
        config.model = model.map(str::to_owned);
        // An old CLI configuration can explicitly opt into plaintext HTTP.
        // The desktop form never opts a newly supplied credential into it.
        config.allow_insecure_http = false;
        config.validate()?;
        Self::ensure_dir(dir)?;
        let mut builder = tempfile::Builder::new();
        builder.prefix(PREFIX).rand_bytes(RANDOM);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            builder.permissions(fs::Permissions::from_mode(0o700));
            options.mode(0o600);
        }
        let stage = builder.tempdir_in(dir)?;
        let root = std::path::absolute(stage.path())?;
        #[cfg(windows)]
        let root = crate::pack::windows::private_directory(&root)?;
        let target = root.join("key");
        {
            let mut file = options.open(&target)?;
            file.write_all(key.as_bytes())?;
            file.sync_all()?;
        }
        config.api_key_env = None;
        config.api_key_file = Some(target);
        config.save(dir)?;
        let _ = stage.keep();
        Ok(config)
    }
}

/// Only remove our own generated file inside the current data directory.
/// A legacy file path may refer to an unrelated credential or a symlink.
pub(super) fn retire(dir: &Path, previous: &Path) -> Option<()> {
    let base = std::path::absolute(dir).ok()?;
    let relative = previous.strip_prefix(&base).ok()?;
    let (id, tail) = relative.components().next().and_then(|part| {
        let name = part.as_os_str().to_str()?;
        Some((name, relative.strip_prefix(name).ok()?))
    })?;
    let suffix = id.strip_prefix(PREFIX)?;
    let folder = base.join(id);
    #[cfg(windows)]
    let name = Path::new("private/key");
    #[cfg(not(windows))]
    let name = Path::new("key");
    if suffix.len() != RANDOM
        || !suffix.bytes().all(|c| c.is_ascii_alphanumeric())
        || tail != name
        || !fs::symlink_metadata(&folder).ok()?.is_dir()
    {
        return None;
    }
    #[cfg(windows)]
    if !fs::symlink_metadata(folder.join("private")).ok()?.is_dir() {
        return None;
    }
    fs::remove_file(previous).ok()?;
    #[cfg(windows)]
    fs::remove_dir(folder.join("private")).ok()?;
    fs::remove_dir(folder).ok()
}
