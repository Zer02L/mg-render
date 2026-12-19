# План развития `mg-render` (`v0.2` → `v1.0`)

> **Статус:** `v0.3.0` выпущена — закрыты [PLAN-MVP.md](PLAN-MVP.md), [PLAN-IMPROVEMENTS.md](PLAN-IMPROVEMENTS.md), [PLAN-V02.md](PLAN-V02.md) и этап `v0.3` (`.glb`-ассеты с иерархией/октаэдрическими нормалями/Draco-диагностикой/песочницей, GPU-инстансинг retained-мешей с барицентрическим `wire`, `scene:model(...)`, `inspect-glb`, `--assets-dir`). Следующий крупный этап — `v0.4` (`postprod`, кастомные WGSL и граф проходов).

Развитие строится поверх тонкого и предсказуемого MVP (`v0.1`), описанного в [PLAN-MVP.md](PLAN-MVP.md).

---

## Уже реализовано (`v0.1.1` – `v0.2.0`)

- [x] **Мультипасс за один прогон (`--passes guide,depth,matte,wire,normal`):** Luau и геометрия вычисляются 1 раз на кадр, а пишутся сразу несколько синхронных видео/картинок; единый вызов `resolve_video_encoder` и ограничение `-threads` для параллельных `libx264`-энкодеров *(закрыто в `v0.2.0`, доработано после аудита)*.
- [x] **6 пассов и 4× MSAA:** добавлен camera-space `normal`, калиброванный `--depth-range near,far`, процедурная метровая сетка на `GROUND` (`scene:ground(..., grid_m)`), `4×` MSAA для `guide`/`clean`/`wire`; `depth`/`matte`/`normal` остаются чёткими `1×` *(сделано в `v0.2.0`)*.
- [x] **Композиционные оверлеи (`--guides`):** сетка третей, центр кадра, 90% safe-frame в [preview.wgsl](../src/shader/preview.wgsl) и [cpu_raster.rs](../src/cpu_raster.rs) — применяются **только** к визуальным пассам (`guide`/`clean`/`wire`) и не загрязняют `depth`/`matte`/`normal` *(сделано в `v0.1.3`, изоляция пассов исправлена после аудита)*.
- [x] **Инспекция и телеметрия для ИИ-агента:** `--still <frame> --quad-view` (2×2 PNG), shot-aware `--contact-sheet` (`--sheet-mode auto|shots|uniform`, до 16 шотов, с сохранением aspect ratio для портретных кадров), `--cuts`, `diff old.png new.png` (PSNR/mean/changed + heatmap), телеметрия `framing` ([telemetry.rs](../src/telemetry.rs)), `list`, SHA-256 ([sha256.rs](../src/sha256.rs)) и защита от перезаписи (`--force`) *(сделано в `v0.1.1`–`v0.2.0`)*.
- [x] **Кинематографическая stdlib и примитивы в Luau:** `cam_orbit`, `cam_dolly`, `cam_handheld`, `catmull_rom`, `ease_spring`, `look_at`, `cylinder`, `cone`, `arrow`, `capsule`, `mannequin` *(сделано в `v0.1.3`–`v0.2.0`)*.
- [x] **Автономный CPU-растеризатор (`--cpu-raster`):** pure-Rust reversed-Z фолбэк с паритетом по всем 6 пассам, работает при полном отсутствии `libvulkan.so.1` или `lavapipe` *(сделано в `v0.1.2`, обновлено в `v0.2.0`)*.
- [x] **Многопоточная генерация кадров (`--jobs N`):** пул из `N` (обычно 2–4) независимых `mlua::Lua` VM и параллельных воркеров `CpuRasterizer` на `std::thread::scope` с backpressure и переиспользованием буферов треугольников и RGBA-кадров *(сделано в `v0.1.2`, ускорение `1.67×` на сцене `120k` tris/кадр; рециклинг RGBA-буферов в CPU-режиме добавлен после аудита)*.
- [x] **Аппаратное кодирование (`--hw auto|nvenc|vaapi|videotoolbox|qsv|amf|off`)** с безопасным fallback на `libx264`, автопоиском `/dev/dri/renderD128..135`, фоновым перехватом `stderr` и быстрой проверкой `nb_frames` через `ffprobe` *(сделано в `v0.1.1`, расширено в `v0.2.0`)*.
- [x] **Валидация встроенного WGSL через `naga`:** `preview.wgsl` проверяется на CPU в `doctor` и `validate` без запуска GPU *(сделано в `v0.1.0`)*.
- [x] **`flake.nix`** для воспроизводимой сборки и devShell на NixOS / macOS (`x86_64-linux`, `aarch64-linux`, `x86_64-darwin`, `aarch64-darwin`) *(добавлен в `v0.1.2`, обновлён в `v0.2.0`)*.
- [x] **GitHub Actions CI** ([ci.yml](../.github/workflows/ci.yml)) на нативных раннерах (`ubuntu-latest`, `macos-latest`, `windows-latest`: `fmt`, `clippy -D warnings`, `test`, `ffmpeg` на Windows, `Swatinem/rust-cache@v2` и отдельный job проверки MSRV `1.88`).

