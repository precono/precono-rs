//! Project configuration (`.precono/config.json`) shared by the CLI runner,
//! MCP workspace tools and the GitHub Action.

use crate::runner::is_known_preset;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

pub const DEFAULT_CONFIG_RELATIVE: &str = ".precono/config.json";
pub const DEFAULT_BASELINE_RELATIVE: &str = ".precono/baseline.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterConfig {
    pub format: String,
    pub items: Option<String>,
    pub fields: BTreeMap<String, String>,
    pub pattern: Option<String>,
    pub source: Option<String>,
    pub code_prefix: Option<String>,
    pub default_severity: Option<String>,
    pub stream: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckConfig {
    pub name: String,
    pub preset: String,
    pub command: Vec<String>,
    pub cwd: Option<String>,
    pub description: Option<String>,
    pub adapter: Option<AdapterConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectConfig {
    pub config_version: u64,
    pub baseline: Option<String>,
    pub checks: BTreeMap<String, CheckConfig>,
    pub root_dir: PathBuf,
    pub config_path: PathBuf,
}

fn string_field(object: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::String(text)) if !text.is_empty() => Ok(Some(text.clone())),
        Some(Value::String(_)) => Err(format!("`{key}` must not be empty")),
        Some(_) => Err(format!("`{key}` must be a string")),
    }
}

fn validate_relative_path(value: &str, what: &str) -> Result<(), String> {
    let path = Path::new(value);
    if path.is_absolute() {
        return Err(format!(
            "{what} must be a relative path within the project root"
        ));
    }
    for component in path.components() {
        match component {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("{what} must not escape the project root"));
            }
            Component::CurDir | Component::Normal(_) => {}
        }
    }
    Ok(())
}

fn parse_adapter_config(check_name: &str, value: &Value) -> Result<AdapterConfig, String> {
    let Some(object) = value.as_object() else {
        return Err(format!(
            "check `{check_name}` field `adapter` must be an object"
        ));
    };
    for key in object.keys() {
        if ![
            "format",
            "items",
            "fields",
            "pattern",
            "source",
            "code_prefix",
            "default_severity",
            "stream",
        ]
        .contains(&key.as_str())
        {
            return Err(format!(
                "check `{check_name}` adapter has unknown field `{key}`"
            ));
        }
    }
    let format = string_field(object, "format")?.ok_or_else(|| {
        format!("check `{check_name}` adapter is missing required field `format`")
    })?;
    if !["json", "jsonl", "regex"].contains(&format.as_str()) {
        return Err(format!(
            "check `{check_name}` adapter format `{format}` must be json, jsonl or regex"
        ));
    }
    let items = string_field(object, "items")?;
    let pattern = string_field(object, "pattern")?;
    if format == "regex" && pattern.is_none() {
        return Err(format!(
            "check `{check_name}` regex adapter requires a `pattern`"
        ));
    }
    if format != "regex" && pattern.is_some() {
        return Err(format!(
            "check `{check_name}` adapter `pattern` is only valid for format `regex`"
        ));
    }
    if let Some(pattern) = &pattern {
        regex::Regex::new(pattern)
            .map_err(|error| format!("check `{check_name}` adapter pattern is invalid: {error}"))?;
    }
    let source = string_field(object, "source")?;
    if let Some(source) = &source {
        if !valid_source(source) {
            return Err(format!(
                "check `{check_name}` adapter source `{source}` must match ^[a-z][a-z0-9_]*$"
            ));
        }
    }
    let code_prefix = string_field(object, "code_prefix")?;
    if let Some(prefix) = &code_prefix {
        if !valid_prefix(prefix) {
            return Err(format!(
                "check `{check_name}` adapter code_prefix `{prefix}` must match ^[A-Z][A-Z0-9_]*$"
            ));
        }
    }
    let default_severity = string_field(object, "default_severity")?;
    if let Some(severity) = &default_severity {
        if !["error", "warning", "info", "hint"].contains(&severity.as_str()) {
            return Err(format!(
                "check `{check_name}` adapter default_severity must be error, warning, info or hint"
            ));
        }
    }
    let stream = string_field(object, "stream")?;
    if let Some(stream) = &stream {
        if !["stdout", "stderr"].contains(&stream.as_str()) {
            return Err(format!(
                "check `{check_name}` adapter stream must be stdout or stderr"
            ));
        }
    }
    let mut fields = BTreeMap::new();
    if let Some(fields_value) = object.get("fields") {
        let Some(fields_object) = fields_value.as_object() else {
            return Err(format!(
                "check `{check_name}` adapter `fields` must be an object"
            ));
        };
        for (field, path) in fields_object {
            if ![
                "code",
                "message",
                "severity",
                "file",
                "line",
                "column",
                "end_line",
                "end_column",
                "notes",
            ]
            .contains(&field.as_str())
            {
                return Err(format!(
                    "check `{check_name}` adapter has unknown field mapping `{field}`"
                ));
            }
            let Some(path) = path.as_str().filter(|value| !value.is_empty()) else {
                return Err(format!(
                    "check `{check_name}` adapter field mapping `{field}` must be a non-empty string"
                ));
            };
            fields.insert(field.clone(), path.to_string());
        }
    }
    Ok(AdapterConfig {
        format,
        items,
        fields,
        pattern,
        source,
        code_prefix,
        default_severity,
        stream,
    })
}

