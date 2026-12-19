# План развития `mg-render` (`v0.2` → `v1.0`)

> **Статус:** Волна багфиксов, мультипасса, 4× MSAA, `normal`, `diff`, `ease_spring`, телеметрии и CI закрыта в `v0.2.0` (см. [PLAN-V02.md](PLAN-V02.md)); часть пунктов из `v0.4` и `v1.0` реализована досрочно в `v0.1.1`–`v0.2.0`. Внешние `.glb`-ассеты и WGSL `postprod` ещё не начаты.

Развитие строится поверх тонкого и предсказуемого MVP (`v0.1`), описанного в [PLAN-MVP.md](PLAN-MVP.md).

---

## Дорожная карта

### `v0.2` — Внешние 3D-ассеты (`.glb`) и GPU-инстансинг
- [ ] **Загрузка `.glb` (`gltf = { version = "1", default-features = false, features = ["import", "utils", "names"] }`):** однократная загрузка геометрии в GPU vertex/index-буферы с кэшированием по пути.
- [ ] **Инстансинг:** два прохода — retained-меши (`.glb` + примитивы, сотни объектов за 1 draw call через `InstanceData`) и immediate-mode треугольники для процедурной геометрии.
- [ ] **Нормализация под ИИ-агента:**
  - `scene:model("car.glb", frame, { height = 1.5, anchor = "bottom_center", group = PROP, tint = ... })` — автомасштаб и посадка на землю.
  - Команда `mg-render inspect-glb model.glb [--json]` — размеры AABB, число мешей/треугольников и превью в PNG.

### `v0.3` — Постпродакшн-режим (`postprod` + кастомные WGSL)
- [ ] **Двусторонний пайп:** `ffmpeg (decode → rgba)` → `upload ring (3 буфера)` → fullscreen-pass с пользовательским `.wgsl` → `readback ring (3 буфера)` → `ffmpeg (encode, -map 0:v -map 1:a? -c:a copy)`.
- [ ] **Uniform-блок и keyframed-параметры:** `resolution`, `time`, `frame_index`, `fps`, `duration` + пользовательские параметры из `--params params.json` (пороги масок, координаты трекинга, кривые).
- [ ] **Валидация WGSL через `naga`:** `mg-render validate --shader fx.wgsl` — проверка синтаксиса, типов и bind-group layout за < 10 мс без запуска GPU, ошибки `fx.wgsl:line:col: message`.
- [ ] **Быстрый подбор параметров:** `mg-render postprod in.mp4 --shader fx.wgsl --still 120` (и `--contact-sheet`).
- [ ] **Цветовая корректность:** входной поток декодируется в `Rgba8Unorm`; в стандартной WGSL-библиотеке добавляются `srgb_to_linear` / `linear_to_srgb`.

### `v0.4` — Профессиональный AI-workflow и мультипасс
- [x] **Мультипасс за один прогон (`--passes guide,depth,matte`):** Luau и геометрия вычисляются 1 раз на кадр, а пишутся сразу несколько синхронных видео/картинок *(сделано в `v0.2.0`)*.
- [x] **Композиционные оверлеи (`--guides`):** сетка третей, центр кадра, 90% safe-frame в [preview.wgsl](../src/shader/preview.wgsl) и [cpu_raster.rs](../src/cpu_raster.rs) для более точной критики кадрирования multimodal LLM *(сделано в `v0.1.3`)*.
- [x] **`diff old.png new.png`:** визуальная карта изменений между итерациями сцены и метрики PSNR/mean/changed *(сделано в `v0.2.0`)*.
- [x] **Кинематографическая stdlib в Luau:** `cam_orbit`, `cam_dolly`, `cam_handheld`, `catmull_rom` *(сделано в `v0.1.3`)*.
- [x] **Хелпер `ease_spring` в Luau** для физического сглаживания/доводки камер и объектов *(сделано в `v0.2.0`, вместе с `look_at`, `capsule` и `mannequin`)*.
- [ ] **Опциональные текстуры / базовый PBR и glTF-анимации**, если превиз перерастёт в полуфинальный рендер.

### `v1.0` — Производительность, аппаратное кодирование и дистрибуция
- [x] **Многопоточная генерация кадров:** пул из `N` (обычно 2–4, флаг `--jobs N`) независимых `mlua::Lua` VM на `std::thread::scope` с backpressure и переиспользованием буферов треугольников *(сделано в `v0.1.2`, ускорение `1.67×` на сцене `120k` tris/кадр)*.
- [x] **Аппаратное кодирование (`--hw auto|nvenc|vaapi|videotoolbox|off`)** с безопасным fallback на `libx264` *(сделано в `v0.1.1`)*.
- [ ] **Граф постпродакшн-шейдеров:** цепочка из 2–3 WGSL-проходов (например, `blur_h` → `blur_v` → `composite`) с ping-pong текстурами в памяти GPU без повторных пайпов.
- [x] **`flake.nix`** для воспроизводимой сборки и devShell на NixOS *(добавлен в `v0.1.2`, проверен `nix-instantiate --parse`)*.
- [x] **GitHub Actions CI** на нативных раннерах (`ubuntu-latest`, `macos-latest`, `windows-latest`: `fmt`, `clippy -D warnings`, `test`) *(добавлен в `v0.2.0` в [ci.yml](../.github/workflows/ci.yml))*.
- [ ] **Дистрибуция релизов:** `cargo-dist` в GitHub Releases, однострочный установщик/апдейтер.