---

## Дорожная карта

### `v0.3` — Внешние 3D-ассеты (`.glb`) и GPU-инстансинг
- [x] **Загрузка `.glb` (`gltf = { version = "1.4.1", default-features = false, features = ["utils", "names", "extensions"] }`):** однократная загрузка геометрии в GPU-буферы с кэшированием по пути (`Arc<AssetRegistry>`, `MeshTriangle` 64 B с октаэдрическими нормалями; без `import`, чтобы не тянуть лишний `image` и не допускать чтения внешних URI).
- [x] **Инстансинг:** два прохода — retained-меши (`.glb` + примитивы `box`/`ball`/`cylinder`/`cone`, сотни объектов за 1 draw call на меш через `InstanceData` 80 B) и immediate-mode треугольники для процедурной геометрии.
- [x] **Нормализация под ИИ-агента:**
  - `scene:model("car.glb", frame_or_pos, { height = 1.5, anchor = "bottom_center", group = PROP, tint = ... })` — автомасштаб, посадка на землю и `--assets-dir`.
  - Команда `mg-render inspect-glb model.glb [--preview out.png] [--quad-view] [--json]` — размеры AABB, число мешей/треугольников, статус нормалей и превью в PNG.
- [x] **Обязательные инженерные ограничения для `.glb`:**
  - **Паритет со всеми 6 пассами и `--cpu-raster`:** storage-buffer triangle pulling (`vs_instanced` + `InstanceData`) сохраняет корректные барицентрики для `wire` на индексированных мешах, плоские проекционные тени на `ground_y` и фильтрацию групп `matte`/`clean`.
  - **Песочница и лимиты для кода ИИ:** запрет path traversal и symlink escape в `scene:model(...)`, лимиты размера файла/вершин/треугольников/инстансов, генерация flat-нормалей при отсутствии нормалей, обход иерархии узлов glTF (включая non-uniform/отрицательный scale) и понятная ошибка на `KHR_draco_mesh_compression`.

### `v0.4` — Постпродакшн-режим (`postprod`, кастомные WGSL и граф проходов)
- [ ] **Двусторонний пайп:** `ffmpeg (decode → rgba)` → `upload ring (3 буфера)` → fullscreen-pass с пользовательским `.wgsl` → `readback ring (3 буфера)` → `ffmpeg (encode, -map 0:v -map 1:a? -c:a copy)`.
- [ ] **Граф постпродакшн-шейдеров:** цепочка из 2–3 WGSL-проходов (например, `blur_h` → `blur_v` → `composite`) с ping-pong текстурами в памяти GPU без повторных пайпов (проектируется сразу в ядре `postprod`, а не отдельной переделкой в `v1.0`).
- [ ] **Uniform-блок и keyframed-параметры:** `resolution`, `time`, `frame_index`, `fps`, `duration` + пользовательские параметры из `--params params.json` (пороги масок, координаты трекинга, кривые).
- [ ] **Валидация WGSL через `naga`:** `mg-render validate --shader fx.wgsl` — проверка синтаксиса, типов **и контракта ABI** (`@group(0)` bindings: текстура, сэмплер, uniform-блок и entry point через `module.global_variables` / `entry_points`) за `< 10 мс` без запуска GPU, ошибки `fx.wgsl:line:col: message`.
- [ ] **Быстрый подбор параметров:** `mg-render postprod in.mp4 --shader fx.wgsl --still 120` (и `--contact-sheet`).
- [ ] **Цветовая корректность:** входной поток декодируется в `Rgba8Unorm`; в стандартной WGSL-библиотеке добавляются `srgb_to_linear` / `linear_to_srgb`.

