# План развития `mg-render` v3: лучшие идеи `bloodshot` и `fframes` + оптимизированные 3D/VFX-альтернативы

> **Стратегическая цель:** заимствовать самые сильные идеи [`anomalyco/bloodshot`](https://github.com/anomalyco/bloodshot) (настройки без правки сцены, `BeatGrid`, BS.1770-4, ранние CPU-проверки, выразительная картинка) и [`dmtrKovalenko/fframes`](https://github.com/dmtrkovalenko/fframes) (кэш 2D-блоков, LUFS-диагностика, удобное превью с waveform), **не ломая** инварианты `mg-render` и **без** тяжёлых тупиковых технологий (`MetalRT`, sparse SDF `1024³`, последовательные симуляции, `skia-safe`, `ffmpeg-sys`).

---

## 1. Инварианты и осознанные Non-Goals (защита от противоречий)

**Жёсткие инварианты (проверяются на каждой фазе):**
1. **Целочисленный таймлайн** (`frame` / `fps` → точный `nb_frames` в `ffprobe`) — единственный первичный клок.
2. **Stateless `O(1)` seek:** любой кадр `N` вычисляется независимо от кадра `N-1` (сохраняет `--still`, `--jobs`, `--cache`, детерминированный `video_sha256`).
3. **Песочница Luau** (`sandbox(true)`, `64 MiB` RAM, interrupt-лимит, нет произвольного I/O) и мгновенный цикл *правка → `validate` → кадр* без перекомпиляции.
4. **Чистые control-пассы:** `depth`, `matte`, `normal`, `edge` **никогда** не загрязняются 2D-оверлеями, субтитрами, `--guides`, пост-FX, частицами (если не задано явно), volumetric-дымом и аудио.
5. **Кроссплатформенный pure-Rust стек:** один `wgpu 31` бэкенд (Vulkan/Metal/DX12) + `--cpu-raster` fallback, без `libclang`, `skia-safe`, `ffmpeg-sys`, `egui-wgpu`.
6. **Без конфликтов CLI:** `--params` остаётся за WGSL `postprod` (`PostParams`); оверрайды Luau-сцены идут через **`--set key=value`**.
7. **Обратная совместимость:** все новые поля (`bpm`, `master`, PBR-свойства, эффекты) опциональны; существующие сцены и `gpu_struct_sizes_match_wgsl` (`Triangle` 48 B, `MeshTriangle` 64 B, `InstanceData` 80 B, `CameraUniforms` 160 B) не ломаются.

**Осознанные Non-Goals (отклоняем, чтобы не было конфликтов):**
- Язык Blood / компиляция каждого фильма в отдельный бинарь.
- `MetalRT` path tracing (завязан на Apple Silicon, ломает `100+ fps` и детерминизм шум/GPU↔CPU).
- Sparse SDF `1024³` (гигабайты RAM/VRAM, второй несовместимый мир геометрии).
- Последовательная физическая симуляция флюидов/огня по умолчанию (ломает `O(1)` seek, `--jobs` и `--cache`).
- `BeatGrid` как первичный клок вместо кадров (ломает `nb_frames`, точные склейки и работу с AI-видеомоделями).
- `skia-safe`, `ffmpeg-sys`, `egui-wgpu` (размер, сборка, конфликт с `wgpu 31` / MSRV `1.88`).

---

## 2. Отправная точка (что уже есть в проекте)

- `wgpu 31` + `naga 31` + `--cpu-raster` с паритетом по всем 7 пассам (`guide`, `wire`, `depth`, `matte`, `clean`, `normal`, `edge`).
- `InlinePostprod` ([src/gpu/postprod/inline.rs](../src/gpu/postprod/inline.rs)) **уже** поддерживает до `8` fullscreen-проходов, `half_size` ping-pong текстуры и опциональный G-buffer (`@binding(4) depth_tex` [`Rgba16Float`], `@binding(5) normal_tex`, `@binding(6) matte_tex`).
- `preview.wgsl` ([src/shader/preview.wgsl](../src/shader/preview.wgsl)) + `MeshTriangle` (64 B со свободными `_pad: [u32; 2]`) + `InstanceData` (80 B) + `2048²` shadow map (`--shadows map`).
- `build_primitive_mesh` ([src/assets/primitives.rs](../src/assets/primitives.rs)) с `push_flat_tri`/`push_smooth_tri` и автоматическим GPU instancing + `--cpu-raster`.
- Реализованные фазы v2 ([PLAN-V2.md](PLAN-V2.md)): `overlay-2d`, `audio-mix`, `mg-studio`, переходы, `--cache`, `capabilities`, 5 шаблонов `new --template`.

---

## 3. Дорожная карта по фазам

### Фаза 1 — Корректность и `bloodshot`-основа (`P0`, `0` новых зависимостей)

1. **Полный `deps_sha256` в контент-адресном кэше (критичный фикс!)**
   - **Проблема сейчас:** [src/commands/render/mod.rs](../src/commands/render/mod.rs) (строка ~328) хеширует только текст главного `.luau`, а [src/commands/render/cache.rs](../src/commands/render/cache.rs) (`shot_cache_key`) **не учитывает** транзитивные `include()`-файлы, `.glb`, SVG/PNG, `.srt`/`.vtt`, аудио-клипы, переходы, `--post-*` (шейдеры, `params.json`, `.cube` LUT) и `--set`.
   - **Решение:**
     - Записывать в `AssetRegistry` (и `OverlayAssets` / `audio_mix` / `postprod`) список фактически открытых файлов + их `SHA-256`.
     - В `shot_cache_key` включить: `deps_sha256`, `vars_sha256` (отсортированный `--set`), `post_sha256`, `transition_sha256`.
     - Добавить флаг `cache_hit_shots` / `cache_miss_shots` в `RenderReport` (`--json`).
   - **Приёмка:** правка любого `include()`-файла, `.glb`, `.srt`, `.wgsl`, аудио или `--set` гарантированно инвалидирует только затронутые шоты (или нужные проходы); старые ключи безопасно промахиваются.

2. **CLI `--set key=value` (параметризованные рендеры без правки `.luau`)**
   - **Файлы:** [src/cli.rs](../src/cli.rs) (`RenderArgs`, `ValidateArgs`, `InfoArgs`), [src/lua_rt/mod.rs](../src/lua_rt/mod.rs), [crates/mg-studio/src/main.rs](../crates/mg-studio/src/main.rs).
   - **Контракт:**
     - Повторяемый `--set key=value` (лимит: 64 пары, ключ `[A-Za-z_][A-Za-z0-9_]*`, значение до 256 байт).
     - Парсинг типа: `true`/`false` → `bool`, `0xRRGGBB` → `number` (цвет), число (`f64`, отказ от `NaN`/`Inf`) → `number`, иначе `string`.
     - В Luau доступно как read-only таблица `vars` (или `scene_vars("key", default)` хелпер в `stdlib.rs`) — не конфликтует с `postprod --params`.
     - Попадает в `RenderReport` (`vars`) и в `shot_cache_key`.
   - **Приёмка:** один и тот же `.luau` рендерится с разными `--set accent=0x00ffaa --set speed=1.5`, корректно проходя `validate`, `render --cache` и `mg-studio`.

3. **Производный `BeatGrid` поверх `frame`/`fps`**
   - **Файлы:** [src/lua_rt/mod.rs](../src/lua_rt/mod.rs), [src/lua_rt/stdlib.rs](../src/lua_rt/stdlib.rs), [src/audio_mix/mod.rs](../src/audio_mix/mod.rs).
   - **Контракт:**
     - Опциональные поля в корне сцены: `bpm` (`> 0`, например `120`), `beat_offset` (сек или кадры, default `0`), `beats_per_bar` (integer, default `4`).
     - Если `bpm` задан, в таблицу `beat` ([src/lua_rt/mod.rs](../src/lua_rt/mod.rs)) **аддитивно** добавляются:
       - `beat.bpm` — число;
       - `beat.beat` — номер доли (`f64`, непрерывный);
       - `beat.beat_index` — целая доля (`floor`);
       - `beat.bar` — номер такта (`floor(beat / beats_per_bar) + 1`);
       - `beat.beat_u` — фаза внутри текущей доли `[0, 1)`;
       - `beat.on_beat` — `true` на первом кадре каждой доли;
       - `beat.on_bar` — `true` на первом кадре каждого такта.
     - В `audio = { ... }` поддержать опциональный `at_beat = 8` (взаимоисключающий с `at`/`at_frame`; пересчитывается в `at_sec = beat_offset + at_beat * 60.0 / bpm` до микширования).
   - **Инвариант:** `frame`/`fps` остаются первичными; `BeatGrid` — чистая функция от `(frame, fps, bpm, beat_offset)`.
   - **Приёмка:** unit-тесты на нецелом соотношении (`128 BPM @ 24 fps`, `120 BPM @ 24 fps`), отсутствие регрессий на сценах без `bpm`.

4. **BS.1770-4 (LUFS + True Peak) и Audio QA**
   - **Файлы:** новый [src/audio_mix/loudness.rs](../src/audio_mix/loudness.rs) (~180–250 LOC pure Rust), интеграция в [src/audio_mix/mod.rs](../src/audio_mix/mod.rs) и [src/commands/render/mod.rs](../src/commands/render/mod.rs).
   - **Алгоритм:**
     - Двухкаскадный **K-weighting** фильтр (high-shelf + RLB high-pass биквады, коэффициенты под `48 kHz`).
     - Блочная громкость `400 ms` с шагом `100 ms` (75% overlap), абсолютный гейт `-70 LUFS` и относительный `-10 LU` → `integrated_lufs`, `short_term_max_lufs` (окно `3 s`), `loudness_range_lu` (LRA).
     - **True Peak** (`dBTP`) через 4× полифазную FIR-интерполяцию.
     - Опциональный блок в Luau: `master = { lufs = -14.0, true_peak_db = -1.0 }` — применяет скалярный gain (с потолком, чтобы не разгонять тишину), затем существующий `soft_limit` (остаётся защитой по умолчанию).
     - **Audio QA-отчёт** (`audio_audit` в `RenderReport` при наличии микса):
       - `integrated_lufs`, `short_term_max_lufs`, `true_peak_dbtp`, `dc_offset`, `clipping_samples`, `pop_count` (резкий межсэмпловый скачок `|s[i]-s[i-1]|` выше порога на границах/склейках), `silence_segments`.
       - Флаги `review_flags`: `audio_clipping`, `audio_pop`, `audio_dc_offset`, `audio_too_quiet`, `audio_too_loud`.
   - **Инвариант:** control-пассы (`depth`/`matte`/`normal`/`edge`) остаются строго silent.
   - **Приёмка:** unit-тесты на синтетическом синусе `-23 dBFS` (`≈ -23 LUFS` для 1 kHz / K-weighted эталона), детекция искусственного клиппинга, DC offset и щелчка (pop), отсутствие `NaN`.

---

### Фаза 2 — Ранние CPU-проверки и `fframes`-опыт (`P0–P1`)

1. **Расширение `validate --json` (ранний CPU QA в миллисекундах)**
   - **Файлы:** [src/commands/basic.rs](../src/commands/basic.rs), [src/lua_rt/mod.rs](../src/lua_rt/mod.rs), [src/overlay/layout.rs](../src/overlay/layout.rs).
   - **Новые проверки (нефатальные warnings + чёткий `kind`):**
     - **Overlay safe-area / overlap:** предупреждение, если `ui:panel`/`ui:text` выходит за границы кадра, за `5%` safe-area или два текстовых блока заметно перекрываются (за feature `overlay-2d`).
     - **Audio sanity:** проверка существования `src` в sandbox, `NaN`/`Inf` или экстремального `gain_db` (`> +24 dB`), некорректного `at_beat` без заданного `bpm`.
     - **Beat alignment:** если задан `bpm`, сообщать смещение границ шотов от ближайшей доли (например, `cut_off_beat > 1 frame`).
   - **Приёмка:** `validate` остаётся `< 30 ms` на типовых сценах и не меняет `schema_version: 1`.

2. **Кэш статических 2D-блоков в `overlay-2d`**
   - **Файлы:** [src/overlay/mod.rs](../src/overlay/mod.rs), [src/overlay/layout.rs](../src/overlay/layout.rs), [src/overlay/text.rs](../src/overlay/text.rs).
   - **Решение:**
     - Ограниченный по памяти LRU/FIFO-кэш (`64 MiB` потолок) для растеризованных SVG по `(sha256(markup), w, h, tint)` и статичных текстовых блоков/карточек по `(hash(text, font, size, color, style), max_w)`.
     - Простой флаг `dirty` при изменении сцены/hot-reload.
   - **Приёмка:** ускорение рендера роликов со статичными логотипами/титрами и стабильное потребление памяти на длинных роликах.

3. **Диагностика и waveform в `mg-studio` (без `egui-wgpu`)**
   - **Файлы:** [crates/mg-studio/src/main.rs](../crates/mg-studio/src/main.rs).
   - **Функции (минимальный pure-Rust слой поверх текущего `wgpu`/CPU blit):**
     - Полоска **waveform** на таймлайне, если в сцене есть `audio = { ... }` (1 пик на пиксель ширины, кэшируется при reload).
     - Компактная HUD-строка текущего кадра: `shot`, `frame/total`, `time`, `beat.bar:beat` (если задан `bpm`), `LUFS` (если есть микс), счётчик предупреждений `framing`/`occlusion`.
     - Проброс `--set key=value` в `mg-studio` и автоматический reload при изменении зависимостей (из `AssetRegistry`).
   - **Приёмка:** `cargo build --release -p mg-render` вообще не компилирует `winit` и зависимости `mg-studio`.

---

### Фаза 3 — Оптимизированный свет вместо `MetalRT` (`P1`, `0` новых зависимостей)

1. **Опциональный процедурный PBR / IBL в `preview.wgsl`**
   - **Ключевой инженерный трюк (0 байт роста структур!):**
     - В `MeshTriangle` ([src/scene/types.rs](../src/scene/types.rs)) уже есть `_pad: [u32; 2]` (64 B неизменны!).
     - Кодируем в `_pad[0]`: `pack4x8unorm` (`roughness`, `metallic`, `ao`, `emissive_strength`) + флаг `MESH_TRI_PBR` в `flags` (bit 1).
     - Для инстансов — опциональный `mat_id` или override через флаги `InstanceData` (80 B неизменны!).
     - В `CameraUniforms` — либо `settings.w` бит `shading_model` (`0` = классический Phong, `1` = GGX + Fresnel + процедурный IBL по текущим `horizon`/`zenith`/`sun_dir`).
   - **Luau API (аддитивно):** опционально `material = { roughness = 0.2, metallic = 0.8, emissive = 0.0 }` в `scene:box`/`ball`/`model` и `shading = "phong" | "pbr"` в сцене (default `"phong"` — 100% совместимость со старыми сценами).
   - **Паритет:** компактный GGX + аналитический sky-env портируется в [src/cpu_raster/shading.rs](../src/cpu_raster/shading.rs) (~70 LOC).
   - **Приёмка:** pixel-regression тесты на металл/керамику/матовый пластик, `gpu_struct_sizes_match_wgsl` зелёный, старые сцены визуально не меняются.

2. **GTAO + contact shadows поверх существующего G-buffer**
   - **Файлы:** новый встроенный шейдер `src/shader/presets/gtao.wgsl` + опциональный флаг `ao = true | { radius, strength }` в сцене (или `--post-preset gtao`).
   - **Как работает без лишних затрат:**
     - Читает **уже существующие** `@binding(4) depth_tex` (`Rgba16Float`) и `@binding(5) normal_tex` через `InlinePostprod` (`half_size` проход + 1 bilateral-blur/composite проход).
     - Дополнительно — короткие screen-space *contact shadows* вдоль направления солнца (`4–8` шагов по `depth_tex`).
     - **Полностью stateless (`O(1)` seek)** и применяется строго только к `guide`.
   - **Приёмка:** `< 1.0 ms` на 1080p (RTX 3060), заметный контакт под ногами/колёсами `.glb`, чистые `depth`/`matte`/`normal`/`edge`.

3. **Мягкие тени (upgrade `--shadows map`)**
   - **Файлы:** [src/shader/preview.wgsl](../src/shader/preview.wgsl), [src/cpu_raster/shadow_map.rs](../src/cpu_raster/shadow_map.rs).
   - **Решение:** заменить фиксированный `2×2` PCF на **rotated Vogel disk PCF / лёгкий PCSS** (8–12 тапов с `interleaved gradient noise` по экрану) в `--shadows map`, чтобы края теней мягко размывались по расстоянию от кастера без смены формата `Depth32Float`.

4. **Опциональные отражения (`SSR` / planar reflection)**
   - **Этап 3b (после GTAO):**
     - `ssr.wgsl` как встроенный G-buffer пресет (8–16 бисекционных шагов по `depth_tex` + fresnel-маска от roughness/angle, ~**0.5–1 ms**, stateless).
     - Опционально позже: `ground_reflect = 0.0..1.0` (planar reflection проходом отражённой камерой только для плоского пола/воды).

---

### Фаза 4 — Оптимизированная геометрия вместо Sparse SDF `1024³` (`P1`, `0` новых зависимостей)

1. **Процедурные меш-генераторы в Luau: `lathe`, `extrude`, `bevel`**
   - **Файлы:** [src/assets/primitives.rs](../src/assets/primitives.rs), [src/assets/mod.rs](../src/assets/mod.rs), [src/lua_rt/bindings.rs](../src/lua_rt/bindings.rs).
   - **Luau API:**
     - `scene:lathe(profile_pts, frame_or_pos, opts?)` — вращение 2D-профиля вокруг Y (чашки/вазы в духе `celadon`, бутылки, колонны, купола, сопла) с плавными аналитическими нормалями.
     - `scene:extrude(polygon_2d, depth, frame_or_pos, opts?)` — выдавливание 2D-контура (с опциональным `bevel` фаской) для букв, логотипов, арок, корпусов.
     - Регистрация в `AssetRegistry` как `MeshId` → **автоматически** получает GPU instancing, `wire`, `matte`, `normal`, `edge`, `shadow map` и `--cpu-raster` паритет.
   - **Защита песочницы:** лимиты на число точек профиля (`≤ 256`), сегментов вращения (`≤ 64`) и итоговых треугольников (внутри `MAX_TRIANGLES`).
   - **Приёмка:** пример `examples/ceramic_lathe.luau`, проходит `validate`, GPU↔CPU паритет.

2. **Аналитический WGSL SDF-raymarcher (с записью глубины в G-buffer)**
   - **Файлы:** новый пресет/узел `src/shader/presets/sdf_raymarch.wgsl` + (опционально) проход записи `depth`/`normal`/`color` до `InlinePostprod` или композитинг с тестом против `depth_tex`.
   - **Что даёт:** бесконечная точность, `smin`/`smax` (гладкие булевы операции), метаболы, бесконечные массивы, **0 байт воксельной памяти**.
   - **Контракт с 3D-сценой:** луч останавливается, когда `t >= scene_depth` из `depth_tex` — SDF-объект корректно пересекается и прячется за обычными `.glb`/примитивами!
   - **Приёмка:** работает поверх `guide` без загрязнения `depth`/`matte`/`normal`/`edge` в control-пассах (либо явно включаемый `sdf_write_gbuffer` режим в будущем).

3. **Опционально — разовый `SDF → Mesh` (Surface Nets / Marching Cubes `64³..128³`)**
   - Вызывается **один раз при загрузке** сцены (не каждый кадр!), результат кладётся как обычный `MeshId` (паритет со всеми 7 пассами и `--cpu-raster`). Включать только если `lathe`/`extrude` + WGSL-raymarch перестанет хватать.

---

### Фаза 5 — Stateless VFX вместо симуляции флюидов/огня (`P1–P2`, `0` новых зависимостей)

1. **Stateless-частицы в Luau/CPU/GPU**
   - **Идея:** каждая частица `i` — чистая математическая функция от `(seed_i, spawn_t, beat.time)` (парабола + ветер + аналитический curl-шум + размер/прозрачность по возрасту).
   - **Luau API:** `scene:particles({ count, seed, origin, box, velocity, gravity, drag, curl, life, size, color, color_end, shape = "quad" | "box" | "streak" })`.
   - **Инвариант:** `O(1)` seek работает на `--still 500`, `--jobs 4` полностью детерминирован, скрывается в `clean` (группа `FX = 10`).
   - **Приёмка:** пресеты в `stdlib.rs` (`fx_sparks`, `fx_rain`, `fx_snow`, `fx_dust`, `fx_confetti`), тест детерминизма при произвольном порядке кадров.

2. **Soft volumetric FBM-пресеты поверх `depth_tex`**
   - **Файлы:** новые встроенные пресеты в `src/shader/presets/` (`volumetric_fog.wgsl`, `soft_smoke.wgsl`, `stylized_fire.wgsl`, `god_rays.wgsl`).
   - **Интеграция:** через существующий `InlinePostprod` (`--post-preset volumetric-fog` и/или `post_preset` в сцене). Мягкое затухание на пересечении с геометрией (`smoothstep(0, fade, scene_depth - z)`), анимируется по `u.time`.
   - **Приёмка:** работает на 1080p за `< 1 ms`, сохраняет `O(1)` seek и чистые control-пассы.

3. **Опционально — Flipbook / flow-map пресет**
   - Поддержка запечённых компактных PNG-спрайтшитов (`2–4 MiB`) + WGSL-интерполяция по flow-map для максимально натурального огня/дыма/всплеска при сохранении `100%` детерминизма.

---

### Фаза 6 — Опциональные расширения (`P2`, строго по реальному спросу)

- **Усиленный 2D/текст-стек** за *отдельной* Cargo feature (не ломая лёгкий `overlay-2d`): pure-Rust `resvg` + `cosmic-text` (полный SVG, градиенты, `<clipPath>`, RTL/сложный shaping) или `vello` для тысяч кривых.
- **Half-res Screen-Space GI (SSGI)** поверх `depth_tex` + `normal_tex` + color (stateless, 2–4 луча + bilateral blur).
- **Опциональный «фото-режим» для `--still`** (software BVH / compute path tracing на `wgpu` без `MetalRT`, только для одиночных референс-кадров).
- **Опциональное аудио-превью** в `mg-studio` (через `cpal` за feature, отдельно от `mg-render`).
- **Ограниченная 2D-симуляция дыма** (`128²–256²` WGSL) только с явным прогревом/сбросом на склейках.

---

## 4. Сводная таблица приоритетов

| Фаза | Состав | Источник идеи | Приоритет | Новые крейты | Влияние на инварианты |
| --- | --- | --- | :---: | :---: | :--- |
| **1. Фундамент** | `deps_sha256` кэша, `--set`, производный `BeatGrid`, BS.1770-4 + Audio QA | `bloodshot` + `fframes` + фикс | **`P0`** | **`0`** | Укрепляет кэш и воспроизводимость |
| **2. CPU QA + DX** | `validate` (overlay/audio/beat), кэш 2D-блоков, waveform+HUD в `mg-studio` | `bloodshot` + `fframes` | **`P0–P1`** | **`0`** (в `mg-render`) | `0` потерь; `mg-studio` изолирован |
| **3. Свет** | Процедурный PBR/IBL (`_pad` 64 B), GTAO + contact shadows, Vogel PCF/PCSS, SSR | Альт. `MetalRT` | **`P1`** | **`0`** | `O(1)` seek сохранён; Phong по умолчанию |
| **4. Геометрия** | `lathe`/`extrude`/`bevel`, WGSL SDF-raymarcher (+ опц. `128³` bake) | Альт. Sparse SDF `1024³` | **`P1`** | **`0`** | Полный паритет мешей и `depth`-тест |
| **5. FX** | Stateless частицы + curl-noise, soft volumetric FBM (`fog`/`smoke`/`fire`/`god-rays`) | Альт. флюидов/огня | **`P1–P2`** | **`0`** | `O(1)` seek, `--jobs`, группа `FX` |
| **6. По запросу** | `resvg`/`cosmic-text`/`vello`, SSGI, `--still` compute PT, `cpal` | Оба | **`P2`** | За features | Изолировано |

---

## 5. Риски и митигация

| Риск | Митигация |
| --- | --- |
| Рассинхрон `deps_sha256` при вложенных `include()` или динамическом выборе `.glb` | Собирать хеши внутри `AssetRegistry`/`OverlayAssets`/`audio_mix` в момент реального чтения, а не статическим парсингом текста. |
| Раздувание бинаря или падение MSRV `1.88` | Фазы 1–5 требуют **`0` новых Cargo-зависимостей**; любые будущие крейты — только за feature. |
| Нарушение `gpu_struct_sizes_match_wgsl` при PBR | Использовать свободные `_pad: [u32; 2]` в `MeshTriangle` (64 B) и биты `flags`; тест размеров в CI. |
| Разнобой картинки между `wgpu` и `--cpu-raster` | `lathe`/`extrude`/stateless-частицы дают одинаковые треугольники в оба бэкенда; PBR имеет компактную CPU-реализацию; WGSL-пресеты (GTAO/volumetric) явно помечены как GPU-only (как текущий `inline postprod`). |
| Ложные срабатывания Audio QA (`audio_pop` на резких барабанах) | Порог рассчитывать относительно локального RMS + абсолютного клиппинга, помечать как `warning`/`review_flags`, не валить рендер. |
| Смешение с текущими незакоммиченными правками v2 | Перед стартом Фазы 1 зафиксировать текущее состояние v2 отдельным коммитом (или делать каждую фазу отдельным коммитом). |

---

## 6. Целевые метрики приёмки

- **`0` новых зависимостей** для Фаз 1–5, размер `mg-render` остаётся **`≤ 13–14 MiB`**.
- **Кэш:** правка одного `.glb`, `include()`, `.srt`, `.wgsl`, аудио или `--set` перерендеривает только затронутые шоты (никакого stale-кэша).
- **Аудио:** точность `integrated_lufs` в пределах `±0.3 LU` на эталонных тестовых сигналах; `true_peak_dbtp <= target` при включённом `master`.
- **Скорость:** GTAO + PBR + volumetric fog на 1080p суммарно укладываются в **`+1–3 ms` на кадр** на RTX 3060 (vs секунды на кадр у path tracing).
- **Инварианты:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (вкл. `gpu_struct_sizes_match_wgsl`, `ffprobe` и чистоту control-пассов) зелёные на каждой фазе.
