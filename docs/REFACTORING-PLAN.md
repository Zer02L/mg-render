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

### Этап B — Следующие шаги (отложено, чтобы не делать big-bang)
- [ ] **Разорвать последний 2-цикл `assets <-> scene`**: вынести общие типы/математику (`MeshId`, `MeshTriangle`, `PbrMaterial`, `MESH_TRI_SMOOTH_NORMAL`, `encode_oct_normal`, `ink`, `normal_matrix`) в нейтральный слой геометрии/типов, отделив их от `SceneData` и `AssetRegistry`.
- [ ] **Декомпозиция топ-файлов**:
  - `src/gpu/renderer.rs` → `gpu/targets.rs` (`EdgeTargets`, `ShadowMapTargets`, `GbufF16Targets`, `RenderTargets`) и разбиение `encode_pass` на `encode_mrt_edge_pass` / `encode_shadow_pass` / `encode_main_pass` / `encode_inline_post`.
  - `src/gpu/postprod/types.rs` → `config.rs`, `bind_groups.rs`, `targets.rs`, `renderer.rs`.
  - `src/lua_rt/mod.rs` → `include.rs`, `manifest.rs`, `validate.rs`, `overlay_rt.rs`, `errors.rs`, а также разбиение `bindings.rs::add_methods` и `overlay/luau.rs::add_methods` по группам.
  - `src/commands/render/mod.rs` и `src/commands/postprod/mod.rs` → разделение на фазы (`validate_args` → `plan` → `execute`), разведение режимов `generate`/`png`/`video-still`/`video-stream`, перенос `run_cached_render` в `render/cache.rs`.
  - `src/assets/glb.rs` (текстуры/цвет) и `src/overlay/svg.rs` (парсер path/arc).
  - `crates/mg-studio/src/session.rs` → `backend.rs`, `watcher.rs`, `sandbox.rs`, `audio.rs`, `session.rs`.
- [ ] **Общий single-frame compositor** для `commands/render/pipeline.rs` и `crates/mg-studio/src/session.rs` (устранит расхождение по `TransitionKind::Wgsl`) и переиспользование `audio_mix::write_wav_i16_atomic` / песочницы `AssetRegistry` в `mg-studio`.
- [ ] **Убрать `#[allow(clippy::too_many_arguments)]`** (37 мест) через `Spec`/`Config`-структуры по образцу `PipelineSpec` / `BoxSpec` / `BallSpec`.
- [ ] **Типизированные ошибки Luau** (`SceneError { message, line, shot, frame }`) вместо парсинга номера строки регулярками/поиском в `mg-studio::session::parse_error_line`.
- [ ] **CI-матрица feature-флагов**: прогон `--no-default-features`, default и `--features rich-2d` с `-D warnings`, плюс явное документирование требования `overlay-2d` для `mg-studio`.
- [ ] **Опционально — разделение на workspace-крейты** (`mg-core`, `mg-gpu`, `mg-cpu`, `mg-postprod`, `mg-luau`, `mg-overlay`, `mg-video`, `mg-cli`) после того, как цикл `assets <-> scene` будет убран.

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

| Метрика | До | После |
| --- | --- | --- |
| 2-циклы между модулями `src/` | 6 | **1** (`assets <-> scene`) |
| Рёбра `cpu_raster -> gpu`, `gpu -> video`, `lua_rt -> cli` | 3 | **0** |
| Реализации one-shot `FrameConsumer` | 3 | **1** (`SingleFrameConsumer`) |
| Реализации сборки postprod-графа (preset + WGSL + params) | 2 | **1** (`commands::postprod_graph`) |
| Копии `populate_beat_table` / `round3` | 2 / 2 | **1 / 1** |
| Предупреждения при `--no-default-features` (`-D warnings`) | 1 (`unused_mut`) | **0** |

### Текущий граф модулей `src/`
```text
assets     -> ['scene', 'sha256']
audio_mix  -> ['assets', 'common']
cli        -> ['common', 'gpu', 'inspect', 'postprod', 'scene', 'video']
commands   -> ['assets', 'audio_mix', 'cli', 'common', 'cpu_raster', 'gpu', 'inspect', 'lua_rt', 'overlay', 'postprod', 'scene', 'sha256', 'telemetry', 'video']
cpu_raster -> ['assets', 'common', 'scene']
gpu        -> ['assets', 'common', 'postprod', 'scene', 'sha256']
inspect    -> ['common']
lua_rt     -> ['assets', 'scene', 'sha256']
overlay    -> ['assets', 'inspect', 'scene', 'sha256', 'video']
postprod   -> ['common', 'scene']
scene      -> ['assets']
sdk        -> ['assets', 'cpu_raster', 'gpu', 'inspect', 'scene']
telemetry  -> ['assets', 'common', 'cpu_raster', 'scene']
video      -> ['common']
```

---

## 5. Результаты проверки

Все проверки выполнены после финальных правок и завершились с кодом `0`:

- `cargo fmt --check` — OK
- `cargo clippy --workspace --all-targets -- -D warnings` — OK (0 warnings, 2.83s)
- `RUSTFLAGS="-D warnings" cargo check --no-default-features` — OK (0 warnings, 1m 00s)
- `cargo check --features rich-2d` — OK (0 warnings, 2.58s)
- `cargo test --workspace` — OK (exit code 0, 29s):
  - интеграционные тесты `pixel_regression`: `62 passed; 0 failed; 0 ignored` (20.92s)
  - unit-тесты `mg-studio`: `8 passed; 0 failed; 0 ignored` (0.02s)
  - doc-tests `mg_render`: `0 passed; 0 failed; 0 ignored`