fn valid_source(value: &str) -> bool {
    let mut characters = value.chars();
    matches!(characters.next(), Some(first) if first.is_ascii_lowercase())
        && characters.all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_'
        })
}

fn valid_prefix(value: &str) -> bool {
    let mut characters = value.chars();
    matches!(characters.next(), Some(first) if first.is_ascii_uppercase())
        && characters.all(|character| {
            character.is_ascii_uppercase() || character.is_ascii_digit() || character == '_'
        })
}

impl ProjectConfig {
    pub fn from_value(
        value: &Value,
        root_dir: PathBuf,
        config_path: PathBuf,
    ) -> Result<Self, String> {
        let Some(object) = value.as_object() else {
            return Err("project config must be a JSON object".to_string());
        };
        for key in object.keys() {
            if !["config_version", "baseline", "checks"].contains(&key.as_str()) {
                return Err(format!("unknown project config field `{key}`"));
            }
        }
        let config_version = match object.get("config_version") {
            None => 1,
            Some(Value::Number(number)) => number
                .as_u64()
                .ok_or_else(|| "`config_version` must be an integer".to_string())?,
            Some(_) => return Err("`config_version` must be an integer".to_string()),
        };
        if config_version != 1 {
            return Err(format!(
                "unsupported config_version {config_version}; expected 1"
            ));
        }
        let baseline = string_field(object, "baseline")?;
        if let Some(path) = &baseline {
            validate_relative_path(path, "`baseline`")?;
        }
        let Some(checks_value) = object.get("checks") else {
            return Err("missing required field `checks`".to_string());
        };
        let Some(checks_object) = checks_value.as_object() else {
            return Err("`checks` must be an object".to_string());
        };
        let mut checks = BTreeMap::new();
        for (name, check_value) in checks_object {
            validate_check_name(name)?;
            let Some(check_object) = check_value.as_object() else {
                return Err(format!("check `{name}` must be an object"));
            };
            for key in check_object.keys() {
                if !["preset", "command", "cwd", "description", "adapter"].contains(&key.as_str()) {
                    return Err(format!("check `{name}` has unknown field `{key}`"));
                }
            }
            let preset = string_field(check_object, "preset")?
                .ok_or_else(|| format!("check `{name}` is missing required field `preset`"))?;
            let adapter = if preset == "custom" {
                let Some(value) = check_object.get("adapter") else {
                    return Err(format!(
                        "check `{name}` uses preset `custom` and requires an `adapter` object"
                    ));
                };
                Some(parse_adapter_config(name, value)?)
            } else {
                if check_object.contains_key("adapter") {
                    return Err(format!(
                        "check `{name}` may only declare `adapter` with preset `custom`"
                    ));
                }
                if !is_known_preset(&preset) {
                    return Err(format!(
                        "check `{name}` uses unknown preset `{preset}`; expected one of: {} or custom",
                        crate::runner::PRESET_NAMES.join(", ")
                    ));
                }
                None
            };
            let command = match check_object.get("command") {
                Some(Value::Array(items)) if !items.is_empty() => {
                    let mut argv = Vec::with_capacity(items.len());
                    for item in items {
                        let Some(text) = item.as_str() else {
                            return Err(format!(
                                "check `{name}` field `command` must be an array of strings"
                            ));
                        };
                        if text.is_empty() {
                            return Err(format!(
                                "check `{name}` field `command` must not contain empty strings"
                            ));
                        }
                        argv.push(text.to_string());
                    }
                    argv
                }
                Some(_) => {
                    return Err(format!(
                        "check `{name}` field `command` must be a non-empty array of strings"
                    ))
                }
                None => {
                    return Err(format!(
                        "check `{name}` is missing required field `command`"
                    ))
                }
            };
            let cwd = string_field(check_object, "cwd")?;
            if let Some(path) = &cwd {
                validate_relative_path(path, &format!("check `{name}` field `cwd`"))?;
            }
            let description = string_field(check_object, "description")?;
            checks.insert(
                name.clone(),
                CheckConfig {
                    name: name.clone(),
                    preset,
                    command,
                    cwd,
                    description,
                    adapter,
                },
            );
        }
        Ok(Self {
            config_version,
            baseline,
            checks,
            root_dir,
            config_path,
        })
    }

