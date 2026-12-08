//! Edits only Keybridge-owned keys in Devin Desktop (`User/settings.json`) and
//! Devin CLI (`credentials.toml`), preserving all user settings, MCP servers,
//! skills, rules, plugins, and existing Windsurf credentials.
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Map, Value};
use toml_edit::{value as toml_value, DocumentMut};

use crate::{store::DevinSelection, Error, Result};

const AGENT_ENV_KEY: &str = "devin.acp.agentEnv";
const API_SERVER_URL_ENV: &str = "WINDSURF_API_SERVER_URL";
pub(super) const BUNDLED_AGENTS: [&str; 3] = ["devin-cli", "summary-agent", "codemap-agent"];

const CREDENTIALS_URL_KEY: &str = "api_server_url";
const CREDENTIALS_API_KEY: &str = "windsurf_api_key";

#[derive(Clone, Debug)]
pub(super) struct DevinPaths {
    pub settings_path: PathBuf,
    pub credentials_path: PathBuf,
}

impl DevinPaths {
    pub(super) fn managed() -> Result<Self> {
        let config_dir = dirs::config_dir()
            .ok_or_else(|| Error::Config("cannot resolve user config directory".into()))?;
        let settings_path = config_dir.join("Devin").join("User").join("settings.json");

        let cli_dir = std::env::var_os("DEVIN_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                if cfg!(windows) {
                    config_dir.join("Devin")
                } else {
                    std::env::var_os("XDG_CONFIG_HOME")
                        .filter(|value| !value.is_empty())
                        .map(PathBuf::from)
                        .or_else(|| dirs::home_dir().map(|home| home.join(".config")))
                        .unwrap_or_else(|| config_dir.clone())
                        .join("devin")
                }
            });
        let credentials_path = cli_dir.join("credentials.toml");
        Ok(Self {
            settings_path,
            credentials_path,
        })
    }

    pub(super) fn installed(&self) -> bool {
        self.settings_path
            .parent()
            .and_then(Path::parent)
            .is_some_and(Path::is_dir)
            || self.credentials_path.parent().is_some_and(Path::is_dir)
    }
}

pub(super) fn load_settings(path: &Path) -> Result<Map<String, Value>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => return Err(error.into()),
    };
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    json5::from_str::<Map<String, Value>>(&text)
        .map_err(|error| Error::Config(format!("parse Devin User/settings.json: {error}")))
}

pub(super) fn save_settings(path: &Path, settings: &Map<String, Value>) -> Result<()> {
    let text = format!("{}\n", serde_json::to_string_pretty(settings)?);
    write_atomic_if_changed(path, &text, "json.keybridge-tmp")
}

pub(super) fn load_credentials(path: &Path) -> Result<DocumentMut> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(DocumentMut::new()),
        Err(error) => return Err(error.into()),
    };
    if text.trim().is_empty() {
        return Ok(DocumentMut::new());
    }
    text.parse::<DocumentMut>()
        .map_err(|error| Error::Config(format!("parse Devin credentials.toml: {error}")))
}

pub(super) fn save_credentials(path: &Path, doc: &DocumentMut) -> Result<()> {
    let text = doc.to_string();
    write_atomic_if_changed(path, &text, "toml.keybridge-tmp")
}

fn write_atomic_if_changed(path: &Path, text: &str, tmp_ext: &str) -> Result<()> {
    if fs::read_to_string(path).is_ok_and(|current| current == text) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension(tmp_ext);
    fs::write(&temp, text)?;
    fs::rename(temp, path)?;
    Ok(())
}