### `v0.5` (опционально) — Текстуры, базовый PBR и glTF-анимации
- [ ] **Опциональные текстуры / базовый PBR и glTF-анимации**, если превиз перерастёт в полуфинальный рендер.

### `v1.0` — Стабилизация API, воспроизводимость и дистрибуция
- [ ] **Версионированный JSON-контракт:** поле `schema_version` в `--json` выводе (`doctor`, `validate`, `render`, `diff`, `info`, `list`), чтобы скилы и внешние агенты не ломались при эволюции полей.
- [ ] **Воспроизводимая Nix-сборка:** зафиксировать `flake.lock` и добавить `nix flake check` / `nix build` в CI (пока проверяется только `nix-instantiate --parse`).
- [ ] **Дистрибуция релизов:** `cargo-dist` в GitHub Releases, однострочный установщик/апдейтер.

---

## Слабые места и инженерные решения

| # | Слабое место | Риск | Решение |
|---|---|---|---|
| 1 | Бесконечные циклы и OOM от кода ИИ | Зависание или падение процесса на сгенерированном Luau | `sandbox(true)`, `set_memory_limit(64 MiB)`, `set_interrupt` (500 мс / 500k шагов на кадр), лимит `2_000_000` треугольников, отказ при `NaN`/`Inf` |
| 2 | Ошибки синтаксиса Luau у LLM | Частые `!=`, 0-based массивы, забытые методы векторов | Памятка «Luau Gotchas» в `SKILL.md`, нативный `vector` + `vec()`, диагностика `file:line: message` с подсказками (при загрузке и в `stage`) |
| 3 | «Слепота» агента к MP4 | 5–10 лишних вызовов FFmpeg на нарезку кадров | Встроенные `--still`, `--quad-view` (2×2), shot-aware `--contact-sheet` (до 16 шотов, с сохранением aspect ratio), `--cuts`, `diff` и JSON-телеметрия `framing` на чистом Rust |
| 4 | Паддинг 256 байт в `wgpu` | `854×480×4 = 3416 B` не кратно 256 → построчный depad | `--draft` = `960×540` (`3840 B = 15×256`), финал = `1920×1080` (`7680 B = 30×256`); построчный depad только при несовпадении |
| 5 | Простой GPU и лишние аллокации | Потеря 50–70% FPS и фрагментация памяти | Triple buffering (`RING_SIZE = 3`), per-slot `uniform_main`/`uniform_shadow` (`[Buffer; 3]`) + `FrameTag`, пулы буферов (`crossbeam-channel::bounded`) для FFmpeg и параллельного `--cpu-raster`, append-only retained buffer `mesh_triangles` + батчированный `instances` SSBO для `.glb` и примитивов |
| 6 | Отсутствие GPU или FFmpeg на хосте | Нет `libvulkan.so.1` (как на NixOS) или `ffmpeg` в `PATH` | Подкоманда `doctor`, fallback на `FallbackAdapter` (`lavapipe`) и встроенный pure-Rust `--cpu-raster` (работает даже без `libvulkan.so.1` и `lavapipe`), PNG-инспекция без FFmpeg |
| 7 | Гамма и дробные длительности MP4 | Двойная sRGB-конверсия; 1 kHz clock сдвигает клипы @ 24 fps | Целочисленные кадры, `-movie_timescale (fps*1000)`, теги `bt709`, `Rgba8Unorm`, быстрая проверка `nb_frames` через `ffprobe` |
| 8 | Узкое горлышко пайпов в `postprod` | 1080p60 RGBA туда-обратно ≈ 1 ГБ/с по pipe + PCIe | Двойной ring-buffer (upload + readback), ping-pong текстуры в GPU для цепочек шейдеров, даунскейл в FFmpeg для `--draft`, альтернатива `ffmpeg + libplacebo` для простых 2D-фильтров |
| 9 | Кривой масштаб, pivot и Draco в `.glb` | Чужая модель высотой 100 м, парящая в воздухе или сжатая Draco | `height` + `anchor = "bottom_center"` + `inspect-glb` с выводом AABB; запрет path traversal; понятная ошибка для `KHR_draco_mesh_compression` |
| 10 | Кросс-сборка `mlua` (C++ Luau) и размер бинаря | Большая матрица C++ и раздутый `target/` | Нативные раннеры CI с `rust-cache`, проверка MSRV `1.88`, per-OS бэкенды `wgpu`, `debug = 0` и `opt-level = 2` для dev-зависимостей, `lto = "thin"`, `strip = "symbols"` |

