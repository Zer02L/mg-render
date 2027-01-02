//! Typed CLI `--set key=value` overrides exposed to Luau as read-only `vars` table
//! and `var(key, default)` helper — separate from WGSL `postprod --params`.

use anyhow::{Result, bail};
use mlua::{Lua, Table, Value};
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

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct VarSchemaEntry {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<SceneVar>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

pub type VarsSchema = BTreeMap<String, VarSchemaEntry>;

fn lua_value_to_scene_var(key: &str, v: Value) -> Result<SceneVar> {
    match v {
        Value::Boolean(b) => Ok(SceneVar::Bool(b)),
        Value::Integer(i) => Ok(SceneVar::Number(i as f64)),
        Value::Number(n) if n.is_finite() => Ok(SceneVar::Number(n)),
        Value::String(s) => {
            let text = s.to_str()?.to_string();
            if text.len() > MAX_VAR_VALUE_BYTES {
                bail!("vars_schema.{key}.default exceeds {MAX_VAR_VALUE_BYTES} bytes");
            }
            Ok(SceneVar::String(text))
        }
        other => bail!(
            "vars_schema.{key}.default has unsupported type {:?}",
            other.type_name()
        ),
    }
}

fn check_var_against_entry(key: &str, entry: &VarSchemaEntry, val: &SceneVar) -> Result<()> {
    match (entry.kind, val) {
        ("number", SceneVar::Number(n)) => {
            if !n.is_finite() {
                bail!("var `{key}` must be a finite number (fix: pass `--set {key}=<number>`)");
            }
            if let Some(mn) = entry.min
                && *n < mn
            {
                bail!(
                    "var `{key}`={n} is below min {mn} (fix: pass `--set {key}>={mn}` or update `vars_schema.{key}.min`)"
                );
            }
            if let Some(mx) = entry.max
                && *n > mx
            {
                bail!(
                    "var `{key}`={n} exceeds max {mx} (fix: pass `--set {key}<={mx}` or update `vars_schema.{key}.max`)"
                );
            }
        }
        ("color", SceneVar::Number(n)) => {
            if !n.is_finite() || *n < 0.0 || *n > 0xFFFF_FFFFu32 as f64 {
                bail!(
                    "var `{key}` must be a hex color like 0xRRGGBB (fix: pass `--set {key}=0xff5500`)"
                );
            }
        }
        ("bool", SceneVar::Bool(_)) => {}
        ("string", SceneVar::String(s)) => {
            if !entry.choices.is_empty() && !entry.choices.iter().any(|c| c == s) {
                bail!(
                    "var `{key}`={s:?} is not in allowed choices {:?} (fix: choose one of {})",
                    entry.choices,
                    entry.choices.join(", ")
                );
            }
        }
        (expected, actual) => {
            bail!(
                "var `{key}` expected type `{expected}`, got `{}` (fix: pass a valid {expected} via `--set {key}=...`)",
                match actual {
                    SceneVar::Bool(_) => "bool",
                    SceneVar::Number(_) => "number",
                    SceneVar::String(_) => "string",
                }
            );
        }
    }
    Ok(())
}

/// Parse optional `vars_schema = { key = { type = ..., default = ..., min = ..., max = ..., choices = {...}, description = ... } }`.
pub fn parse_vars_schema(root: &Table, scene_name: &str) -> Result<VarsSchema> {
    let Some(tbl) = root.get::<Option<Table>>("vars_schema")? else {
        return Ok(BTreeMap::new());
    };
    let mut out = BTreeMap::new();
    for pair in tbl.pairs::<String, Table>() {
        let (key, spec) = pair?;
        if !is_valid_key(&key) {
            bail!("{scene_name}: invalid vars_schema key {key:?}; expected identifier");
        }
        if out.len() >= MAX_SCENE_VARS {
            bail!("{scene_name}: vars_schema exceeds {MAX_SCENE_VARS} entries");
        }
        let kind_raw: String = spec
            .get::<Option<String>>("type")?
            .unwrap_or_else(|| "string".to_string());
        let kind: &'static str = match kind_raw.trim().to_ascii_lowercase().as_str() {
            "number" | "float" | "int" => "number",
            "string" | "str" | "enum" => "string",
            "bool" | "boolean" => "bool",
            "color" | "hex" => "color",
            other => bail!(
                "{scene_name}: vars_schema.{key}.type {other:?} is invalid (expected number, string, bool, or color)"
            ),
        };
        let min = spec.get::<Option<f64>>("min")?;
        let max = spec.get::<Option<f64>>("max")?;
        if let (Some(mn), Some(mx)) = (min, max)
            && (!mn.is_finite() || !mx.is_finite() || mn > mx)
        {
            bail!("{scene_name}: vars_schema.{key} must satisfy finite min <= max");
        }
        let mut choices = Vec::new();
        if let Some(ch_tbl) = spec.get::<Option<Table>>("choices")? {
            for item in ch_tbl.sequence_values::<String>() {
                choices.push(item?);
            }
        }
        let description = spec.get::<Option<String>>("description")?;
        let default = match spec.get::<Value>("default")? {
            Value::Nil => None,
            other => Some(lua_value_to_scene_var(&key, other)?),
        };
        let entry = VarSchemaEntry {
            kind,
            default,
            min,
            max,
            choices,
            description,
        };
        if let Some(ref def) = entry.default {
            check_var_against_entry(&key, &entry, def)?;
        }
        out.insert(key, entry);
    }
    Ok(out)
}

