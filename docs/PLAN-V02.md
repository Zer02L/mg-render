# План улучшений `mg-render` `v0.2.0`

> **Статус:** ✅ Выполнено полностью (`v0.2.0`, `0` новых Cargo-зависимостей; **`16` unit + `15` пиксельных/интеграционных тестов**, бинарь **`7.8 МБ`**, `clippy -D warnings` и `cargo fmt --check` — `0` замечаний).

---

## Волна 1 — Багфиксы и корректность геометрии / ошибок

- [x] **Тени на земле и произвольный `ground_y`** ([preview.wgsl](../src/shader/preview.wgsl), [cpu_raster.rs](../src/cpu_raster.rs), [scene.rs](../src/scene.rs))
  - Проверка всех трёх вершин (`min_y`, `max_y`) относительно `ground_y` вместо только `tri.a.y >= 0.015`, чтобы стоящие на земле ящики (`box_prim`) отбрасывали тень от всех граней, а не только от крышки.
  - Проекция теней на `ground_y + 0.004` вместо жёсткого `0.004`.
- [x] **Подсказки ошибок Luau внутри `stage(scene, beat)`** ([lua_rt.rs](../src/lua_rt.rs))
  - Передача ошибок выполнения кадра через `format_luau_error` (`~=` vs `!=`, `local` в песочнице).
- [x] **Обратный `smoothstep(a, b, x)` при `a > b`** ([lua_rt.rs](../src/lua_rt.rs), [cpu_raster.rs](../src/cpu_raster.rs))
  - Корректный спад `1 → 0` при инвертированных границах.
- [x] **Валидация `NaN`/`Inf` в координатах вершин и float-толерантность цветов в Luau** ([scene.rs](../src/scene.rs), [lua_rt.rs](../src/lua_rt.rs))
  - Отказ при не-конечных вершинах в `tri`/`quad`; `rgb(r, g, b)` и целочисленные цвета принимают числа с округлением/ограничением.
- [x] **Пропорции камеры на портретных кадрах (9:16)** ([scene.rs](../src/scene.rs))
  - `focal_px = lens_mm * max(width, height) / 36.0` (идентично для landscape, корректно для portrait).
- [x] **Расширенная проверка `validate` (+ `--all-frames`)** ([lua_rt.rs](../src/lua_rt.rs), [cli.rs](../src/cli.rs), [main.rs](../src/main.rs))
  - По умолчанию проверяются первый, средний и последний кадр каждого шота; предупреждения `camera_set`/`tris == 0` на каждом проверенном кадре.
- [x] **Защита `stderr` у `ffmpeg`, `qsv`/`amf`, динамический VAAPI и быстрый `ffprobe`** ([video.rs](../src/video.rs))
  - Фоновый поток чтения `stderr` (до `64 KiB`), реальные ошибки драйвера при сбое `send_frame`.
  - Поддержка `h264_qsv` и `h264_amf`, поиск `/dev/dri/renderD128..renderD135` (и `MG_RENDER_VAAPI_DEVICE`).
  - Быстрая проверка `nb_frames` из заголовка MP4 с fallback на `-count_frames`.
- [x] **Очистка осиротевших `.tmp-*.mp4` файлов в `renders/`** (удалены 2 файла `.starter-draft.tmp-*.mp4`).

**Критерий готовности:** ✅ тесты теней, `smoothstep`, `NaN`, ошибок в `stage`, середины шота и `video.rs` зелёные.

---

## Волна 2 — Качество пассов и мультипасс за один прогон

- [x] **Расширение `CameraUniforms` (128 → 144 B)** ([scene.rs](../src/scene.rs), [preview.wgsl](../src/shader/preview.wgsl), [cpu_raster.rs](../src/cpu_raster.rs))
  - Поле `extra = [ground_y, grid_spacing, depth_near, depth_far]`, бит фильтрации `clean` в `settings.w & 2`.
- [x] **Новый пасс `--pass normal` (camera-space normal map)** в GPU и CPU.
- [x] **Калиброванный `--depth-range near,far`** для стабильного `--pass depth` между склейками.
- [x] **Процедурная антиалиасинговая метровая сетка на `GROUND`** (`scene:ground(half_size, color, y, grid_m)`), `0` лишних треугольников.
- [x] **4× MSAA (`--msaa 1|4`, по умолчанию `4`)** для `guide`/`wire`/`clean` на GPU ([gpu.rs](../src/gpu.rs)); `matte`/`depth`/`normal` строго 1× без смешивания границ.
- [x] **Per-slot uniform-буферы в `RING_SIZE = 3` и `FrameTag`** ([gpu.rs](../src/gpu.rs), [main.rs](../src/main.rs)) — удаление хрупкой `meta_queue`.
- [x] **Мультипасс за один прогон (`--passes guide,depth,matte,wire,normal`)** ([cli.rs](../src/cli.rs), [gpu.rs](../src/gpu.rs), [main.rs](../src/main.rs))
  - Однократный расчёт Luau и загрузка геометрии на кадр; единый манифест с `pass_outputs`.

**Критерий готовности:** ✅ паритет GPU ↔ CPU на всех 6 пассах (`guide`, `wire`, `depth`, `matte`, `normal`, `clean`), `--passes` пишет все 5 MP4 и валидные хэши за 1 проход (`0.67 s` на 24f draft).

