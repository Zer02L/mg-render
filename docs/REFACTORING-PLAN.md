# План и реализация рефакторинга `mg-render`

Дата: 2026-12-29

## 1. Исходный диагноз

По состоянию на коммит `6265718` (~39.6k LoC в `src/`, ~2.8k LoC в `crates/mg-studio/src`, ~1.6k LoC в `crates/mg-studio/web/src`, ~6.2k LoC в `tests/pixel_regression`):

1. **6 двунаправленных циклов зависимостей между модулями `src/`:**
   - `assets <-> scene`
   - `audio_mix <-> commands`
   - `cli <-> gpu`
   - `cli <-> inspect`
   - `cli <-> postprod`
   - `commands <-> inspect`
   - Плюс нежелательные рёбра вверх: `cpu_raster -> gpu` (только ради `AdapterReport`), `gpu -> video` (только ради `VideoPixelFormat`), `lua_rt -> cli` (только ради `SCHEMA_VERSION`).
2. **Дублирование ключевой логики:**
   - Три одинаковых one-shot `FrameConsumer`: `OneShot` (`src/sdk.rs`), `SingleFrameSink` (`src/commands/postprod/helpers.rs`), `SingleCollector` (`crates/mg-studio/src/session.rs`).
   - Дублирование загрузки пресетов, валидации WGSL, сборки `PostPassSpec` и слияния `PostParams` между `commands/render/mod.rs::build_inline_post_config` и `commands/postprod/mod.rs::{load_pass_specs, load_params}`.
   - Дублирование заполнения `beat`-таблицы в `lua_rt/mod.rs::{render_overlay_for_frame, evaluate_frame}`.
   - Две одинаковые функции `round3` (`src/inspect/audit.rs`, `src/telemetry.rs`).
   - `mg-studio/src/session.rs` дублирует compositor из `commands/render/pipeline.rs` (при этом без поддержки `TransitionKind::Wgsl`), кодирование WAV (`encode_wav_pcm16`) и песочницу путей (`resolve_editable_path`).
3. **Крупные god-файлы и длинные функции:**
   - `src/gpu/renderer.rs` (1576 LoC; `encode_pass` 371, `new_with_ctx` 259)
   - `src/lua_rt/mod.rs` (1524 LoC; `validate` + `validate_all_frames_parallel` ~430)
   - `crates/mg-studio/src/session.rs` (1224 LoC)
   - `src/overlay/svg.rs` (1185 LoC)
   - `src/commands/render/mod.rs` (1182 LoC; `cmd_render` 382, `run_cached_render` 295)
   - `src/assets/glb.rs` (1119 LoC)
   - `src/commands/postprod/mod.rs` (1100 LoC; `cmd_postprod` 577)
   - `src/lua_rt/bindings.rs` (`add_methods` 821)
   - `src/gpu/postprod/types.rs` (862 LoC)
   - 37 подавлений `#[allow(clippy::too_many_arguments)]` (всего 41 `#[allow(...)]`).
4. **Feature-флаги и документация:**
   - Предупреждение `unused_mut` в `src/commands/render/still.rs:125` при `--no-default-features`.
   - `docs/ARCHITECTURE.md` устарел (упоминал single binary crate без `src/lib.rs` и 12 подкоманд вместо 16).

> Примечание: на момент начала работы в рабочем дереве уже находились незакоммиченные изменения в `crates/mg-studio/*`, `src/gpu/context.rs`, `src/gpu/renderer.rs`, `docs/COMPETITIVE-TRACKER.md`, `docs/PLAN-STUDIO.md`. Рефакторинг выполнен максимально бережно, без перезаписи этой работы (в `src/gpu/renderer.rs` изменена ровно одна строка импорта `VideoPixelFormat`).

---

## 2. План по этапам

