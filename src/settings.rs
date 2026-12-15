mod credential;
use crate::{
    policy::{Config, Policy},
    storage::Store,
};
use anyhow::{ensure, Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const FILE: &str = "tmux-portfolio.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Dark,
    Light,
    Xp,
    #[serde(rename = "macos")]
    Mac,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Zh,
    En,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Appearance {
    pub theme: Theme,
    pub language: Language,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    #[serde(default)]
    appearance: Appearance,
    #[serde(default = "default_port")]
    port: u16,
    policy: Config,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        rename = "modelApiKeyEncrypted"
    )]
    encrypted_key: String,
}
fn default_port() -> u16 {
    17300
}

pub struct Settings {
    pub path: PathBuf,
    pub appearance: Appearance,
    pub port: u16,
    pub model_api_key: String,
    key_path: PathBuf,
    env_key: Option<(String, String)>,
    pub env_model: String,
}

fn legacy<T: DeserializeOwned + Default>(path: PathBuf) -> T {
    let value = fs::read_to_string(path).unwrap_or_default();
    serde_json::from_value(serde_json::Value::String(value.trim().into())).unwrap_or_default()
}

// A package under /usr/bin is normally read-only. Never use the shell's
// working directory, which may be an untrusted project selected for an agent.
fn config_in(dir: &Path) -> PathBuf {
    let path = dir.join(FILE);
    let legacy = dir.join("tmux-profolio.json");
    if path.symlink_metadata().is_err() && legacy.symlink_metadata().is_ok() {
        legacy
    } else {
        path
    }
}
pub fn location(data: &Path) -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let dir = exe.parent().context("missing executable directory")?;
    let path = config_in(dir);
    if path.symlink_metadata().is_ok() {
        return Ok(path);
    }
    match NamedTempFile::new_in(dir) {
        Ok(_) => Ok(path),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
            ) =>
        {
            Ok(config_in(data))
        }
        Err(e) => Err(e).with_context(|| format!("cannot create settings in {}", dir.display())),
    }
}

impl Settings {
    pub fn open(path: PathBuf, data: &Path, db: &Store) -> Result<(Self, Policy)> {
        Self::load(path, data, Some(db))
    }

    // Validate a replacement before asking the running service to stop.
    pub fn existing(path: PathBuf, data: &Path) -> Result<(Self, Policy)> {
        Self::load(path, data, None)
    }

    fn load(path: PathBuf, data: &Path, db: Option<&Store>) -> Result<(Self, Policy)> {
        let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
        let opened = fs::File::options()
            .read(true)
            .custom_flags(flags.bits() as i32)
            .open(&path);
        let existing = opened.is_ok();
        let doc: Document = match opened {
            Ok(mut file) => {
                let meta = file.metadata()?;
                ensure!(
                    meta.is_file()
                        && meta.uid() == rustix::process::geteuid().as_raw()
                        && meta.nlink() == 1,
                    "expected a private regular settings file owned by the current user: {}",
                    path.display()
                );
                if meta.mode() & 0o077 != 0 {
                    file.set_permissions(fs::Permissions::from_mode(0o600))?;
                }
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)
                    .with_context(|| format!("cannot read {}", path.display()))?;
                serde_json::from_slice(&bytes)
                    .with_context(|| format!("invalid settings in {}", path.display()))?
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Document {
                appearance: Appearance {
                    theme: legacy(data.join("theme")),
                    language: legacy(data.join("language")),
                },
                port: default_port(),
                policy: db
                    .context("Missing running service configuration")?
                    .config()?,
                encrypted_key: String::new(),
            },
            Err(e) => {
                return Err(e).with_context(|| format!("cannot open settings {}", path.display()))
            }
        };
        ensure!(
            doc.port != 0,
            "port must be in 1..=65535 in {}",
            path.display()
        );
        let key_path = data.join("ai-review.key");
        let model_api_key = credential::open(&key_path, &doc.policy.ai.api_url, &doc.encrypted_key)
            .with_context(|| format!("Cannot decrypt the model key. Restore {} and the original API URL, or remove modelApiKeyEncrypted from {} and enter the key again.",key_path.display(),path.display()))?;
        crate::reviewer::validate_key(&model_api_key)?;
        let policy = Policy::new(doc.policy)
            .with_context(|| format!("invalid policy in {}", path.display()))?;
        let settings = Self {
            path,
            appearance: doc.appearance,
            port: doc.port,
            model_api_key,
            key_path,
            env_key: None,
            env_model: String::new(),
        };
        if !existing {
            settings.write(
                &policy.config,
                settings.appearance,
                settings.port,
                &settings.model_api_key,
                true,
            )?;
        }
        Ok((settings, policy))
    }

    pub fn set_env_key(&mut self, endpoint: &str, key: String) -> Result<()> {
        if !key.is_empty() {
            crate::reviewer::validate_key(&key)?;
            self.env_key = Some((endpoint.trim().to_owned(), key));
        }
        Ok(())
    }

    pub fn effective_key<'a>(&'a self, endpoint: &str, saved: &'a str) -> &'a str {
        if !saved.is_empty() {
            return saved;
        }
        self.env_key
            .as_ref()
            .filter(|(url, _)| url == endpoint.trim())
            .map_or("", |(_, key)| key.as_str())
    }

