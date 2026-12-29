# Динамический трекер: `mg-render` vs `fframes` vs `bloodshot`

> **Назначение:** живой документ для отслеживания реального состояния `mg-render` по сравнению с [`dmtrKovalenko/fframes`](https://github.com/dmtrKovalenko/fframes) и [`anomalyco/bloodshot`](https://github.com/anomalyco/bloodshot), фиксации пробелов (включая скрытые баги в коде) и контроля выполнения плана по обходу обоих конкурентов.
>
> **Правило честности:** статусы ставятся **по фактическому коду и тестам**, а не по README или планам в `docs/PLAN-*.md`. Пока фича не работает end-to-end и не проверена тестом — она не помечается как `✅`.

---

## 0. Текущий срез (Snapshot Metadata)

| Поле | Значение |
| --- | --- |
| **Дата последней проверки** | `2026-12-29` |
| **Базовый коммит `mg-render`** | `337ed31` (`main`, поверх `v1.0.0` + v2 + v3) |
| **Размер release-бинарей** | `mg-render`: `11.93 МБ` (`11,931,376 B`) · `mg-studio`: `12.13 МБ` (`12,127,536 B`) — актуальные сборки |
| **Тесты в репозитории** | `148` тестов (`89` unit + `59` pixel/integration, все зелёные) |
| **Встроенные WGSL-пресеты** | `20` в коде и в `target/release/mg-render` (`15` standalone + `5` `[render-only]` G-buffer) |
| **Референс `fframes`** | `dmtrKovalenko/fframes` (Rust 2024, `svgr!`, Skia/`tiny-skia`, `fframes-editor` WASM/React, MIT core + GPL для `h264`) |
| **Референс `bloodshot`** | `anomalyco/bloodshot` (Blood lang, `~5 МБ`, MetalRT path tracing, Sparse SDF `1024³`, BS.1770-4, BeatGrid, shard render, MIT, `v0.1.x`) |
| **Общий счёт (из 50)** | `mg-render`: **`41/50`** · `fframes`: **`33/50`** · `bloodshot`: **`34/50`** · Цель после P3: **`48/50`** |

### Как обновлять этот файл (короткий ритуал)

При завершении любой фазы или задачи:
1. Запустить блок самопроверки из [раздела 7](#7-команды-самопроверки-для-обновления-среза).
2. Переключить чекбоксы `[ ] → [x]` в разделах [3](#3-журнал-реальных-багов-и-расхождений-в-текущем-коде) и [4](#4-план-улучшений-чтобы-превзойти-конкурентов).
3. Обновить баллы в [разделе 1](#1-живая-таблица-оценок-scorecard) и статусы в [разделе 2](#2-матрица-сравнения-по-функциям).
4. Обновить дату/коммит/метрики выше и **добавить новую строку** в [раздел 6 (История срезов)](#6-история-срезов-changelog-трекера).

**Обозначения статусов:**
- `✅` — реализовано end-to-end и проверено
- `🟡` — частично / есть ограничения, заглушка или баг
- `🔴` — отсутствует / заметно уступает лидеру
- `⏳` — запланировано в текущей дорожной карте
- `🚫` — осознанный Non-Goal (не делаем, см. [раздел 5](#5-осознанные-non-goals-и-границы))

---

## 1. Живая таблица оценок (Scorecard)

Шкала `0–5` (субъективно-инженерная, опирается на матрицу ниже).

| # | Направление | `mg-render` сейчас | `fframes` | `bloodshot` | Лидер сейчас | Цель `mg-render` | Фаза закрытия |
| :---: | --- | :---: | :---: | :---: | --- | :---: | :---: |
| 1 | **AI/Agent Safety & DX** (песочница, zero-compile, JSON, skills) | **5** | 3 | 3 | `mg-render` | **5** | удерживать |
| 2 | **Кроссплатформенность, CI и лицензия** (Linux/macOS/Win, MIT) | **5** | 3 | 2 | `mg-render` | **5** | удерживать |
| 3 | **Скорость итерации, кэш и кодирование** | **5** | 4 | 4 | **`mg-render`** | **5** | удерживать |
| 4 | **Control Passes, QA и постобработка** | **5** | 2 | 2 | `mg-render` | **5** | удерживать |
| 5 | **Аудио, BeatGrid и мастеринг** | **5** | 3 | 4 | **`mg-render`** | **5** | удерживать |
| 6 | **2D / SVG / типографика и субтитры** | **3** | **5** | 3 | `fframes` | **5** | `P1-1` (`cosmic-text`, `+2`) |
| 7 | **Видео-слои и композитинг в сцене** | **4** | **4** | 3 | паритет с `fframes` | **5** | `P3` (`+1`) |
| 8 | **3D-рендер, освещение и материалы** | **3** | 2 | **5** | `bloodshot` | **4** | `P2-4` (`+1`) |
| 9 | **3D-геометрия, ассеты и анимации** | **3** | 2 | **5** | `bloodshot` | **4** | `P3-2` (`+1`) |
| 10 | **Интерактивное превью, редактор и масштаб** | **3** | **5** | 3 | `fframes` | **5** | `P1-3` (`+1`), `P3-1` (`+1`) |
| | **ИТОГО** | **`41 / 50`** | **`33 / 50`** | **`34 / 50`** | **`mg-render` (+7)** | **`48 / 50`** | — |

**Прогноз динамики по фазам:**
- Сейчас (`337ed31`): **`32 / 50`**
- После **`P0`** (фиксы багов и синхронизация): **`34 / 50`** *(паритет с `bloodshot`, обход `fframes` по счёту)*
- После **`P1`** (2D, видео-слои, звук в `mg-studio`, `--shard`): **`42 / 50`** *(уверенно выше обоих)*
- После **`P2`** (материалы PBR, UV-текстуры `.glb`, glTF-аним, `--still --pathtrace`): **`45 / 50`**
- После **`P3`** (web/WASM-превью, motion blur/history, расширенный SDK): **`48 / 50`**

---

## 2. Матрица сравнения по функциям

| Функция / подсистема | `mg-render` | `fframes` | `bloodshot` | Критерий «превзойти обоих» (Definition of Done) |
| --- | :---: | :---: | :---: | --- |
| **Язык сцен** | ✅ Luau (`sandbox`, 0-compile, `64 MiB`) | 🟡 Rust (нужна компиляция, нет sandbox) | 🟡 Blood (компиляция, мало в LLM, нестабильный `v0.1.x`) | Оставить Luau + опц. типизированные `.luau` подсказки и проверки в `validate` |
| **Размер бинаря** | ✅ `11.7 МБ` (цель ≤ `18 МБ` с `rich-2d`) | 🔴 Skia + FFmpeg | ✅ `~5 МБ` | Базовый headless-профиль без тяжёлых feature ≤ `12–14 МБ` |
| **Лицензия с H.264** | ✅ MIT (внешний `ffmpeg`) | 🔴 GPL при `h264` (`libav-agree-gpl`) | ✅ MIT | Сохранить чистый MIT без `ffmpeg-sys` |
| **Headless Linux / Docker / CPU fallback** | ✅ `wgpu` + pure-Rust `--cpu-raster` | ✅ `tiny-skia` CPU | 🟡 Нужны `/dev/dri` + EGL, Win экспериментальный | Полный паритет фич там, где физически возможно, честные теги для GPU-only |
| **Control Passes (AI/ControlNet)** | ✅ 7 пассов + `--data-lossless` | 🔴 нет | 🔴 нет | Сохранить абсолютную чистоту `depth`/`matte`/`normal`/`edge` |
| **Визуальный и темпоральный QA** | ✅ `OcclusionProbe`, `TemporalAuditor`, `diff`, `--cuts`, `--quad-view` | 🔴 нет | 🟡 базовый CLI | Единый JSON-отчёт QA по видео + аудио + 2D safe-area |
| **Трекер и цветокоррекция** | ✅ `track` (LK 1/2pt), `sample` (OKLab), `.cube` LUT, `--mask`, `--wipe`, 20 пресетов | 🟡 Skia-шейдеры | 🟡 2D-композитинг | Маркировка G-buffer пресетов + `--generate` + `prev_tex` history |
| **GPU-кодирование / NV12** | ✅ `cs_nv12_pack` + GPU premultiplied overlay-композит (`zero_copy_readback: true` с `overlay-2d`) | 🟡 VideoToolbox/NVENC | ✅ быстрый Metal/Vulkan | Сохранить zero-copy NV12 и для переходов |
| **Контент-адресный кэш шотов** | ✅ `--cache` с муксингом аудио, `transition_sha256`, хэшем `.cube` LUT и `first`/`mid`/`last` deps | 🟡 compile-time SVG | ✅ детерминированные чанки | Поддержка multi-pass `--cache` при спросе |
| **Распределённый рендер** | ✅ `--shard I/N` + `mg-render concat` (с опциональным `--audio-scene`) | 🔴 нет | ✅ multi-machine shards | Готово на Linux/macOS/Windows |
| **Аудио-миксер + auto-ducking** | ✅ pure-Rust (`voice`/`music`/`sfx`, 4 кривые, сохраняется в `--cache` и `concat`) | 🟡 есть, но бывают баги с muted/артефактами | ✅ встроенный | Прокачать живой playback в `mg-studio` |
| **BS.1770-4 (LUFS/True Peak) + BeatGrid** | ✅ `loudness.rs` + `bpm`/`beat_offset`/`at_beat` | 🔴 нет встроенного LUFS | ✅ BS.1770-4 + 120 BPM BeatGrid | Добавить авто-маркеры `audio_pop`/`cut_off_beat` на таймлайн |
| **Переходы между шотами** | ✅ `crossfade`, `wipe`, `dip_black`, **реальный GPU `wgsl`** (`GpuTransitionRunner`) | ✅ программные | ✅ программные | Готово на GPU (+ fallback crossfade на CPU) |
| **SVG-движок** | 🟡 `roxmltree` + `tiny-skia` (+ **дуги `A/a`, `<linearGradient>`/`<radialGradient>`, `<clipPath>`**; без `<text>`/фильтров) | ✅ полный SVG (Skia + `svgr!`) | 🟡 2D primitives | Опц. feature `rich-2d` на **`resvg`** (если понадобятся фильтры/`<text>`) |
| **Типографика / текст** | 🟡 `ab_glyph` (нет shaping, RTL, emoji, CJK fallback) | ✅ Skia shaping (нюансы Thai/Lao) | 🟡 базовая | Опц. feature `rich-2d` на **`cosmic-text`** (полный shaping, RTL, fallback, emoji) |
| **Субтитры** | ✅ `.srt`/`.vtt`/word-JSON + karaoke | ✅ + `subtitles.fframes.studio` | 🟡 вручную | Плюс авто-проверка safe-area/overlap и переносимости стилей |
| **Видео-клипы в сцене (`<video>`)** | ✅ `ui:video(path, opts)` (`cover`/`contain`/`stretch`, `radius`, `loop`, `trim_start`, `duration`, `playback_rate`, bounded-кэш без утечек FD) | ✅ есть (но бывают утечки декодеров) | 🟡 композитинг | Опц. 3D UV video-screen текстуры |
| **PBR / освещение** | ✅ GGX+IBL + per-instance `material = { roughness, metallic, ao, emissive }` в `InstanceData.flags` (80 B!) + 8-tap Vogel PCF на GPU и CPU | 🟡 Skia-шейдеры | ✅ MetalRT OpenPBR, SSS, дисперсия, DOF | Добавить опц. `--still --pathtrace` |
| **`.glb` текстуры и анимации** | 🟡 **per-triangle UV-сэмплинг PNG `baseColorTexture` + stateless glTF TRS-анимации (`anim`, `time`, `O(1)` seek)**; без GPU texture-atlas/скиннинга/morph/Draco | 🔴 базовые 3D | ✅ SDF/procedural | При спросе — GPU texture-atlas и skeletal skinning |
| **Процедурная геометрия / SDF** | 🟡 `lathe`/`extrude`, particles, `sdf-raymarch` (G-buffer) | 🔴 SVG-ориентирован | ✅ Sparse SDF `1024³` | Опц. разовый bake SDF→Mesh (`128³`) при загрузке сцены |
| **Live-preview плеер** | 🟡 `mg-studio`: рекурсивный watcher + `AssetRegistry` deps, маркеры шотов, `R` Export MP4, waveform; **нет живого звука (`cpal`)** | ✅ Skia-плеер + таймлайн | 🟡 CLI + `--set` | Добавить опциональный `cpal` и панель QA-маркеров |
| **Web / WASM-редактор** | 🔴 нет | ✅ `fframes-editor` (React/ReScript/WASM) | 🔴 нет | Опц. лёгкий WASM-плеер `mg-core` (после стабилизации P1–P2) |
| **Онбординг / шаблоны / skills** | ✅ 5 шаблонов, 5 skills, `mg-render skills`, `doctor`, `capabilities`, `cargo-dist`, Nix | ✅ `cargo-fframes`, `fframes.studio`, `npx skills add` | 🟡 README + CLI | Поддерживать актуальность доков |

---

## 3. Журнал реальных багов и расхождений в текущем коде

Эти пункты найдены при аудите `337ed31` и должны быть закрыты в первую очередь (`P0`):

- [x] **`BUG-1`:** Реализован реальный GPU `TransitionKind::Wgsl` ([src/gpu/transition.rs](../src/gpu/transition.rs)) + валидация обязательного `shader` при парсинге.
- [x] **`BUG-2`:** `run_cached_render` теперь микширует и муксит `audio_mix` после `concat_mp4_segments` и заполняет `audio_audit`.
- [x] **`BUG-3`:** `shot_cache_key` включает `transition_sha256` (тип, кадры, SHA-256 WGSL-шейдера); снят запрет на кэширование сцен с переходами.
- [x] **`BUG-4`:** `run_cached_render` пре-оценивает `first`/`mid`/`last` каждого шота для `deps_hash` и хеширует реальные байты `.cube` LUT (`data_rgba8`, `domain_min`/`max`, `mix`, `space`).
- [x] **`BUG-5`:** Добавлен `GpuOverlayCompositor` ([src/gpu/overlay_comp.rs](../src/gpu/overlay_comp.rs)) перед `cs_nv12_pack` — `zero_copy_readback: true` сохранён на сценах с `overlay-2d`.
- [x] **`BUG-6`:** `FileWatcher` в `mg-studio` стал рекурсивным (до глубины 8, пропуск `.git`/`target`/`renders`/`node_modules`) + следит за `registry.dependency_paths()`.
- [x] **`BUG-7`:** `PostPreset::requires_gbuffer()` вычисляется прямо по WGSL, выводится `[render-only]` в `presets`, `gbuffer_presets` в `capabilities --json`.
- [x] **`BUG-8`:** Починен критический баг `uniforms_for_pass` ([backend.rs:221](../src/commands/render/backend.rs#L221) затирал бит `PBR`); добавлен per-instance `PbrMaterial` (0 байт роста `InstanceData`) и 8-tap rotated Vogel disk PCF в CPU [shadow_map.rs](../src/cpu_raster/shadow_map.rs).
- [x] **`DOC-1`:** `target/release/mg-render` и `target/release/mg-studio` пересобраны (20 пресетов, `11.81 МБ` / `11.99 МБ`).
- [x] **`DOC-2`:** Обновлены [README.md](../README.md) и [README.ru.md](../README.ru.md) под v2/v3, `P0`, `--shard`/`concat`, `skills`, 20 пресетов и 144 теста.

---

## 4. План улучшений, чтобы превзойти конкурентов

### Фаза `P0` — Стабилизация, честность и нулевой техдолг (`1–3 дня`, `0` новых зависимостей)
*Цель: `32 → 34 / 50`. Закрывает все скрытые баги и синхронизирует бинарь/доки.*

- [x] **`P0-1` (`BUG-2/3/4`, vs `bloodshot`):** Довести `--cache` до 100% эквивалентности полному рендеру:
  - муксить `audio_mix` после `concat_mp4_segments` (при `Guide` и `!no_audio`);
  - добавить `transition_sha256` в `shot_cache_key` ([cache.rs](../src/commands/render/cache.rs));
  - хешировать реальные байты `.cube` LUT вместо `ip.lut.is_some()`;
  - пре-оценивать минимум `first`/`mid`/`last` каждого шота (плюс опция полного обхода при `--all-frames`).
  - *Файлы:* `src/commands/render/mod.rs`, `src/commands/render/cache.rs`, `tests/pixel_regression/v3_features.rs`.
  - *Приёмка:* тест `p0_cache_preserves_audio_and_invalidates_transition` зелёный.
- [x] **`P0-2` (`BUG-1`, vs `fframes`/`bloodshot`):** Реализовать настоящий `TransitionKind::Wgsl` (передача `prev_tex` + `src_tex` + `u.progress`) — с валидацией через `naga`/`shader_abi`.
  - *Файлы:* `src/gpu/transition.rs`, `src/commands/render/pipeline.rs`, `src/lua_rt/mod.rs`.
  - *Приёмка:* тест `p0_wgsl_transition_requires_shader_and_executes_on_gpu` зелёный.
- [x] **`P0-3` (`BUG-6`, vs `fframes`):** Перевести `FileWatcher` в `mg-studio` на список реальных зависимостей из `AssetRegistry` (+ рекурсивный обход `self.root` для новых файлов).
  - *Файлы:* `crates/mg-studio/src/main.rs`.
- [x] **`P0-4` (`BUG-7`, `DOC-1`, `DOC-2`):**
  - добавить `PostPreset::requires_gbuffer()` ([presets.rs](../src/postprod/presets.rs)), выводить `[render-only]` в `mg-render presets` и `gbuffer_presets` в `capabilities --json`;
  - пересобрать `cargo build --release --workspace`;
  - актуализировать `README.md` и `README.ru.md`.
  - *Приёмка:* тест `p0_presets_and_capabilities_flag_gbuffer_presets` зелёный.
- [x] **`P0-5` (`BUG-5`):** Перенести композит `overlay-2d` (alpha-over текстуры) на GPU **до** `cs_nv12_pack`, чтобы не терять zero-copy NV12 readback на сценах с титрами/субтитрами.
  - *Файлы:* `src/gpu/overlay_comp.rs`, `src/gpu/renderer.rs`, `src/commands/render/pipeline.rs`, `src/commands/render/mod.rs`.
  - *Приёмка:* тест `p0_gpu_overlay_keeps_zero_copy_nv12` зелёный (`zero_copy_readback: true`).

---

### Фаза `P1` — Обогнать `fframes` в 2D, видео-слоях, Studio и масштабировании (`1–3 недели`)
*Цель: `34 → 42 / 50`. Закрывает все главные причины выбрать `fframes` вместо `mg-render`.*

- [~] **`P1-1` (vs `fframes`, SVG-часть сделана без новых крейтов):**
  - [x] pure-Rust SVG в [svg.rs](../src/overlay/svg.rs): дуги `A`/`a` (SVG spec F.6.5), `<linearGradient>`/`<radialGradient>` (`url(#id)`), `<clipPath>` (`Mask`). Тест `renders_gradients_arcs_and_clip_path` зелёный;
  - [ ] опциональная feature **`rich-2d`** (`cosmic-text` для сложного shaping/RTL/CJK/emoji fallback и опциональный `resvg`).
- [x] **`P1-2` (vs `fframes`):** **Видео-слои внутри сцены** (`ui:video(path, opts)`):
  - stateless `O(1)` seek через `decode_single_frame` + bounded FIFO-кэш (`16` кадров, гарантированно без утечки FD);
  - `trim_start`, `duration`, `loop`, `playback_rate`, `fit = "cover"|"contain"|"stretch"`, `opacity`, `radius` (скруглённая маска), sandbox-проверки и `record_dependency_file`.
  - *Файлы:* `src/overlay/mod.rs`, `src/overlay/layout.rs`, `src/overlay/luau.rs`, `src/video/mod.rs`.
  - *Приёмка:* тест `p1_ui_video_overlay_pip_renders_and_isolates_control_passes` зелёный (`guide` показывает PiP, `matte` чистый).
- [~] **`P1-3` (vs `fframes`, частично сделано):** **Апгрейд `mg-studio`:**
  - [ ] опциональное живое аудио-превью (`cpal` за feature) синхронно с `PLAY` и скраббингом;
  - [x] визуальные маркеры границ шотов на таймлайне;
  - [x] хоткей `R` для фонового экспорта MP4 (`mg-render render ...`).
  - *Приёмка:* `cargo build --release -p mg-render` по-прежнему не тянет `winit`/`cpal`.
- [x] **`P1-4` (vs `bloodshot`):** **Детерминированный shard-рендер (`--shard I/N` + `mg-render concat`):**
  - разбиение по шотам или диапазонам кадров (`--shard 1/2`, `--shard 2/2`, ...);
  - `mg-render concat` (проверка совпадения параметров, бесшовный `-c:v copy`, опциональный `--audio-scene`, `ffprobe` и `video_sha256`).
  - *Приёмка:* тест `p1_shard_render_concat_and_skills_install` зелёный.
- [x] **`P1-5` (DX, vs `fframes`):** Встроенный установщик AI-скиллов **`mg-render skills`** (7 markdown-файлов вшиты через `include_str!`, без Node/npx). *(Аналитический `ease_spring` уже доступен в `stdlib.rs`.)*

---

### Фаза `P2` — Сократить разрыв с `bloodshot` в 3D и VFX без потери скорости (`2–4 недели`)
*Цель: `42 → 45 / 50`. Сохраняет `wgpu` кроссплатформенность, `O(1)` seek и `200+ fps` основной режим.*

- [x] **`P2-1` (`BUG-8`, vs `bloodshot`):** **Честные per-material PBR-параметры:**
  - упакованы `(roughness, metallic, ao, emissive)` в 16 бит `InstanceData.flags` (`INST_FLAG_PBR = 4`) — **0 байт** роста GPU-структуры (осталась `80 B`);
  - Luau API `material = { roughness, metallic, ao, emissive }` в `ModelOpts` (`model`/`lathe`/`extrude`), исправлен сброс бита `PBR` в `uniforms_for_pass`;
  - паритет в [shading.rs](../src/cpu_raster/shading.rs) + фикс `flat_shading && !ctx.pbr` в [passes.rs](../src/cpu_raster/passes.rs) + **8-tap rotated Vogel disk PCF** в CPU [shadow_map.rs](../src/cpu_raster/shadow_map.rs).
  - *Приёмка:* тест `p2_per_material_pbr_pack_roundtrip_and_diff` зелёный.
- [x] **`P2-2` (vs `bloodshot`, zero-dep):** **UV-текстуры `.glb` и stateless glTF TRS-анимации:**
  - per-triangle UV-сэмплинг embedded PNG/data-URI `baseColorTexture` (`repeat` wrapping, `base_color_factor`, `vertex_colors`, fallback на средний цвет без `TEXCOORD_0`, **0 байт** роста `MeshTriangle`, полный GPU↔CPU паритет);
  - stateless playback glTF TRS-анимаций (`Linear`/`Step`/`CubicSpline`, автолуп `O(1)` seek) через `scene:model(path, pos, { anim = "walk", time = beat.time })` + `animations`/`animation_count` в `GlbMeta` / `inspect-glb`.
  - *Файлы:* `src/assets/glb.rs`, `src/assets/mod.rs`, `src/lua_rt/convert.rs`, `src/scene/primitives.rs`.
  - *Приёмка:* тест `uv_sampled_png_texture_and_stateless_trs_animation` зелёный. *(GPU texture-atlas и skeletal skinning — опциональный `P3`.)*
- [~] **`P2-3` (vs `bloodshot`, `--generate` готово):** **Опциональные режимы `postprod`:**
  - [x] `--generate --frames N --fps F --width W --height H` (генеративный WGSL/SDF без входного видео/PNG, поддерживает `--still`, MP4, `TemporalAuditor`, `--contact-sheet`). Тест `p2_postprod_generate_mode_still_and_mp4` зелёный;
  - [ ] опциональный темпоральный `prev_tex` (`Rgba16Float` history + авто-сброс на склейках + `--warmup N`) для motion blur, light trails и deflicker.
- [ ] **`P2-4` (vs `bloodshot`):** **Опциональный «фото-режим» `--still <N> --pathtrace`:**
  - лёгкий compute BVH path tracer на `wgpu` (работает на NVIDIA/AMD/Intel/Apple, не только MetalRT!) **только** для одиночных hero/lookdev/cover-кадров, не затрагивая основной `200+ fps` пайплайн.

---

### Фаза `P3` — Отрыв в своей категории (`45 → 48 / 50`, по реальному спросу)

- [ ] **`P3-1` (vs `fframes`):** Лёгкий **WASM-просмотрщик `mg-core`** (просмотр `.luau` сцен и шаринг ссылок прямо в браузере, без тяжёлого ReScript-редактора).
- [ ] **`P3-2` (vs `bloodshot`):** Разовый **SDF → Mesh bake (`64³–128³` Surface Nets)** при загрузке сцены — гладкие булевы формы как обычный `MeshId` со всеми 7 пассами и `--cpu-raster` паритетом.
- [ ] **`P3-3` (vs `fframes`):** **Ускоренная 2D-графика (`vello`)** за отдельной feature, если `tiny-skia`/`resvg` упрётся в тысячи анимированных кривых.
- [ ] **`P3-4`:** **Half-res SSGI** поверх `depth_tex` + `normal_tex` + color (stateless, 2–4 луча + bilateral blur).
- [ ] **`P3-5`:** **Опциональный Rust SDK** поверх `mg-render` lib-крейта для разработчиков, которым нужна статическая типизация сцен вместо Luau.

---

## 5. Осознанные Non-Goals и границы

Чтобы погоня за конкурентами не разрушила наши сильные стороны:
- `🚫` **MetalRT path tracing как основной рендер** — привязывает к Apple Silicon, ломает `200+ fps` и детерминизм GPU↔CPU.
- `🚫` **Sparse SDF `1024³` в рантайме** — гигабайты RAM/VRAM и второй несовместимый мир геометрии.
- `🚫` **Замена Luau на обязательную компиляцию Rust/Blood на каждую сцену** — убивает sandbox для AI-агентов и мгновенный цикл итераций.
- `🚫` **`skia-safe` и `ffmpeg-sys` в ядре** — раздувание бинаря, хрупкая линковка (особенно на Windows) и GPL-заражение для H.264.
- `🚫` **Последовательные симуляции огня/дыма по умолчанию** — ломают `O(1)` seek, `--still`, `--jobs` и `--cache`.
- `🚫` **Встроенные ML-модели** (Whisper, SAM 2, RIFE, Real-ESRGAN) — принимаем их выходы снаружи (`--mask`, `.srt`/`.vtt`/word-JSON).

---

## 6. История срезов (Changelog трекера)

| Дата | Коммит | Бинарь (`mg-render`) | Тесты | Пресеты (код / бинарь) | `mg-render` | `fframes` | `bloodshot` | Главное изменение |
| --- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | --- |
| `2026-12-29` | `337ed31` | `11.74 МБ` *(stale)* | `138` | `20` / `13` | **`32/50`** | `33/50` | `34/50` | Стартовый срез после v2+v3; выявлены `BUG-1..8` и `DOC-1..2` |
| `2026-12-29` | `337ed31+wip` | `11.81 МБ` | `144` | `20` / `20` | **`36/50`** | `33/50` | `34/50` | Закрыты `P0-1..5`, `BUG-1..8`, `DOC-1..2`, `P1-4`, `P1-5`, часть `P1-3` (маркеры + `R`), `P2-1` (per-material PBR + фикс `uniforms_for_pass` + CPU Vogel PCF) |
| `2026-12-29` | `337ed31+wip2` | `11.88 МБ` | `147` | `20` / `20` | **`40/50`** | `33/50` | `34/50` | `P1-2` (`ui:video` без утечек FD), `P2-3a` (`postprod --generate`), pure-Rust SVG (`A/a`, градиенты, `<clipPath>`) — всё с `0` новых Cargo-крейтов |
| `2026-12-29` | `337ed31+wip3` | `11.93 МБ` | `148` | `20` / `20` | **`41/50`** | `33/50` | `34/50` | `P2-2` (per-triangle UV-сэмплинг PNG `baseColorTexture` + stateless glTF TRS-анимации `anim`/`time`) — по-прежнему `0` новых Cargo-крейтов |

---

## 7. Команды самопроверки (для обновления среза)

```bash
# 1. Коммит, размеры бинарей и чистота дерева
git rev-parse --short HEAD
stat -c '%s %y %n' target/release/mg-render target/release/mg-studio
git status -s

# 2. Возможности и число пресетов (код vs собранный бинарь)
./target/release/mg-render capabilities --json
./target/release/mg-render presets --json | grep -c '"name"'
grep -c '^        name: "' src/postprod/presets.rs

# 3. Проверка ключевых точек BUG-1..8
grep -rn 'TransitionKind::Wgsl' src/ crates/
grep -n 'rough = \|metallic = ' src/shader/preview.wgsl src/cpu_raster/shading.rs
grep -n 'prefer_nv12' src/commands/render/mod.rs
grep -n 'read_dir' crates/mg-studio/src/main.rs

# 4. Полный гейт качества и число тестов
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```
