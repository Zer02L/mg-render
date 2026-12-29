//! Sandboxed `include(rel_path)` loader with cycle detection, depth cap, caching, and table freezing.

use anyhow::Result;
use mlua::{Lua, RegistryKey, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use crate::assets::AssetRegistry;

use super::errors::format_luau_error;

const MAX_INCLUDE_DEPTH: usize = 8;
const MAX_INCLUDE_FILE_BYTES: u64 = 1024 * 1024;

struct IncludeState {
    registry: Arc<AssetRegistry>,
    cache: HashMap<PathBuf, RegistryKey>,
    active_stack: Vec<PathBuf>,
}

struct IncludePopGuard {
    state: Rc<RefCell<IncludeState>>,
}

impl Drop for IncludePopGuard {
    fn drop(&mut self) {
        self.state.borrow_mut().active_stack.pop();
    }
}

fn freeze_value_tables(val: &Value, visited: &mut HashSet<usize>) -> mlua::Result<()> {
    if let Value::Table(tbl) = val {
        let ptr = tbl.to_pointer() as usize;
        if !visited.insert(ptr) {
            return Ok(());
        }
        for pair in tbl.pairs::<Value, Value>() {
            let (k, v) = pair?;
            freeze_value_tables(&k, visited)?;
            freeze_value_tables(&v, visited)?;
        }
        tbl.set_readonly(true);
    }
    Ok(())
}

pub(super) fn register_include(lua: &Lua, registry: Arc<AssetRegistry>) -> Result<()> {
    let state = Rc::new(RefCell::new(IncludeState {
        registry,
        cache: HashMap::new(),
        active_stack: Vec::new(),
    }));
    let include_fn = lua.create_function(move |lua, rel_path: String| {
        let canon = {
            let st = state.borrow();
            let canon = st
                .registry
                .resolve_sandboxed_luau_path(&rel_path)
                .map_err(|e| mlua::Error::runtime(e.to_string()))?;
            if st.active_stack.contains(&canon) {
                return Err(mlua::Error::runtime(format!(
                    "include: cyclic include detected for {rel_path:?}"
                )));
            }
            if let Some(key) = st.cache.get(&canon) {
                let val: Value = lua.registry_value(key)?;
                return Ok(val);
            }
            if st.active_stack.len() >= MAX_INCLUDE_DEPTH {
                return Err(mlua::Error::runtime(format!(
                    "include: depth limit exceeded (MAX_INCLUDE_DEPTH={MAX_INCLUDE_DEPTH})"
                )));
            }
            canon
        };

        let meta = std::fs::metadata(&canon)
            .map_err(|e| mlua::Error::runtime(format!("include {rel_path:?}: {e}")))?;
        if meta.len() > MAX_INCLUDE_FILE_BYTES {
            return Err(mlua::Error::runtime(format!(
                "include {rel_path:?}: file size ({} B) exceeds MAX_INCLUDE_FILE_BYTES ({MAX_INCLUDE_FILE_BYTES})",
                meta.len()
            )));
        }
        let src = std::fs::read_to_string(&canon)
            .map_err(|e| mlua::Error::runtime(format!("include {rel_path:?}: {e}")))?;
        state
            .borrow()
            .registry
            .record_dependency_bytes(&canon, src.as_bytes());

        state.borrow_mut().active_stack.push(canon.clone());
        let _pop = IncludePopGuard {
            state: Rc::clone(&state),
        };

        let val: Value = lua
            .load(&src)
            .set_name(&rel_path)
            .eval()
            .map_err(|e| mlua::Error::runtime(format_luau_error(&rel_path, &src, e).to_string()))?;
        let mut visited = HashSet::new();
        freeze_value_tables(&val, &mut visited)?;
        let key = lua.create_registry_value(val.clone())?;
        state.borrow_mut().cache.insert(canon, key);
        Ok(val)
    })?;
    lua.globals().set("include", include_fn)?;
    Ok(())
}