    fn write(
        &self,
        config: &Config,
        appearance: Appearance,
        port: u16,
        model_api_key: &str,
        create: bool,
    ) -> Result<()> {
        let save = || -> Result<()> {
            let mut file =
                NamedTempFile::new_in(self.path.parent().context("missing settings directory")?)?;
            file.as_file()
                .set_permissions(fs::Permissions::from_mode(0o600))?;
            serde_json::to_writer_pretty(
                &mut file,
                &Document {
                    appearance,
                    port,
                    policy: config.clone(),
                    encrypted_key: credential::seal(
                        &self.key_path,
                        &config.ai.api_url,
                        model_api_key,
                    )?,
                },
            )?;
            writeln!(file)?;
            file.as_file().sync_all()?;
            if create {
                file.persist_noclobber(&self.path)?;
            } else {
                file.persist(&self.path)?;
            }
            Ok(())
        };
        save().with_context(|| format!("cannot save settings to {}", self.path.display()))
    }

    pub fn save_policy(&self, policy: &Config, key: &str) -> Result<()> {
        self.write(policy, self.appearance, self.port, key, false)
    }

    pub fn save_port(&mut self, policy: &Config, port: u16) -> Result<()> {
        if port != 0 && port != self.port {
            self.write(policy, self.appearance, port, &self.model_api_key, false)?;
            self.port = port;
        }
        Ok(())
    }

    pub fn update_appearance(
        &mut self,
        policy: &Config,
        theme: Option<Theme>,
        language: Option<Language>,
    ) -> Result<()> {
        let next = Appearance {
            theme: theme.unwrap_or(self.appearance.theme),
            language: language.unwrap_or(self.appearance.language),
        };
        self.write(policy, next, self.port, &self.model_api_key, false)?;
        self.appearance = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn import_old_appearance_and_policy_once() -> Result<()> {
        let root = tempfile::tempdir()?;
        let data = root.path().join("old");
        fs::create_dir(&data)?;
        fs::write(data.join("theme"), "macos\n")?;
        fs::write(data.join("language"), "en\n")?;
        let db_path = data.join("state.sqlite3");
        let db = Store::open(&db_path)?;
        rusqlite::Connection::open(&db_path)?.execute(
            "INSERT INTO config VALUES(1,?)",
            [r#"{"maxSessions":15,"ai":{"model":"migration"}}"#],
        )?;
        let path = root.path().join(FILE);
        let (mut settings, policy) = Settings::open(path.clone(), &data, &db)?;
        assert_eq!(policy.config.max_sessions, 15);
        assert_eq!(
            settings.appearance,
            Appearance {
                theme: Theme::Mac,
                language: Language::En
            }
        );
        assert_eq!(fs::metadata(&path)?.mode() & 0o777, 0o600);
        settings.save_port(&policy.config, 17777)?;
        settings.save_port(&policy.config, 0)?;
        settings.update_appearance(&policy.config, Some(Theme::Xp), None)?;
        fs::write(data.join("language"), "zh")?;
        rusqlite::Connection::open(&db_path)?.execute("DELETE FROM config", [])?;
        let (restored, policy) = Settings::open(path, &data, &db)?;
        assert_eq!(
            restored.appearance,
            Appearance {
                theme: Theme::Xp,
                language: Language::En
            }
        );
        assert_eq!(restored.port, 17777);
        assert_eq!(policy.config.ai.model, "migration");
        assert_eq!(policy.config.max_sessions, 15);
        Ok(())
    }

    #[test]
    fn model_key_is_private_and_bound_to_the_endpoint() -> Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let path = dir.join(FILE);
        let db = Store::open(Path::new(":memory:"))?;
        let (mut settings, policy) = Settings::open(path.clone(), dir, &db)?;
        let url = &policy.config.ai.api_url;
        settings.set_env_key(url, "env-example".into())?;
        assert_eq!(settings.effective_key(url, ""), "env-example");
        assert_eq!(settings.effective_key("https://example.org", ""), "");
        assert_eq!(
            settings.effective_key(url, "saved-example"),
            "saved-example"
        );
        settings.save_policy(&policy.config, "saved-example")?;
        let raw = fs::read_to_string(&path)?;
        assert!(!raw.contains("saved-example") && !raw.contains("env-example"));
        assert_eq!(
            fs::metadata(dir.join("ai-review.key"))?.mode() & 0o777,
            0o600
        );
        let (restored, _) = Settings::open(path.clone(), dir, &db)?;
        assert_eq!(restored.model_api_key, "saved-example");
        fs::write(&path, raw.replace(url, "https://example.org"))?;
        assert!(Settings::open(path.clone(), dir, &db).is_err());
        settings.save_policy(&policy.config, "")?;
        assert!(!fs::read_to_string(path)?.contains("modelApiKeyEncrypted"));
        Ok(())
    }

    #[test]
    fn bad_configuration_never_silently_resets_policy() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let path = dir.join(FILE);
        let db = Store::open(Path::new(":memory:"))?;
        for bad in [
            "{",
            r#"{"policy":{"reviewMode":"invalid"}}"#,
            r#"{"policy":{},"port":0}"#,
            r#"{"appearance":{"language":"en"}}"#,
        ] {
            fs::write(&path, bad)?;
            assert!(Settings::open(path.clone(), dir, &db).is_err());
            assert_eq!(fs::read_to_string(&path)?, bad);
        }
        let link = dir.join("link.json");
        symlink(&path, &link)?;
        assert!(Settings::open(link, dir, &db).is_err());
        Ok(())
    }
}
