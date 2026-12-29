//! Typed CLI `--set key=value` overrides exposed to Luau as read-only `vars` table
//! and `var(key, default)` helper — separate from WGSL `postprod --params`.

use anyhow::{Result, bail};
use mlua::{Lua, Value};
use serde::Serialize;
use std::collections::BTreeMap;

use crate::sha256::sha256_bytes;

pub const MAX_SCENE_VARS: usize = 64;
pub const MAX_VAR_VALUE_BYTES: usize = 256;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum SceneVar {
    Bool(bool),
    Number(f64),
    String(String),
}

impl SceneVar {
    fn to_lua(&self, lua: &Lua) -> mlua::Result<Value> {
        match self {
            Self::Bool(b) => Ok(Value::Boolean(*b)),
            Self::Number(n) => Ok(Value::Number(*n)),
            Self::String(s) => Ok(Value::String(lua.create_string(s)?)),
        }
    }

    fn canonical_repr(&self) -> String {
        match self {
            Self::Bool(b) => format!("b:{b}"),
            Self::Number(n) => format!("n:{n:?}"),
            Self::String(s) => format!("s:{s}"),
        }
    }
}

pub type SceneVars = BTreeMap<String, SceneVar>;

fn is_valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_') && key.len() <= 64
}

fn parse_var_value(raw: &str) -> Result<SceneVar> {
    if raw.len() > MAX_VAR_VALUE_BYTES {
        bail!(
            "--set value exceeds {MAX_VAR_VALUE_BYTES} bytes (got {})",
            raw.len()
        );
    }
    if raw == "true" {
        return Ok(SceneVar::Bool(true));
    }
    if raw == "false" {
        return Ok(SceneVar::Bool(false));
    }
    if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X"))
        && !hex.is_empty()
        && hex.len() <= 8
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        let v = u32::from_str_radix(hex, 16)?;
        return Ok(SceneVar::Number(v as f64));
    }
    if let Ok(n) = raw.parse::<f64>() {
        if !n.is_finite() {
            bail!("--set numeric value must be finite (got {raw:?})");
        }
        return Ok(SceneVar::Number(n));
    }
    Ok(SceneVar::String(raw.to_string()))
}

/// Parse repeatable CLI `--set key=value` flags into a sorted typed map.
pub fn parse_scene_vars(items: &[String]) -> Result<SceneVars> {
    let mut out = BTreeMap::new();
    for item in items {
        let Some((key, val)) = item.split_once('=') else {
            bail!("invalid --set argument {item:?}; expected `key=value`");
        };
        let key = key.trim();
        if !is_valid_key(key) {
            bail!(
                "invalid --set key {key:?}; expected identifier [A-Za-z_][A-Za-z0-9_]* (<=64 chars)"
            );
        }
        if !out.contains_key(key) && out.len() >= MAX_SCENE_VARS {
            bail!("too many --set variables (max {MAX_SCENE_VARS})");
        }
        out.insert(key.to_string(), parse_var_value(val)?);
    }
    Ok(out)
}

/// Deterministic SHA-256 over sorted `--set` overrides (empty string hash when unset).
pub fn vars_sha256(vars: &SceneVars) -> String {
    if vars.is_empty() {
        return "none".to_string();
    }
    let mut payload = String::new();
    for (k, v) in vars {
        payload.push_str(k);
        payload.push('=');
        payload.push_str(&v.canonical_repr());
        payload.push('\n');
    }
    sha256_bytes(payload.as_bytes())
}

/// Install read-only `vars` global table and `var(key, default)` lookup helper into a Luau VM.
pub fn register_scene_vars(lua: &Lua, vars: &SceneVars) -> Result<()> {
    let tbl = lua.create_table()?;
    for (k, v) in vars {
        tbl.set(k.as_str(), v.to_lua(lua)?)?;
    }
    tbl.set_readonly(true);
    let globals = lua.globals();
    globals.set("vars", tbl.clone())?;

    let var_fn = lua.create_function(move |_, (key, default): (String, Value)| {
        let val: Value = tbl.get(key.as_str())?;
        if val == Value::Nil {
            Ok(default)
        } else {
            Ok(val)
        }
    })?;
    globals.set("var", var_fn)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_typed_vars_and_hashes_deterministically() {
        let a = parse_scene_vars(&[
            "accent=0x00ffaa".into(),
            "speed=1.5".into(),
            "title=Hello".into(),
            "debug=true".into(),
        ])
        .unwrap();
        let b = parse_scene_vars(&[
            "debug=true".into(),
            "title=Hello".into(),
            "speed=1.5".into(),
            "accent=0x00ffaa".into(),
        ])
        .unwrap();
        assert_eq!(a["accent"], SceneVar::Number(0x00ffaa as f64));
        assert_eq!(a["speed"], SceneVar::Number(1.5));
        assert_eq!(a["title"], SceneVar::String("Hello".into()));
        assert_eq!(a["debug"], SceneVar::Bool(true));
        assert_eq!(vars_sha256(&a), vars_sha256(&b));
    }

    #[test]
    fn rejects_invalid_keys_and_non_finite_numbers() {
        assert!(parse_scene_vars(&["bad".into()]).is_err());
        assert!(parse_scene_vars(&["1bad=2".into()]).is_err());
        assert!(parse_scene_vars(&["x=NaN".into()]).is_err());
        assert!(parse_scene_vars(&["x=inf".into()]).is_err());
    }
}
