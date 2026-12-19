# План MVP `mg-render` (`v0.1`)

> **Статус:** ✅ Выполнено (`v0.1`, актуальная версия `v0.1.3`).

**Цель:** кроссплатформенный headless 3D motion-guide движок на Rust + `wgpu` + `Luau`, созданный специально под **ИИ-агента (skill)**. Полностью закрывает сценарий [`cpp-motion-guide`](https://github.com/cth9191/cpp-motion-guide) (3D-превиз, камеры, склейки, 5 пассов для AI-видео), но работает на Linux/macOS/Windows без компилятора C++ и с визуальным фидбэком в 1–2 PNG-файла.

**Вне скоупа MVP:** `.glb`-ассеты (`v0.2`), `postprod`-режим (`v0.3`), скелеты/PBR, двойной формат сцен `JSON + Lua`.

---

## Главные принципы (под ИИ-скил)

1. **Один формат сцены — Luau.** Таблица Luau заменяет и декларативный конфиг (`shots`, `fps`, `frames`), и процедурный код (геометрия, траектории, анимация).
2. **Визуальный фидбэк без чтения MP4.** Встроенные `--still`, `--contact-sheet` (3×3 с таймкодами) и `--cuts` (парная полоса кадров по обе стороны каждой склейки) работают на чистом Rust **даже без FFmpeg**.
3. **Fail-fast валидация и песочница.** `sandbox(true)`, лимит RAM (64 МБ), лимит времени/шагов на кадр (`set_interrupt`), лимит треугольников (`2_000_000`), и проверка встроенного WGSL через `naga`.
4. **Структурированный CLI.** Флаг `--json` на всех подкомандах, читаемые ошибки `path:line: message` (с подсказками при типичных ошибках LLM в Luau), предсказуемые коды выхода.
5. **Экономия диска и CPU при разработке.** `jobs = 4`, линкер `lld`, `debug = "line-tables-only"` для своего кода, `debug = 0` для зависимостей, сборка только нативного бэкенда `wgpu` (`vulkan` на Linux, `metal` на macOS, `dx12` на Windows).

---

## Архитектура

```text
scene.luau
   │
   ▼  (mlua + Luau sandbox, 64 MiB, 500 ms/frame interrupt)
SceneData { camera, sky, Vec<Triangle> }   ← переиспользуется между кадрами
   │
   ▼  (wgpu 31 headless, vertex pulling из storage buffer, reversed-Z)
preview.wgsl  ──► 5 пассов: guide | wire | depth | matte | clean
   │
   ▼  (Ring = 3 staging-буфера, выравнивание 256 B → zero-copy для 960×540 и 1920×1080)
   ├──► inspect.rs (PNG --still, 3×3 --contact-sheet, --cuts, bitmap HUD 8×8)
   └──► video.rs   (bounded(4) writer-поток → ffmpeg rgba → libx264 bt709 → ffprobe)
```

---

## Этапы реализации

### ✅ Этап 1.1 — Каркас CLI, окружение и Headless GPU
- [x] `Cargo.toml` (`edition = "2024"`, `rust-version = "1.88"`, локальная сборка на системном `rustc 1.100.1`), `.cargo/config.toml` (`jobs = 4`, `lld`).
- [x] `mg-render doctor [--json]` — проверяет GPU/backend (приоритет `HighPerformance`, явный fallback на `FallbackAdapter` / `lavapipe`), наличие `libvulkan.so.1`, `ffmpeg`, `ffprobe`, энкодер `libx264` и печатает точные подсказки (включая NixOS).
- [x] Offscreen-рендер в текстуру `Rgba8Unorm` + `Depth32Float` без оконной системы (`winit`).

### ✅ Этап 1.2 — Единый 3D-пайплайн с 5 пассами
- [x] Immediate-mode triangle streaming: плоский массив `Triangle` (48 байт, строгое выравнивание 16 байт под WGSL) в динамическом `STORAGE`-буфере → **1 draw call** на основной проход + отдельный проход плоских теней.
- [x] Два отдельных uniform-буфера (`uniform_main` и `uniform_shadow`) и два bind group, чтобы запись внутри одного `CommandEncoder` не перезаписывала константы тени.
- [x] Один шейдер `src/shader/preview.wgsl`:
  - `guide` — направленный свет, полусферический ambient, туман глубины, градиент неба, проекционные тени на `y = 0.004`.
  - `wire` — anti-aliased барицентрическая сетка (`@interpolate(linear)` + `fwidth`) с hidden-line removal.
  - `depth` — нормализованная карта глубины (под ControlNet / video-to-video).
  - `matte` — плоские ID-цвета по семантическим группам (`GROUND`, `SET`, `PROP`, `LEAD`, `SECOND`, `CROWD`, `FX`, `BACKDROP`).
  - `clean` — окружение без актёров/пропов/FX (`group` 2..=10 пропускаются, плюс `beat.clean = true`).
- [x] Triple buffering (`RING_SIZE = 3`) для readback.
- [x] Разрешения, кратные 256 байт на строку (zero-copy срез без построчного depad):
  - Full HD: `1920×1080` (`7680 B = 30 × 256`).
  - `--draft`: `960×540` (`3840 B = 15 × 256`, точные 16:9).

### ✅ Этап 1.3 — Песочница Luau, `validate`, `info`, `new`
- [x] `mlua 0.12.3` с фичей `luau` (vendored Luau, нативный 3D `vector`).
- [x] **Порядок инициализации:** все глобалы (`GROUND..BACKDROP`, `vec`, `rx/ry/rz`, `frame`, `clamp`, `sat`, `mix`, `smoothstep`, `ease_in_out`, `noise`, `ink`, `rgb`) регистрируются **до** `lua.sandbox(true)`.
- [x] Лимиты: `set_memory_limit(64 MiB)`, `set_interrupt` (500 мс / 500 000 прерываний на кадр).
- [x] `LuaScene` (оба стиля вызова: простой `box(pos, size, color)` и frame-based `box(frame, local_pos, size, color, rot?, top?, shear?)`): `camera`, `sky`, `group`, `shadows`, `tri`, `quad`, `box`, `ball`, `tube`, `beam`, `ground`.
- [x] Контракт сцены: `{ fps = 24, shots = { { name = "...", frames = 48, stage = function(scene, beat) ... end } } }` — всё строго в целых кадрах.
- [x] Команды: `validate` (проверяет WGSL через `naga`, компилирует Luau, прогоняет первый и последний кадр каждого шота), `info` (точные диапазоны кадров и склейки), `new` (шаблон сцены).

### ✅ Этап 1.4 — Инспекция для ИИ, FFmpeg-пайп и AI Skill
- [x] `src/inspect.rs` (без FFmpeg): `png 0.18` (`Compression::Fast`) + `fast_image_resize 6.2` (`only_u8x4`) + `font8x8 0.3`:
  - `--still <frame>` — один PNG-кадр.
  - `--contact-sheet` — сетка 3×3 (`1440×810` PNG, HUD с шотом, кадром, таймкодом, `lens_mm`). Включается автоматически при `--draft` (если не указан `--still`).
  - `--cuts` — вертикальная полоса всех склеек (`OUT` слева / `IN` справа с разделителем).
- [x] `src/video.rs`:
  - Отдельный writer-поток с `crossbeam-channel::bounded(4)` и возвратом использованных `Vec<u8>` (0 аллокаций в цикле).
  - Сырой поток `-pix_fmt rgba` (без CPU-конвертации в RGB24), явные теги `bt709`, автоподстановка `-movie_timescale (fps * 1000)` при `(frames * 1000) % fps != 0`, `-preset ultrafast -crf 22` для `--draft` и `-preset fast -crf 14` для финала.
  - Валидация готового MP4 через `ffprobe` (`h264`, размеры, число кадров, `bt709`), атомарное переименование временного файла, JSON-манифест рядом с выводом.
- [x] `examples/starter.luau` (2 шота, 96 кадров @ 24 fps) и `examples/alpine.luau` (120 кадров @ 24 fps, процедурный самолёт над хребтами).
- [x] `skill/SKILL.md` и `skill/references/luau-api.md` — готовый скил для ИИ-агента с рабочим циклом и памяткой по синтаксису Luau.

---

## ✅ Критерий готовности (Definition of Done)

- [x] `cargo check` и `cargo test` проходят без ошибок (проверка размеров GPU-структур, `naga`-валидация WGSL, песочница Luau против бесконечного цикла и OOM, валидация обоих примеров).
- [x] `target/` остаётся компактным (без гигабайтных DWARF-символов в зависимостях).
- [x] `mg-render doctor --json` находит Vulkan-адаптер (GPU или `lavapipe`), `ffmpeg`, `ffprobe`, `libx264`.
- [x] `mg-render render examples/starter.luau --draft --contact-sheet --cuts` создаёт валидный MP4 (`ffprobe` OK), `sheet.png` и `cuts.png`.
- [x] Все 5 пассов (`guide`, `wire`, `depth`, `matte`, `clean`) на `examples/alpine.luau --still 60` визуально корректны (правильная ориентация кадра, читаемые HUD-подписи, чёткая сетка, гладкая глубина, различимые ID-маски).