pub(super) fn selection(
    settings: &Map<String, Value>,
    credentials: &DocumentMut,
    credentials_existed: bool,
) -> DevinSelection {
    let agent_env = settings.get(AGENT_ENV_KEY).and_then(Value::as_object);
    let mut agent_env_urls = BTreeMap::new();
    let mut agent_env_existed = BTreeMap::new();
    for agent in BUNDLED_AGENTS {
        let entry = agent_env
            .and_then(|map| map.get(agent))
            .and_then(Value::as_object);
        agent_env_existed.insert(agent.into(), entry.is_some());
        agent_env_urls.insert(
            agent.into(),
            entry.and_then(|map| map.get(API_SERVER_URL_ENV)).cloned(),
        );
    }
    let credentials_api_server_url = credentials
        .get(CREDENTIALS_URL_KEY)
        .and_then(|item| item.as_str())
        .map(str::to_owned);
    let has_api_key = credentials
        .get(CREDENTIALS_API_KEY)
        .and_then(|item| item.as_str())
        .is_some_and(|key| !key.trim().is_empty());

    DevinSelection {
        had_agent_env: settings.contains_key(AGENT_ENV_KEY),
        agent_env_urls,
        agent_env_existed,
        credentials_api_server_url,
        credentials_api_key_written: !has_api_key,
        credentials_existed,
    }
}

pub(super) fn selects_keybridge(settings: &Map<String, Value>, credentials: &DocumentMut) -> bool {
    let settings_points_local = settings
        .get(AGENT_ENV_KEY)
        .and_then(Value::as_object)
        .and_then(|map| map.get("devin-cli"))
        .and_then(Value::as_object)
        .and_then(|env| env.get(API_SERVER_URL_ENV))
        .and_then(Value::as_str)
        .is_some_and(is_keybridge_loopback_url);
    let creds_points_local = credentials
        .get(CREDENTIALS_URL_KEY)
        .and_then(|item| item.as_str())
        .is_some_and(is_keybridge_loopback_url);
    settings_points_local || creds_points_local
}

fn is_keybridge_loopback_url(url: &str) -> bool {
    url.starts_with("http://127.0.0.1:")
}

pub(super) fn matches(
    settings: &Map<String, Value>,
    credentials: &DocumentMut,
    endpoint_url: &str,
) -> bool {
    let Some(agent_env) = settings.get(AGENT_ENV_KEY).and_then(Value::as_object) else {
        return false;
    };
    let all_agents_match = BUNDLED_AGENTS.iter().all(|agent| {
        agent_env
            .get(*agent)
            .and_then(Value::as_object)
            .and_then(|env| env.get(API_SERVER_URL_ENV))
            .and_then(Value::as_str)
            == Some(endpoint_url)
    });
    let creds_url_match = credentials
        .get(CREDENTIALS_URL_KEY)
        .and_then(|item| item.as_str())
        == Some(endpoint_url);
    let has_api_key = credentials
        .get(CREDENTIALS_API_KEY)
        .and_then(|item| item.as_str())
        .is_some_and(|key| !key.trim().is_empty());
    all_agents_match && creds_url_match && has_api_key
}

pub(super) fn connect(
    settings: &mut Map<String, Value>,
    credentials: &mut DocumentMut,
    endpoint_url: &str,
    fallback_api_key: &str,
) -> Result<()> {
    if !settings.contains_key(AGENT_ENV_KEY) {
        settings.insert(AGENT_ENV_KEY.into(), Value::Object(Map::new()));
    }
    let agent_env = settings
        .get_mut(AGENT_ENV_KEY)
        .and_then(Value::as_object_mut)
        .ok_or_else(|| {
            Error::Config("Devin settings.json devin.acp.agentEnv must be an object".into())
        })?;
    for agent in BUNDLED_AGENTS {
        if !agent_env.contains_key(agent) {
            agent_env.insert(agent.into(), Value::Object(Map::new()));
        }
        let env = agent_env
            .get_mut(agent)
            .and_then(Value::as_object_mut)
            .ok_or_else(|| {
                Error::Config(format!(
                    "Devin settings.json devin.acp.agentEnv.{agent} must be an object"
                ))
            })?;
        env.insert(
            API_SERVER_URL_ENV.into(),
            Value::String(endpoint_url.to_owned()),
        );
    }

    credentials[CREDENTIALS_URL_KEY] = toml_value(endpoint_url);
    let has_api_key = credentials
        .get(CREDENTIALS_API_KEY)
        .and_then(|item| item.as_str())
        .is_some_and(|key| !key.trim().is_empty());
    if !has_api_key {
        let key = if fallback_api_key.trim().is_empty() {
            "kb-devin-local"
        } else {
            fallback_api_key
        };
        credentials[CREDENTIALS_API_KEY] = toml_value(key);
    }
    Ok(())
}