    pub fn load(path: &Path, root_override: Option<&Path>) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let value: Value = serde_json::from_str(&text)
            .map_err(|error| format!("{}: invalid JSON: {error}", path.display()))?;
        let root_dir = match root_override {
            Some(root) => root.to_path_buf(),
            None => default_root_for(path),
        };
        let config_path = absolute_path(path);
        Self::from_value(&value, root_dir, config_path)
    }

    /// Find `.precono/config.json` by walking up from `start_dir`.
    pub fn find_from(start_dir: &Path) -> Option<PathBuf> {
        let start = absolute_path(start_dir);
        for directory in start.ancestors() {
            let candidate = directory.join(DEFAULT_CONFIG_RELATIVE);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    pub fn check(&self, name: &str) -> Result<&CheckConfig, String> {
        self.checks.get(name).ok_or_else(|| {
            let available: Vec<&str> = self.checks.keys().map(String::as_str).collect();
            if available.is_empty() {
                format!("no checks are configured in {}", self.config_path.display())
            } else {
                format!(
                    "unknown check `{name}`; configured checks: {}",
                    available.join(", ")
                )
            }
        })
    }

    pub fn check_names(&self) -> Vec<String> {
        self.checks.keys().cloned().collect()
    }

    /// Resolve a check's working directory, confined to the project root.
    pub fn resolve_cwd(&self, check: &CheckConfig) -> Result<PathBuf, String> {
        let root = crate::workspace::canonical_root(&self.root_dir)?;
        let relative = check.cwd.as_deref().unwrap_or(".");
        let candidate = root.join(relative);
        let canonical = std::fs::canonicalize(&candidate).map_err(|error| {
            format!(
                "check `{}` cwd `{relative}` is not accessible: {error}",
                check.name
            )
        })?;
        if !canonical.starts_with(&root) {
            return Err(format!(
                "check `{}` cwd `{relative}` escapes the project root",
                check.name
            ));
        }
        if !canonical.is_dir() {
            return Err(format!(
                "check `{}` cwd `{relative}` is not a directory",
                check.name
            ));
        }
        Ok(canonical)
    }

    /// Resolve the configured baseline path (or the default location) inside
    /// the project root.
    pub fn baseline_path(&self) -> PathBuf {
        let relative = self
            .baseline
            .clone()
            .unwrap_or_else(|| DEFAULT_BASELINE_RELATIVE.to_string());
        self.root_dir.join(relative)
    }
}

fn validate_check_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("check names must not be empty".to_string());
    }
    if !name
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || character == '-' || character == '_')
    {
        return Err(format!(
            "check name `{name}` may only contain ASCII letters, digits, `-` and `_`"
        ));
    }
    Ok(())
}

fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

fn default_root_for(config_path: &Path) -> PathBuf {
    let absolute = absolute_path(config_path);
    let parent = absolute.parent().unwrap_or_else(|| Path::new("."));
    if parent.file_name().is_some_and(|name| name == ".precono") {
        parent.parent().unwrap_or(parent).to_path_buf()
    } else {
        parent.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample(checks: Value) -> ProjectConfig {
        let value = json!({
            "config_version": 1,
            "checks": checks
        });
        ProjectConfig::from_value(
            &value,
            PathBuf::from("/tmp/project"),
            PathBuf::from("/tmp/project/.precono/config.json"),
        )
        .expect("valid config")
    }

    #[test]
    fn parses_checks_and_baseline() {
        let config = sample(json!({
            "lint": {
                "preset": "eslint",
                "command": ["eslint", "--format", "json", "."],
                "cwd": ".",
                "description": "Lint JavaScript"
            }
        }));
        let check = config.check("lint").unwrap();
        assert_eq!(check.preset, "eslint");
        assert_eq!(check.command[0], "eslint");
        assert_eq!(config.check_names(), vec!["lint"]);
    }

    #[test]
    fn rejects_bad_configs() {
        let value = json!({"checks": {"lint": {"preset": "unknown", "command": ["x"]}}});
        let error = ProjectConfig::from_value(
            &value,
            PathBuf::from("/tmp"),
            PathBuf::from("/tmp/.precono/config.json"),
        )
        .unwrap_err();
        assert!(error.contains("unknown preset"), "{error}");

        let value = json!({"checks": {"lint": {"preset": "sarif", "command": []}}});
        assert!(ProjectConfig::from_value(
            &value,
            PathBuf::from("/tmp"),
            PathBuf::from("/tmp/.precono/config.json")
        )
        .is_err());

        let value =
            json!({"checks": {"lint": {"preset": "sarif", "command": ["x"], "cwd": "../x"}}});
        assert!(ProjectConfig::from_value(
            &value,
            PathBuf::from("/tmp"),
            PathBuf::from("/tmp/.precono/config.json")
        )
        .is_err());

        let value = json!({"config_version": 2, "checks": {}});
        assert!(ProjectConfig::from_value(
            &value,
            PathBuf::from("/tmp"),
            PathBuf::from("/tmp/.precono/config.json")
        )
        .is_err());
    }
}