### Этап A — Реализовано в этом проходе (низкий риск, высокий ROI)
- [x] Вынести нейтральный leaf-модуль [`src/common.rs`](../src/common.rs) без обратных зависимостей (`SCHEMA_VERSION`, `AdapterReport`, `VideoPixelFormat`, `round3_f32`/`round3_f64`, `write_file_atomic` + его unit-тест).
- [x] Сохранить обратную совместимость через re-export'ы в `src/cli.rs`, `src/gpu/probe.rs`, `src/video/writer.rs` и `src/commands/mod.rs`.
- [x] Убрать 5 из 6 модульных 2-циклов и рёбра `cpu_raster -> gpu`, `gpu -> video`, `lua_rt -> cli`.
- [x] Вынести [`SingleFrameConsumer`](../src/gpu/readback.rs) (с переиспользованием буфера между warmup-кадрами через `take()`/`discard()`) и заменить им `OneShot`, `SingleFrameSink` и `SingleCollector`.
- [x] Вынести [`src/commands/postprod_graph.rs`](../src/commands/postprod_graph.rs) (`resolve_preset`, `load_post_graph`, `load_post_params`, `PostGraphPolicy`) и перевести на него оба вызывающих пути (`commands/render/mod.rs` и `commands/postprod/mod.rs`).
- [x] Вынести `SceneRuntime::populate_beat_table` в [`src/lua_rt/mod.rs`](../src/lua_rt/mod.rs) для `render_overlay_for_frame` и `evaluate_frame`.
- [x] Устранить дубли `round3` в `src/inspect/audit.rs` и `src/telemetry.rs`.
- [x] Исправить предупреждение `unused_mut` в [`src/commands/render/still.rs`](../src/commands/render/still.rs) для `--no-default-features`.
- [x] Актуализировать [`docs/ARCHITECTURE.md`](./ARCHITECTURE.md) (workspace, `src/lib.rs`, `src/common.rs`, `src/sdk.rs`, `postprod_graph.rs`, 16 подкоманд, `overlay`, `audio_mix`, `pathtrace`, `sdf_bake`, `mg-studio`).

### Этап B — Выполнено (архитектура, декомпозиция, переиспользование, CI)
- [x] **Разорвать последний 2-цикл `assets <-> scene`**: выделен leaf-модуль [`src/geom.rs`](../src/geom.rs) (`INK_FLAG`, `MESH_TRI_SMOOTH_NORMAL`, `INST_FLAG_PBR`, `PbrMaterial`, `MeshId`, `MeshTriangle`, `ink`, `encode_oct_normal`, `decode_oct_normal`, `cofactor_mat3`, `normal_matrix`, `aabb_corners`) с re-export'ами в `scene::{types, math}`. В прод-коде `src/assets/` **0** ссылок на `crate::scene` (`assets/glb_tests.rs` оставлен как тест-код).
- [x] **Декомпозиция топ-файлов**:
  - `src/gpu/renderer.rs` (`1576 → 1195` LoC): вынесен [`src/gpu/targets.rs`](../src/gpu/targets.rs) (`EdgeTargets`, `ShadowMapTargets`, `GbufF16Targets`, `RenderTargets`, `RenderTargetConfig`, `create_render_targets`, `create_uniform_ring`, `create_storage_buffer`) и выделен метод `HeadlessRenderer::encode_mrt_edge_pass`.
  - `src/gpu/postprod/types.rs` (`862 → 19` LoC re-export shim): разделён на [`config.rs`](../src/gpu/postprod/config.rs), [`bind_groups.rs`](../src/gpu/postprod/bind_groups.rs) и [`targets.rs`](../src/gpu/postprod/targets.rs).
  - `src/lua_rt/mod.rs` (`1524 → 1095` LoC): выделены [`errors.rs`](../src/lua_rt/errors.rs), [`include.rs`](../src/lua_rt/include.rs), [`manifest.rs`](../src/lua_rt/manifest.rs), [`overlay_rt.rs`](../src/lua_rt/overlay_rt.rs).
  - `src/lua_rt/bindings.rs`: `add_methods` (821 LoC) разбит на `add_env_methods`, `add_procedural_methods`, `add_primitive_methods`, `add_model_and_ground_methods`.
  - `src/commands/render/mod.rs` (`1182 → 826` LoC): `run_cached_render` вынесен в [`src/commands/render/cached.rs`](../src/commands/render/cached.rs).
  - `src/commands/postprod/mod.rs` (`1100 → 761` LoC): `parse_post_crop` и `run_generate_mode` вынесены в [`src/commands/postprod/generate.rs`](../src/commands/postprod/generate.rs).
  - `src/assets/glb.rs` (`1119 → 772` LoC): декодирование PNG/linear RGB/base64/data-URI вынесено в [`src/assets/glb_tex.rs`](../src/assets/glb_tex.rs).
  - `src/overlay/svg.rs` (`1185 → 807` LoC): парсер чисел/path/arc вынесен в [`src/overlay/svg_path.rs`](../src/overlay/svg_path.rs).
  - `crates/mg-studio/src/session.rs` (`1224 → 1010` LoC): выделены [`backend.rs`](../crates/mg-studio/src/backend.rs) и [`watcher.rs`](../crates/mg-studio/src/watcher.rs).