---

## Волна 3 — Инспекция, телеметрия для AI-агентов и Luau stdlib

- [x] **Сохранение aspect ratio тайлов и кэш `Resizer`** ([inspect.rs](../src/inspect.rs)).
- [x] **Shot-aware контакт-лист (`--sheet-mode auto|shots|uniform`)** — на 11-шотовом ролике сетка `4×3` (`1930×818`) покрывает все 11 шотов.
- [x] **Композитный `--quad-view` (2×2 для `--still`)** — `guide` + `depth` + `matte` + `wire` в одном PNG (`966×546` при `480×270`).
- [x] **Подкоманда `mg-render diff a.png b.png [--out heatmap.png] [--threshold 2] [--json]`** ([inspect.rs](../src/inspect.rs), [cli.rs](../src/cli.rs), [main.rs](../src/main.rs)).
- [x] **Телеметрия кадрирования (`src/telemetry.rs`)** — `bbox_norm`, `visible`, `clipped`, `outside_safe_frame`, `min_cam_dist` и мягкие `notes` в `validate --json` и `render --json` (без засорения `warnings`).
- [x] **Параллельный `--cpu-raster` по `--jobs N`** ([main.rs](../src/main.rs)).
- [x] **Оптимизации Luau VM:** переиспользование таблицы `beat` из registry и lock-free `GuardState` (`AtomicU64`) ([lua_rt.rs](../src/lua_rt.rs)).
- [x] **Новые примитивы и хелперы Luau:** `look_at`, `ease_spring`, `scene:capsule`, `scene:mannequin` ([scene.rs](../src/scene.rs), [lua_rt.rs](../src/lua_rt.rs)).

**Критерий готовности:** ✅ `diff`, `--quad-view`, `4×3` лист на 11 шотах, портретный лист, детерминированный параллельный `--cpu-raster` и unit-тесты новых хелперов зелёные.

---

## Волна 4 — Кроссплатформенность, Nix, CI и документация

- [x] **`flake.nix`:** добавлены `x86_64-darwin`, версия `0.2.0` и `:/run/opengl-driver/lib` в `wrapProgram` (`packages.default`), синтаксис проверен `nix-instantiate --parse`.
- [x] **GitHub Actions CI** ([ci.yml](../.github/workflows/ci.yml)) для `ubuntu-latest`, `macos-latest`, `windows-latest` (`fmt`, `clippy -D warnings`, `test`).
- [x] **Кроссплатформенный SHA-256 в `tests/pixel_regression.rs`** (`sha256sum` → `shasum -a 256` → Windows `certutil`).
- [x] **Обновление документации и скила:** `Cargo.toml` (`0.2.0`), `docs/PLAN-ROADMAP.md`, `skill/SKILL.md`, `skill/references/luau-api.md`, `README.md`, `README.ru.md`.
- [x] **Финальная проверка и очистка:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (с Vulkan `LD_LIBRARY_PATH`), `cargo build --release`, установка `~/.local/bin/mg-render`, live smoke-тесты и `cargo clean`.

---

## Итоги проверки (`v0.2.0`, RTX 3060 Vulkan + FFmpeg 9.0.1)

| Метрика | Значение |
| --- | ---: |
| Размер release-бинаря (`target/release/mg-render`) | **`7.8 MB`** (`8,162,512 B`) |
| `cargo clippy --all-targets -- -D warnings` | **`0` замечаний** (`0.89 s`) |
| `cargo fmt --check` | **OK** |
| Unit-тесты (`cargo test`) | **`16/16` OK** (`0.26 s`) |
| Пиксельные и интеграционные тесты (`tests/pixel_regression.rs`) | **`15/15` OK** (`7.46 s`) |
| `validate examples/courier_run.luau --all-frames --json` (528f) | **`36.4 ms`** (`0` warnings) |
| `render starter.luau --still 0 --quad-view` (4 пасса, MSAA 4×) | **`0.53 s`** |
| `render starter.luau --frames 24 --draft --passes guide,depth,matte,wire,normal` | **`0.67 s`** (5 MP4 + `ffprobe` + SHA-256) |
| `render courier_run.luau --draft --contact-sheet --cuts --guides` (528f, MSAA 4×, `4×3` лист `1930×818`) | **`1.02 s`** (быстрее `1.30–1.48 s` в `v0.1.3`) |
| `diff quad.png quad.png --json` | `changed_pixels: 0`, `max_diff: 0` |
| `nix-instantiate --parse flake.nix` | **OK** |

### Правило сборки и очистки (обновлено)

- В [Cargo.toml](../Cargo.toml) включены `opt-level = 2` для зависимостей в `dev` и профиль `[profile.fast-release]` (`inherits = "release"`, `lto = false`, `codegen-units = 16`, `incremental = true`) для быстрых `-O3`-проверок (`cargo build --profile fast-release`).
- **Во время активной разработки:** после финального `cargo build --release` и копирования в `~/.local/bin/mg-render` выполнять `cargo clean --release`, оставляя `target/debug/` для мгновенной инкрементальной сборки.
- **При долгой паузе:** выполнять полный `cargo clean`, чтобы освободить весь `target/`.