pub(super) fn disconnect(
    settings: &mut Map<String, Value>,
    credentials: &mut DocumentMut,
    previous: &DevinSelection,
) {
    if let Some(agent_env) = settings
        .get_mut(AGENT_ENV_KEY)
        .and_then(Value::as_object_mut)
    {
        for agent in BUNDLED_AGENTS {
            let previous_url = previous.agent_env_urls.get(agent).cloned().flatten();
            let existed = previous
                .agent_env_existed
                .get(agent)
                .copied()
                .unwrap_or(false);
            if let Some(env) = agent_env.get_mut(agent).and_then(Value::as_object_mut) {
                match previous_url {
                    Some(value) => {
                        env.insert(API_SERVER_URL_ENV.into(), value);
                    }
                    None => {
                        env.remove(API_SERVER_URL_ENV);
                    }
                }
                if !existed && env.is_empty() {
                    agent_env.remove(agent);
                }
            }
        }
        if !previous.had_agent_env && agent_env.is_empty() {
            settings.remove(AGENT_ENV_KEY);
        }
    }

    match &previous.credentials_api_server_url {
        Some(url) => {
            credentials[CREDENTIALS_URL_KEY] = toml_value(url.as_str());
        }
        None => {
            credentials.remove(CREDENTIALS_URL_KEY);
        }
    }
    if previous.credentials_api_key_written {
        credentials.remove(CREDENTIALS_API_KEY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn connect_and_disconnect_preserves_existing_settings_and_credentials() {
        let mut settings: Map<String, Value> = serde_json::from_value(json!({
            "devin.acp.preferredAgent": "devin-cli",
            "devin.acp.agentEnv": {
                "devin-cli": { "CUSTOM_VAR": "keep-me" }
            }
        }))
        .unwrap();
        let original_settings = settings.clone();
        let mut credentials: DocumentMut =
            "windsurf_api_key = \"real-secret\"\ndevin_webapp_host = \"app.devin.ai\"\n"
                .parse()
                .unwrap();
        let original_creds = credentials.to_string();

        let prev = selection(&settings, &credentials, true);
        connect(
            &mut settings,
            &mut credentials,
            "http://127.0.0.1:4321",
            "kb-fallback",
        )
        .unwrap();

        assert!(matches(&settings, &credentials, "http://127.0.0.1:4321"));
        assert_eq!(
            settings["devin.acp.agentEnv"]["devin-cli"]["CUSTOM_VAR"],
            json!("keep-me")
        );
        assert_eq!(
            credentials.get("windsurf_api_key").unwrap().as_str(),
            Some("real-secret")
        );

        disconnect(&mut settings, &mut credentials, &prev);
        assert_eq!(settings, original_settings);
        assert_eq!(credentials.to_string(), original_creds);
    }

    #[test]
    fn disconnect_removes_agent_env_when_absent_originally() {
        let mut settings: Map<String, Value> = serde_json::from_value(json!({
            "devin.autoContinue": 0
        }))
        .unwrap();
        let mut credentials = DocumentMut::new();
        let prev = selection(&settings, &credentials, false);

        connect(
            &mut settings,
            &mut credentials,
            "http://127.0.0.1:5000",
            "kb-key",
        )
        .unwrap();
        assert!(matches(&settings, &credentials, "http://127.0.0.1:5000"));

        disconnect(&mut settings, &mut credentials, &prev);
        assert!(!settings.contains_key(AGENT_ENV_KEY));
        assert!(credentials.get(CREDENTIALS_URL_KEY).is_none());
        assert!(credentials.get(CREDENTIALS_API_KEY).is_none());
    }
}