---

## Оптимальный стек библиотек и инструментов

| Назначение | Крейт | Почему именно он (и что **не** берём) |
|---|---|---|
| GPU-ядро | `wgpu 31.0.1` (`default-features = false`, per-OS backend) | Единый бэкенд без `winit`/`gles`/`webgl`; в v31 встроен `parking_lot` |
| Валидация WGSL | `naga 31.0.1` (`wgsl-in`) | Уже в дереве зависимостей `wgpu` (0 лишней компиляции); сейчас валидирует встроенный `preview.wgsl`, в `v0.4` добавится проверка внешних шейдеров и их ABI |
| Executor | `pollster 1.0.3` | Минимальный блокирующий executor вместо тяжёлого `tokio` |
| Математика / буферы | `glam 0.34.3` + `bytemuck 1.25.2` | SIMD-типы и zero-copy кастинг в GPU-буферы |
| Скриптинг и песочница | `mlua 0.12.3` (`luau`, `error-send`) | Vendored Luau, нативный 3D `vector`, `sandbox(true)`, `set_memory_limit`, `set_interrupt` |
| CLI и формат | `clap 4.6.10`, `anyhow 1.0.105`, `serde 1.0.230`, `serde_json 1.0.157` | Строгий CLI и детерминированный `--json` для агентов |
| Очереди и потоки | `crossbeam-channel 0.5.17` | Bounded backpressure в FFmpeg и воркерах; пул VM и `--cpu-raster` на `std::thread::scope` (без `rayon`) |
| PNG / ресайз / HUD | `png 0.18.1` + `fast_image_resize 6.2.0` (`only_u8x4`) + `font8x8 0.3.1` | Без тяжёлого `image` (default features) и FreeType/`fontdue` |
| 3D-ассеты (`v0.3`) | `gltf 1.4.1` (`utils`, `names`, `extensions`) | Стандарт для `.glb` без `import`/`image`/`base64`/`urlencoding` |

### Инструменты разработки и экономичной сборки
- **Компилятор:** Rust Edition `2024`, `rust-version = "1.88"` (проверяется в CI; под `mlua 0.12.3`), локально `rustc 1.100.1`.
- **Линкер и параллелизм:** `lld` (`-fuse-ld=lld`) + `jobs = 4` в [config.toml](../.cargo/config.toml) — быстрая линковка и низкая нагрузка на CPU.
- **Профили ([Cargo.toml](../Cargo.toml)):** `dev`: `debug = "line-tables-only"` (свой код), `debug = 0` и `opt-level = 2` (зависимости); `fast-release`: `inherits = "release"`, `lto = false`, `codegen-units = 16`, `incremental = true`; `release`: `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`, `panic = "abort"`.
- **Nix и CI:** [flake.nix](../flake.nix) (`ffmpeg-full`, `vulkan-loader`, `mesa`, `lld`); [ci.yml](../.github/workflows/ci.yml) (`Swatinem/rust-cache@v2`, `ffmpeg` на всех 3 ОС, проверка MSRV `1.88`). Опционально на будущее: `flake.lock`, `cargo-nextest`, `cargo-dist`.