- [x] **Общие transition- и WAV-утилиты + 4-й `SingleFrameConsumer`**:
  - [`src/gpu/transition.rs`](../src/gpu/transition.rs): добавлены `TransitionBlendCtx` и `blend_transition_frame`, удалён 4-й дубль `SingleBufSink` (переведён на `SingleFrameConsumer`). `commands/render/pipeline.rs` и `crates/mg-studio/src/session.rs` теперь используют один код (включая `TransitionKind::Wgsl` в `mg-studio`).
  - [`src/audio_mix/mod.rs`](../src/audio_mix/mod.rs): вынесен `encode_wav_pcm16`, переиспользуется в `write_wav_i16_atomic`, `audio_mix::tests` и `mg-studio::session`.
- [x] **Типизированные ошибки Luau**: добавлен [`SceneError`](../src/lua_rt/errors.rs) (`scene`, `message`, `line`, `shot`, `frame`, `hint`) и `extract_luau_line`; `evaluate_frame` использует `format_luau_error_at`, а `mg-studio` извлекает строку через `err.downcast_ref::<SceneError>()` с fallback на `extract_luau_line`.
- [x] **CI-матрица feature-флагов**: в [`.github/workflows/ci.yml`](../.github/workflows/ci.yml) добавлены проверки `RUSTFLAGS="-D warnings" cargo check --no-default-features` и `RUSTFLAGS="-D warnings" cargo check --features rich-2d` (Linux).

### Этап C — Выполнено (кэш переходов, дробление, spec-структуры, базовый workspace-крейт)
- [x] **Кэширование `tr_runners` в `mg-studio::backend::PreviewBackend`**: `PreviewBackend` переведён в структуру (`BackendKind` + `tr_runners: HashMap<PathBuf, GpuTransitionRunner>` + `warned_cpu_wgsl`) с методами `from_cpu`, `into_cpu`, `render_one_rgba(&PreviewFrameRequest)` и `blend_transition(&PreviewTransitionRequest)`. WGSL-переходы больше не перечитывают и не перекомпилируют пайплайн на каждом кадре превью.
- [x] **Дополнительное дробление**:
  - `src/lua_rt/mod.rs` (`1095 → 663` LoC): `validate` и `validate_all_frames_parallel` вынесены в [`src/lua_rt/validate.rs`](../src/lua_rt/validate.rs).
  - `crates/mg-studio/src/session.rs` (`1010 → 857` LoC): выделены [`crates/mg-studio/src/audio.rs`](../crates/mg-studio/src/audio.rs) и [`crates/mg-studio/src/sandbox.rs`](../crates/mg-studio/src/sandbox.rs) (включая переиспользование `mg_render::common::write_file_atomic`).
  - `src/overlay/layout.rs` (`790 → 408` LoC): отрисовка перенесена в [`src/overlay/layout_paint.rs`](../src/overlay/layout_paint.rs) с `PaintCtx`.
  - `src/commands/track.rs` (`634 → 602` LoC): отладочная отрисовка перенесена в [`src/commands/track_vis.rs`](../src/commands/track_vis.rs) с `DebugCanvas`.