---

## Слабые места и инженерные решения

| # | Слабое место | Риск | Решение |
|---|---|---|---|
| 1 | Бесконечные циклы и OOM от кода ИИ | Зависание или падение процесса на сгенерированном Luau | `sandbox(true)`, `set_memory_limit(64 MiB)`, `set_interrupt` (500 мс / 500k шагов на кадр), лимит `2_000_000` треугольников |
| 2 | Ошибки синтаксиса Luau у LLM | Частые `!=`, 0-based массивы, забытые методы векторов | Памятка «Luau Gotchas» в `SKILL.md`, нативный `vector` + `vec()`, диагностика `file:line: message` с подсказками |
| 3 | «Слепота» агента к MP4 | 5–10 лишних вызовов FFmpeg на нарезку кадров | Встроенные `--still`, `--contact-sheet` (3×3 с HUD) и `--cuts` на чистом Rust |
| 4 | Паддинг 256 байт в `wgpu` | `854×480×4 = 3416 B` не кратно 256 → построчный depad | `--draft` = `960×540` (`3840 B = 15×256`), финал = `1920×1080` (`7680 B = 30×256`); построчный depad только при несовпадении |
| 5 | Простой GPU и лишние аллокации | Потеря 50–70% FPS и фрагментация памяти | Triple buffering (`RING_SIZE = 3`), отдельные `uniform_main`/`uniform_shadow`, пул буферов через `crossbeam-channel::bounded(4)` |
| 6 | Отсутствие GPU или FFmpeg на хосте | Нет `libvulkan.so.1` (как на NixOS) или `ffmpeg` в `PATH` | Подкоманда `doctor`, fallback на `FallbackAdapter` (`lavapipe`), работа PNG-инспекции без FFmpeg |
| 7 | Гамма и дробные длительности MP4 | Двойная sRGB-конверсия; 1 kHz clock сдвигает клипы @ 24 fps | Целочисленные кадры, `-movie_timescale (fps*1000)`, теги `bt709`, `Rgba8Unorm`, проверка через `ffprobe` |
| 8 | Узкое горлышко пайпов в `postprod` | 1080p60 RGBA туда-обратно ≈ 1 ГБ/с по pipe + PCIe | Двойной ring-buffer (upload + readback), даунскейл в FFmpeg для `--draft`, для простых 2D-фильтров — альтернатива `ffmpeg + libplacebo` |
| 9 | Кривой масштаб и pivot у `.glb` | Чужая модель высотой 100 м или висящая в воздухе | `height` + `anchor = "bottom_center"` + `inspect-glb` с выводом AABB |
| 10 | Кросс-сборка `mlua` (C++ Luau) и размер бинаря | Большая матрица C++ и раздутый `target/` | Нативные раннеры CI, per-OS бэкенды `wgpu`, `debug = 0` для зависимостей, `lto = "thin"`, `strip = "symbols"` |

---

## Оптимальный стек библиотек и инструментов

| Назначение | Крейт | Почему именно он (и что **не** берём) |
|---|---|---|
| GPU-ядро | `wgpu 31.0.1` (`default-features = false`, per-OS backend) | Единый бэкенд без `winit`/`gles`/`webgl`; в v31 встроен `parking_lot` |
| Валидация WGSL | `naga 31.0.1` (`wgsl-in`) | Уже в дереве зависимостей `wgpu` (0 лишней компиляции), CPU-валидация без GPU |
| Executor | `pollster 1.0.3` | Минимальный блокирующий executor вместо тяжёлого `tokio` |
| Математика / буферы | `glam 0.34.3` + `bytemuck 1.25.2` | SIMD-типы и zero-copy кастинг в GPU-буферы |
| Скриптинг и песочница | `mlua 0.12.3` (`luau`) | Vendored Luau, нативный 3D `vector`, `sandbox(true)`, `set_memory_limit`, `set_interrupt` |
| CLI и формат | `clap 4.6.10`, `anyhow 1.0.105`, `serde 1.0.230`, `serde_json 1.0.157` | Строгий CLI и детерминированный `--json` для агентов |
| Очереди и потоки | `crossbeam-channel 0.5.17` | Bounded backpressure в FFmpeg; для пула VM в `v1.0` — `std::thread::scope` (без `rayon`) |
| PNG / ресайз / HUD | `png 0.18.1` + `fast_image_resize 6.2.0` (`only_u8x4`) + `font8x8 0.3.1` | Без тяжёлого `image` (default features) и FreeType/`fontdue` |
| 3D-ассеты (`v0.2`) | `gltf 1` (`import`, `utils`, `names`) | Стандарт для `.glb` без лишних фич |

### Инструменты разработки и экономичной сборки
- **Компилятор:** Rust Edition `2024`, `rust-version = "1.88"` (под `mlua 0.12.3`), локально `rustc 1.100.1`.
- **Линкер и параллелизм:** `lld` (`-fuse-ld=lld`) + `jobs = 4` в `.cargo/config.toml` — быстрая линковка и низкая нагрузка на CPU.
- **Профили:** `debug = "line-tables-only"` (свой код), `debug = 0` (зависимости) в `dev`; `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`, `panic = "abort"` в `release`.
- **Рекомендуемые доп. инструменты для CI / NixOS:** `flake.nix` (`ffmpeg`, `vulkan-loader`, `mesa`, `mold`, `cargo-nextest`), `sccache`, `cargo-dist`.
