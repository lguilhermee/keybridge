//! Edits only Keybridge-owned `gateway` and `models` keys in Antigravity's
//! `~/.gemini/config/config.json`, preserving plugins (`/swarm`), sidecars,
//! skills, MCP settings, and user settings untouched.
use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::{json, Map, Value};

use crate::{api::byok::PublicModel, store::AntigravitySelection, Error, Result};

use super::catalog;

const GATEWAY_KEY: &str = "gateway";
const MODELS_KEY: &str = "models";

/// Antigravity's user config file (`~/.gemini/config/config.json`), read by
/// `admincontrols.loadUserConfigSettings` and preserved by `config.MergeUserConfigUpdate`.
pub(super) fn path() -> Result<PathBuf> {
    let config_dir = std::env::var_os("GEMINI_CONFIG_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".gemini").join("config")))
        .ok_or_else(|| Error::Config("cannot resolve user home directory".into()))?;
    Ok(config_dir.join("config.json"))
}

pub(super) fn load(path: &Path) -> Result<Map<String, Value>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => return Err(error.into()),
    };
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    json5::from_str::<Map<String, Value>>(&text)
        .map_err(|error| Error::Config(format!("parse Antigravity config.json: {error}")))
}

pub(super) fn save(path: &Path, config: &Map<String, Value>) -> Result<()> {
    let text = format!("{}\n", serde_json::to_string_pretty(config)?);
    if fs::read_to_string(path).is_ok_and(|current| current == text) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension("json.keybridge-tmp");
    fs::write(&temp, text)?;
    fs::rename(temp, path)?;
    Ok(())
}

pub(super) fn selection(config: &Map<String, Value>) -> AntigravitySelection {
    AntigravitySelection {
        gateway: config.get(GATEWAY_KEY).cloned(),
        models: config.get(MODELS_KEY).cloned(),
    }
}

pub(super) fn selects_keybridge(config: &Map<String, Value>) -> bool {
    let Some(gateway) = config.get(GATEWAY_KEY).and_then(Value::as_object) else {
        return false;
    };
    gateway.get("enabled").and_then(Value::as_bool) == Some(true)
        && gateway
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(|url| url.starts_with("http://127.0.0.1:") && url.ends_with("/byok/v1"))
}

pub(super) fn selected_model(config: &Map<String, Value>) -> Option<String> {
    config
        .get(MODELS_KEY)
        .and_then(Value::as_object)
        .and_then(|models| models.get("defaultModelId"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn gateway_value(base_url: &str, api_key: &str) -> Value {
    json!({
        "enabled": true,
        "url": base_url,
        "wireProtocol": "openai",
        "apiKey": api_key,
        "routeWebFetch": true,
    })
}

pub(super) fn matches(
    config: &Map<String, Value>,
    base_url: &str,
    api_key: &str,
    models: &[PublicModel],
    selected_models: &[String],
) -> bool {
    let existing_default = if selects_keybridge(config) {
        selected_model(config)
    } else {
        None
    };
    let rendered = catalog::render(models, selected_models, existing_default.as_deref());
    config.get(GATEWAY_KEY) == Some(&gateway_value(base_url, api_key))
        && config.get(MODELS_KEY) == Some(&rendered.models_value)
}

pub(super) fn connect(
    config: &mut Map<String, Value>,
    base_url: &str,
    api_key: &str,
    models: &[PublicModel],
    selected_models: &[String],
) -> Result<()> {
    if models.is_empty() {
        return Err(Error::Config(
            "Antigravity needs at least one configured model".into(),
        ));
    }
    let existing_default = if selects_keybridge(config) {
        selected_model(config)
    } else {
        None
    };
    let rendered = catalog::render(models, selected_models, existing_default.as_deref());
    config.insert(GATEWAY_KEY.into(), gateway_value(base_url, api_key));
    config.insert(MODELS_KEY.into(), rendered.models_value);
    Ok(())
}

pub(super) fn disconnect(config: &mut Map<String, Value>, previous: &AntigravitySelection) {
    match &previous.gateway {
        Some(value) => {
            config.insert(GATEWAY_KEY.into(), value.clone());
        }
        None => {
            config.remove(GATEWAY_KEY);
        }
    }
    match &previous.models {
        Some(value) => {
            config.insert(MODELS_KEY.into(), value.clone());
        }
        None => {
            config.remove(MODELS_KEY);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ModelOptions;

    fn sample_models() -> Vec<PublicModel> {
        vec![
            PublicModel {
                public_id: "work/opus-5.5".into(),
                internal_id: "h1".into(),
                provider_name: "Claude".into(),
                display_name: "Opus 5.5".into(),
                context_window: Some(1_000_000),
                max_output_tokens: Some(128_000),
                images: true,
                options: ModelOptions::manual(),
            },
            PublicModel {
                public_id: "work/flash".into(),
                internal_id: "h2".into(),
                provider_name: "Google".into(),
                display_name: "Gemini Flash".into(),
                context_window: Some(1_048_576),
                max_output_tokens: Some(65_536),
                images: true,
                options: ModelOptions::manual(),
            },
        ]
    }

    #[test]
    fn connect_and_disconnect_preserves_swarm_plugins_and_user_settings() {
        let mut config: Map<String, Value> = serde_json::from_value(json!({
            "plugins": { "swarm": { "enabled": true } },
            "sidecars": { "swarm/swarm_board": { "schemaVersion": 1 } },
            "userSettings": { "remoteControlHostname": "box" }
        }))
        .unwrap();
        let original = config.clone();
        let previous = selection(&config);
        let models = sample_models();

        connect(
            &mut config,
            "http://127.0.0.1:4321/byok/v1",
            "kb-key",
            &models,
            &[],
        )
        .unwrap();
        assert!(selects_keybridge(&config));
        assert!(matches(
            &config,
            "http://127.0.0.1:4321/byok/v1",
            "kb-key",
            &models,
            &[]
        ));
        assert_eq!(config["plugins"], original["plugins"]);
        assert_eq!(config["sidecars"], original["sidecars"]);
        assert_eq!(config["userSettings"], original["userSettings"]);
        assert_eq!(config["gateway"]["wireProtocol"], "openai");
        assert_eq!(config["gateway"]["routeWebFetch"], true);
        assert_eq!(
            selected_model(&config).as_deref(),
            Some("work/opus-5.5@medium")
        );

        disconnect(&mut config, &previous);
        assert_eq!(config, original);
    }
}