- [x] **Замена `#[allow(clippy::too_many_arguments)]` на spec-структуры (`37 → 26`)**:
  - `ShotCacheKey`, `ConcatSpec`, `CachedRenderRequest`, `WriterBatchSpec`, `FrameSinkConfig`, `PostFrameReport`, `SingleFramePngRequest`, `PaintCtx`, `stroke_rect(rect: [f32; 4], ...)`, `DebugCanvas::{draw_line, draw_crosshair}`, `PreviewFrameRequest`, `PreviewTransitionRequest`.
  - Оставшиеся 26 мест — преимущественно горячие внутренние циклы растеризатора/трекера (`cpu_raster/`, `postprod/track.rs`) и внутренние GPU-фабрики; их можно переводить точечно при будущих правках.
- [x] **Первый шаг разделения на workspace-крейты — выделен [`crates/mg-core`](../crates/mg-core/Cargo.toml)**:
  - Перенесены чистые leaf-модули `common.rs`, `geom.rs`, `sha256.rs` (зависимости только `anyhow`, `bytemuck`, `glam`, `serde` — без `wgpu`, `mlua`, `ffmpeg` и `clap`).
  - Корневой `mg-render` реэкспортирует `pub use mg_core::{common, geom, sha256};` — 100% обратная совместимость импортов, `dist-workspace.toml` (`cargo:.`) и `flake.nix` работают без изменений.
  - Дальнейшая нарезка (`mg-gpu`, `mg-cpu`, `mg-postprod`, `mg-luau`, `mg-overlay`, `mg-video`) остаётся опциональной при росте времени сборки или команды.

---

## 3. Что конкретно изменено (Этап A)

| Файл | Изменение |
| --- | --- |
| [`src/common.rs`](../src/common.rs) | Новый leaf-модуль: `SCHEMA_VERSION`, `AdapterReport`, `VideoPixelFormat`, `round3_f32`/`round3_f64`, `write_file_atomic` и unit-тест атомарной записи. |
| [`src/lib.rs`](../src/lib.rs) | Подключён `pub mod common;`, `JsonError` использует `common::SCHEMA_VERSION`. |
| [`src/cli.rs`](../src/cli.rs) | `pub use crate::common::SCHEMA_VERSION;` вместо определения константы. |
| [`src/gpu/probe.rs`](../src/gpu/probe.rs) | `pub use crate::common::AdapterReport;` вместо дублирующей структуры. |
| [`src/video/writer.rs`](../src/video/writer.rs) | `pub use crate::common::VideoPixelFormat;` вместо локального определения enum. |
| [`src/commands/mod.rs`](../src/commands/mod.rs) | Реализация `write_file_atomic` и её тест перенесены в `common.rs`; оставлен `pub(crate) use crate::common::write_file_atomic;`; подключён `mod postprod_graph;`. |
| [`src/audio_mix/mod.rs`](../src/audio_mix/mod.rs), [`src/inspect/png_io.rs`](../src/inspect/png_io.rs) | Импорт `crate::common::write_file_atomic` вместо `crate::commands::write_file_atomic`. |
| [`src/inspect/diff.rs`](../src/inspect/diff.rs), [`src/gpu/shader_abi.rs`](../src/gpu/shader_abi.rs), [`src/postprod/params.rs`](../src/postprod/params.rs) | Импорт `crate::common::SCHEMA_VERSION` вместо `crate::cli::SCHEMA_VERSION`. |
| [`src/cpu_raster/mod.rs`](../src/cpu_raster/mod.rs) | Импорт `crate::common::AdapterReport` вместо `crate::gpu::AdapterReport`. |
| [`src/gpu/postprod/mod.rs`](../src/gpu/postprod/mod.rs), [`src/gpu/renderer.rs`](../src/gpu/renderer.rs) | Импорт `crate::common::VideoPixelFormat` вместо `crate::video::VideoPixelFormat`. |
| [`src/inspect/audit.rs`](../src/inspect/audit.rs), [`src/telemetry.rs`](../src/telemetry.rs) | Замена локальных `round3` на `crate::common::{round3_f64, round3_f32}`. |
| [`src/gpu/readback.rs`](../src/gpu/readback.rs), [`src/gpu/mod.rs`](../src/gpu/mod.rs) | Добавлен и реэкспортирован `SingleFrameConsumer` с переиспользованием буфера. |
| [`src/sdk.rs`](../src/sdk.rs), [`src/commands/postprod/helpers.rs`](../src/commands/postprod/helpers.rs), [`crates/mg-studio/src/session.rs`](../crates/mg-studio/src/session.rs) | Удалены дубли `OneShot`, `SingleFrameSink`, `SingleCollector`; переведены на `SingleFrameConsumer`. |
| [`src/commands/postprod_graph.rs`](../src/commands/postprod_graph.rs) | Новый модуль с общей загрузкой пресетов, валидацией WGSL и слиянием `PostParams`. |
| [`src/commands/render/mod.rs`](../src/commands/render/mod.rs), [`src/commands/postprod/mod.rs`](../src/commands/postprod/mod.rs) | Переведены на `postprod_graph` и `SingleFrameConsumer`. |
| [`src/lua_rt/mod.rs`](../src/lua_rt/mod.rs) | Добавлен `populate_beat_table`; `SCHEMA_VERSION` переключён на `crate::common::SCHEMA_VERSION`. |
| [`src/commands/render/still.rs`](../src/commands/render/still.rs) | Добавлен `#[cfg_attr(not(feature = "overlay-2d"), allow(unused_mut))]` на `final_buf`. |
| [`docs/ARCHITECTURE.md`](./ARCHITECTURE.md) | Обновлено описание workspace, модулей, 16 подкоманд и списка интеграционных тестов. |