/// Validate overrides against `vars_schema` and return effective vars (defaults + overrides)
/// plus unknown-key warnings (non-fatal so `--batch` metadata columns like `name` keep working).
pub fn resolve_and_validate_vars(
    schema: &VarsSchema,
    overrides: &SceneVars,
) -> Result<(SceneVars, Vec<String>)> {
    if schema.is_empty() {
        return Ok((overrides.clone(), Vec::new()));
    }
    let mut effective = SceneVars::new();
    for (k, entry) in schema {
        if let Some(ref def) = entry.default {
            effective.insert(k.clone(), def.clone());
        }
    }
    let mut unknown = Vec::new();
    for (k, v) in overrides {
        match schema.get(k) {
            Some(entry) => {
                check_var_against_entry(k, entry, v)?;
            }
            None => {
                unknown.push(k.clone());
            }
        }
        effective.insert(k.clone(), v.clone());
    }
    Ok((effective, unknown))
}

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

/// Merge a JSON object row (from `--batch`) on top of base CLI `--set` variables.
pub fn merge_scene_vars_json(
    base: &SceneVars,
    row: &serde_json::Map<String, serde_json::Value>,
) -> Result<SceneVars> {
    let mut out = base.clone();
    for (key, val) in row {
        if !is_valid_key(key) {
            bail!(
                "invalid batch variable key {key:?}; expected identifier [A-Za-z_][A-Za-z0-9_]* (<=64 chars)"
            );
        }
        if !out.contains_key(key) && out.len() >= MAX_SCENE_VARS {
            bail!("too many scene variables in batch row (max {MAX_SCENE_VARS})");
        }
        let sv = match val {
            serde_json::Value::Bool(b) => SceneVar::Bool(*b),
            serde_json::Value::Number(n) => {
                let f = n
                    .as_f64()
                    .ok_or_else(|| anyhow::anyhow!("batch var {key:?} is not a finite number"))?;
                if !f.is_finite() {
                    bail!("batch var {key:?} must be finite");
                }
                SceneVar::Number(f)
            }
            serde_json::Value::String(s) => {
                if s.len() > MAX_VAR_VALUE_BYTES {
                    bail!("batch var {key:?} exceeds {MAX_VAR_VALUE_BYTES} bytes");
                }
                SceneVar::String(s.clone())
            }
            other => bail!(
                "unsupported JSON type for batch var {key:?}: {other} (expected bool, number, or string)"
            ),
        };
        out.insert(key.clone(), sv);
    }
    Ok(out)
}

/// Render a `SceneVar` as a safe short text token for `--out` template substitution.
pub fn scene_var_token(var: &SceneVar) -> String {
    match var {
        SceneVar::Bool(b) => b.to_string(),
        SceneVar::Number(n) => {
            if n.fract() == 0.0 && n.abs() < 1e15 {
                format!("{:.0}", n)
            } else {
                format!("{n}")
            }
        }
        SceneVar::String(s) => s.clone(),
    }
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

    #[test]
    fn vars_schema_applies_defaults_and_validates_overrides() {
        let lua = Lua::new();
        let root: Table = lua
            .load(
                r#"return {
                    vars_schema = {
                        speed = { type = "number", default = 1.0, min = 0.25, max = 4.0 },
                        theme = { type = "string", default = "dark", choices = { "dark", "light" } },
                        accent = { type = "color", default = 0xff5500 },
                    }
                }"#,
            )
            .eval()
            .unwrap();
        let schema = parse_vars_schema(&root, "test.luau").unwrap();
        assert_eq!(schema.len(), 3);

        let ov = parse_scene_vars(&["speed=2.5".into(), "name=en".into()]).unwrap();
        let (eff, unknown) = resolve_and_validate_vars(&schema, &ov).unwrap();
        assert_eq!(eff["speed"], SceneVar::Number(2.5));
        assert_eq!(eff["theme"], SceneVar::String("dark".into()));
        assert_eq!(eff["accent"], SceneVar::Number(0xff5500 as f64));
        assert_eq!(unknown, vec!["name".to_string()]);

        let bad_range = parse_scene_vars(&["speed=9".into()]).unwrap();
        assert!(resolve_and_validate_vars(&schema, &bad_range).is_err());

        let bad_choice = parse_scene_vars(&["theme=neon".into()]).unwrap();
        assert!(resolve_and_validate_vars(&schema, &bad_choice).is_err());

        let bad_type = parse_scene_vars(&["speed=fast".into()]).unwrap();
        assert!(resolve_and_validate_vars(&schema, &bad_type).is_err());
    }
}
