//! Standalone sandboxed Luau overlay runner for `postprod --overlay script.luau`.

use anyhow::{Context, Result, bail};
use mlua::{Function, Lua, RegistryKey, Table, Value};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::assets::AssetRegistry;
use crate::overlay::{
    OverlayAssets, layout::render_overlay_doc, luau::LuaUi, luau::register_overlay_helpers,
};

use super::errors::format_luau_error;
use super::include::register_include;
use super::stdlib::register_globals;
use super::{GuardState, LUAU_MEMORY_LIMIT_BYTES};

/// Standalone sandboxed Luau overlay runner for `postprod --overlay script.luau`.
pub struct OverlayScriptRuntime {
    lua: Lua,
    guard: Arc<GuardState>,
    registry: Arc<AssetRegistry>,
    assets: RefCell<OverlayAssets>,
    overlay_key: RegistryKey,
    beat_key: RegistryKey,
    source: String,
    path: String,
}

impl OverlayScriptRuntime {
    pub fn load_file(path: &Path) -> Result<Self> {
        let source = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read overlay script {}", path.display()))?;
        let root = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        };
        let registry = Arc::new(AssetRegistry::new(root, None));
        let lua = Lua::new();
        register_globals(&lua)?;
        register_overlay_helpers(&lua)?;
        register_include(&lua, Arc::clone(&registry))?;
        lua.sandbox(true).context("failed to enable Luau sandbox")?;
        lua.set_memory_limit(LUAU_MEMORY_LIMIT_BYTES)?;
        let guard = Arc::new(GuardState::new());
        {
            let g = Arc::clone(&guard);
            lua.set_interrupt(move |_| g.check());
        }
        guard.arm();

        let name = path.display().to_string();
        let val: Value = lua
            .load(&source)
            .set_name(&name)
            .eval()
            .map_err(|e| format_luau_error(&name, &source, e))?;
        let overlay_fn: Function = match val {
            Value::Function(f) => f,
            Value::Table(t) => t.get("overlay").with_context(|| {
                format!("{name}: overlay script table must contain function `overlay`")
            })?,
            _ => bail!(
                "{name}: overlay script must return `function(ui, beat)` or `{{ overlay = function(ui, beat) }}`"
            ),
        };
        let overlay_key = lua.create_registry_value(overlay_fn)?;
        let beat_key = lua.create_registry_value(lua.create_table()?)?;
        Ok(Self {
            lua,
            guard,
            registry,
            assets: RefCell::new(OverlayAssets::default()),
            overlay_key,
            beat_key,
            source,
            path: name,
        })
    }

    pub fn render_frame(
        &self,
        frame: usize,
        frame_count: usize,
        fps: f64,
        width: u32,
        height: u32,
    ) -> Result<Option<tiny_skia::Pixmap>> {
        let u = if frame_count <= 1 {
            0.0
        } else {
            frame as f64 / (frame_count - 1) as f64
        };
        let beat: Table = self.lua.registry_value(&self.beat_key)?;
        beat.set("frame", frame)?;
        beat.set("shot", 1usize)?;
        beat.set("local_frame", frame)?;
        beat.set("length", frame_count)?;
        beat.set("fps", fps)?;
        beat.set("time", frame as f64 / fps.max(1e-6))?;
        beat.set("shot_time", frame as f64 / fps.max(1e-6))?;
        beat.set("u", u)?;
        beat.set("clean", false)?;

        let ui = LuaUi::new(width, height, None);
        let ui_ud = self.lua.create_userdata(ui.clone())?;
        self.guard.arm();
        let f: Function = self.lua.registry_value(&self.overlay_key)?;
        f.call::<()>((Value::UserData(ui_ud), beat))
            .map_err(|e| format_luau_error(&self.path, &self.source, e))?;
        let doc = ui.take_doc();
        if doc.is_empty() {
            return Ok(None);
        }
        let mut assets = self.assets.borrow_mut();
        Ok(Some(render_overlay_doc(
            &doc,
            width,
            height,
            frame as f64 / fps.max(1e-6),
            &mut assets,
            &self.registry,
        )?))
    }
}