---

## 4. Метрики до и после

| Метрика | Исходно | После этапа A | После этапа B | После этапа C |
| --- | --- | --- | --- | --- |
| Workspace-крейты | 2 | 2 | 2 | **3** (`mg-core`, `mg-render`, `mg-studio`) |
| 2-циклы в прод-коде `src/` | 6 | 1 | **0** | **0** |
| Реализации one-shot `FrameConsumer` | 4 | 2 | **1** | **1** |
| Копии WAV PCM16-энкодера | 3 | 3 | **1** | **1** |
| Копии логики WGSL-переходов | 2 | 2 | **1** | **1** (+ кэш в `PreviewBackend`) |
| `#[allow(clippy::too_many_arguments)]` | 37 | 37 | 37 | **26** |
| Файлы > 1000 LoC (`src/` + `crates/*/src/`) | 7 | 7 | 3 | **1** (`src/gpu/renderer.rs`, 1195) |
| Предупреждения `--no-default-features` (`-D warnings`) | 1 | 0 | **0** | **0** |

### Топ-10 файлов после этапа C
```text
1195  src/gpu/renderer.rs
 879  src/lua_rt/bindings.rs
 857  crates/mg-studio/src/session.rs
 847  src/commands/render/mod.rs
 842  src/postprod/presets.rs
 816  crates/mg-studio/src/native.rs
 807  src/overlay/svg.rs
 786  src/commands/postprod/mod.rs
 772  src/assets/glb.rs
 768  src/cli.rs
```

---

## 5. Результаты проверки (после этапа C)

Все проверки завершились с кодом `0`:

- `cargo fmt --check` — OK
- `cargo clippy --workspace --all-targets -- -D warnings` — OK (0 warnings, 3.18s)
- `RUSTFLAGS="-D warnings" cargo check --no-default-features` — OK (0 warnings, 2.14s)
- `RUSTFLAGS="-D warnings" cargo check --features rich-2d` — OK (0 warnings, 2.38s)
- `cargo test --workspace` — OK:
  - unit-тесты `mg-core`: `3 passed; 0 failed; 0 ignored` (0.01s)
  - unit-тесты `mg-render` (`src/lib.rs`): `89 passed; 0 failed; 0 ignored`
  - интеграционные тесты `pixel_regression`: `62 passed; 0 failed; 0 ignored` (21.22s)
  - unit-тесты `mg-studio`: `8 passed; 0 failed; 0 ignored` (0.02s)
  - doc-tests `mg_core` / `mg_render`: `0 passed; 0 failed; 0 ignored`
