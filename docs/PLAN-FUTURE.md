# Опциональные расширения (`Tier 2`) и идеи по оптимизации `mg-render`

> **Статус:** опциональный бэклог (поверх `v1.0.0`). Реализованные заимствования первой очереди (`TemporalAuditor`, встроенные WGSL-пресеты + `mg-render presets`, правила `risk/check/bypass`), **все 7 оптимизаций из Части 2** и **пакет пост-обработки готового видео** (`--mask` через `ffmpeg alphamerge` → `orig_tex.a`, пресет `selective-recolor` + `mg-render sample`, `--lut` `.cube`, быстрый гибридный seek `--still`, `--wipe`, `mg-render audio-keys`) уже реализованы в основной ветке. Для shadow maps см. отдельный документ [PLAN-V032.md](PLAN-V032.md).

---

## Часть 1. Идеи под вопросом — внедрять только под конкретную задачу

Пункты ниже не являются базовой целью `mg-render`, но имеют ясный путь интеграции, если появится реальный сценарий.

### 1.0a Темпоральные эффекты (`prev_tex`: шлейфы фар, deflicker, fake motion blur)
- **Идея:** хранить 1–2 прошлых кадра в VRAM, чтобы делать light trails от фар, подавление мерцания (deflicker) ИИ-сгенерированного видео и мягкий echo/motion blur.
- **Как внедрять без поломки архитектуры:** держать основной ping-pong в `Rgba8Unorm`, а `Rgba16Float` выделять **только** для 2 history-текстур (~32 МБ на 1080p) при наличии `prev_tex` — это устраняет 8-bit «залипание» хвоста на `1/255`; сбрасывать историю на склейках (cut detection) и добавить `--warmup <N>` для детерминированного `--still`.
- **Почему отложено:** нарушает stateless-модель `postprod` и требует прогрева кадров для `--still`.
- **Критерий старта:** запускать только если реально понадобятся темпоральный deflicker или световые шлейфы.

### 1.0b Ограниченный препроцессинг геометрии кадра (`--crop` / `--aspect 9:16`)
- **Идея:** рефрейминг готового видео (например, `16:9 → 9:16` для Shorts/Reels) внутри того же декодера `VideoReader` без лишнего перекодирования H.264→H.264 (zero generation loss).
- **Почему осторожно:** допустимы только узкие типизированные флаги поверх гарантированно встроенных фильтров FFmpeg (`crop`, `scale`), но **не** сырой проброс произвольного `--pre-vf`, который ломает разрешение, чётность размеров и детерминизм.
- **Критерий старта:** начинать только при появлении регулярного пайплайна адаптации роликов под вертикальные форматы.

### 1.1 G-buffer-aware `postprod` (`depth` / `normal` / `matte` / `edge` в WGSL)
- **Идея (вдохновлено `reveal/studio.hpp` и `reveal/direction.hpp` в `cpp-3d-styles`):** дать пользовательским WGSL-шейдерам доступ к геометрическим пассам сцены (`depth`, `normal`, `matte`, `edge`), а не только к готовому RGB-изображению (`src_tex`).
- **Что открывает:**
  - физичное размытие по глубине (DOF) и настоящий атмосферный туман по метрам вместо вертикальной экранной полосы (`fog-haze`);
  - избирательный bloom / glow только по группам `FX` или `PROP` через `matte`;
  - переходы «глина → архитектурные линии → цвет», экранный SSAO и контурная/гравюрная стилизация поверх точных `.glb` и процедурной Luau-сцены.
- **Точки интеграции:**
  - [src/gpu/shader_abi.rs](../src/gpu/shader_abi.rs): опциональные биндинги `@group(0) @binding(4)` (`depth_tex`), `@binding(5)` (`normal_tex`), `@binding(6)` (`matte_tex`) по аналогии с текущим опциональным `@binding(3) orig_tex`.
  - **Вариант А (предпочтительный по скорости):** встроенный постпроход в конце `render` — `HeadlessRenderer` и `PostprodRenderer` обмениваются текстурами напрямую в VRAM без повторного декодирования/кодирования FFmpeg.
  - **Вариант Б (универсальный):** мульти-вход в `postprod` (`--depth <mp4> --normal <mp4> --matte <mp4>`) для обработки уже отрендеренных пассов.
- **Издержки:**
  - усложнение ABI и CLI-флагов, рост числа комбинаций `BindGroupLayout` в `PostprodRenderer`;
  - **потеря паритета с `--cpu-raster`:** встроенный софтверный растеризатор не исполняет пользовательский WGSL, поэтому на GPU-less VPS без `lavapipe` такие эффекты недоступны.
- **Критерий старта:** начинать только если `mg-render` расширяется от чистого превиза в сторону стилизованного final-pixel рендера поверх 3D-геометрии.

### 1.2 Генеративный WGSL-режим без входного видео (`Shadertoy / SDF / Raymarching`)
- **Идея:** перенести концепцию `cpp-3d-styles` (final-pixel из кода) на наш GPU-стек, переиспользуя уже готовый пайплайн `PostUniforms`, keyframed `PostParams`, ping-pong до 8 проходов, `--still`, `--contact-sheet`, `audit`, `NVENC` и `ffprobe`.
- **Точки интеграции:**
  - [src/cli.rs](../src/cli.rs): флаг `--generate --frames <N> --fps <F> --width <W> --height <H>` в `PostprodArgs` (без позиционного `input`).
  - [src/gpu/shader_abi.rs](../src/gpu/shader_abi.rs) и [src/gpu/postprod.rs](../src/gpu/postprod.rs): сделать `@binding(1) src_tex` опциональным для 1-го прохода и пропускать `queue.write_texture` для `orig_texs`.
- **Выгода:** процедурные SDF/raymarching/2D-эффекты на GPU примерно в `50–100×` быстрее CPU-рендера на C++, без компиляции и с мгновенной валидацией типов через `naga`.
- **Издержки и риски:**
  - **GPU TDR / `DeviceLost`:** `naga` запрещает storage textures и atomics, но **не защищает от бесконечных/тяжёлых циклов** в WGSL — неудачный raymarcher от LLM способен сбросить видеодрайвер (на Windows ~2 сек);
  - **высокий порог для LLM:** писать сложные сюжетные 3D-сцены в WGSL (uniformity, отсутствие рекурсии и динамических массивов) заметно труднее, чем на Luau или C++;
  - **размывание фокуса продукта:** появляется второй, изолированный путь создания 3D, не совместимый с `.glb`, `OcclusionProbe`, Luau-телеметрией и `--cpu-raster`.
- **Критерий старта:** имеет смысл только для отдельных процедурных заставок/фонов/шейдерных переходов, либо после проработки защиты от TDR (`--software` fallback, лимиты циклов/времени).

### 1.3 Пошотное и блочное кэширование (`--cache <dir>`)
- **Идея (вдохновлено `studio.py` / `print.py --cache work/blocks` в `cpp-3d-styles`):** кэшировать готовые сегменты по шотам, чтобы при правке одного шота из 15 не перерендеривать остальные.
- **Ключ инвалидации:** `SHA-256` от: содержимого сцены + транзитивного графа `include()` + хешей всех `.glb` + настроек (`width`, `height`, `fps`, `msaa`, `depth_range`, `guides`, `passes`, `encoder`) + номера/диапазона шота + версии бинаря `mg-render`.
- **Сборка:** lossless stream-copy `ffmpeg -f concat` по одинаковым GOP/timescale.
- **Издержки:**
  - сложная и хрупкая инвалидация кэша, рост мусора на диске, риски рассинхронизации GOP/PTS при склейке;
  - сейчас полный 528-кадровый прогон на RTX 3060 укладывается в `1.2–7.5 s` ([BENCHMARK.md](BENCHMARK.md)), поэтому выигрыш от кэша на GPU пока минимален.
- **Критерий старта:** внедрять только при массовом использовании медленных режимов — 1080p на `--cpu-raster`, shadow map ([PLAN-V032.md](PLAN-V032.md)) или многопроходных тяжёлых WGSL-сцен.

---

## Что НЕ стоит внедрять в `mg-render` (Non-Goals / Анти-скоуп)

Явные границы проекта, чтобы `mg-render` оставался компактным (~10 MiB), быстрым, автономным и предсказуемым.

1. **AI-сегментация, трекинг, апскейл и инпейнтинг внутри бинаря** *(SAM 2, OpenCV, Real-ESRGAN, ProPainter, RIFE)*
   - **Почему нет:** убивает автономность и лёгкость Rust-бинаря — тащит гигабайты Python/PyTorch/ONNX/CUDA, создаёт конфликты VRAM с Vulkan/`wgpu`/`NVENC` (OOM на 8–12 ГБ GPU) и делает CI/дистрибуцию хрупкими.
   - **Правильный паттерн:** запускать эти инструменты **строго снаружи** как отдельный шаг (например, получить `mask.mp4`, прогнать темпоральную медиану от дрожания краёв), а затем передавать маску в `mg-render postprod --mask mask.mp4`.
2. **Монтажный и аудио-комбайн поверх FFmpeg** *(стабилизация `libvidstab`, CPU slow-mo `minterpolate`, субтитры `libass`, многодорожечное сведение/шумоподавление)*
   - **Почему нет:** размывает фокус продукта и ломает кросс-платформенную переносимость — многие опциональные фильтры (`libvidstab`, `libass`, `rubberband`) вырезаны из стандартных сборок `ffmpeg` под разные ОС; `minterpolate` на CPU очень медленный и даёт «желейные» артефакты. Для монтажа и звука проще внешние скрипты или специализированные утилиты (`rife-ncnn-vulkan` и т.п.).
3. **Перекраска и цветовые фильтры на CPU / через `ffmpeg geq` вместо WGSL**
   - **Почему нет:** на порядок медленнее уже готового GPU `PostprodRenderer` и даёт заметно худшие края и цвет на сжатом H.264 YUV 4:2:0 (в отличие от OKLab + luma-guided сглаживания в WGSL).
4. **Глобальный перевод всего `postprod` в 16-bit float (`Rgba16Float`)**
   - **Почему нет:** на обычном 8-bit MP4 глобальный 16-bit удваивает трафик и расход VRAM без заметного выигрыша в качестве. Повышенная точность нужна только точечно (для history-текстур темпоральных эффектов, если они появятся).
5. **Сырой проброс произвольных строк `--pre-vf` в `ffmpeg`**
   - **Почему нет:** произвольные фильтры могут молча поменять разрешение, FPS, нечётность кадра или порядок PTS, ломая контракты `PostprodRenderer`, NV12 и `ffprobe`-проверку.

---

## Часть 2. Оптимизации текущей кодовой базы *(реализованы)*

Все 7 пунктов ниже реализованы без новых Cargo-зависимостей (проверены `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `51` unit-тестом и `32` интеграционными тестами в `tests/pixel_regression/`).

### [x] 2.1 Zero-alloc `PostParams::eval` (`O(log K)`)
- **Где:** [src/postprod/params.rs](../src/postprod/params.rs), [src/commands/postprod.rs](../src/commands/postprod.rs).
- **Сделано:** предсортировка однородных `time`/`frame` треков при парсинге, `PostParams::bake(fps)` перед рендером и бинарный поиск `partition_point` без per-frame `Vec` и пересортировки. Покрыто тестом `bake_handles_mixed_time_and_frame_keyframes_out_of_order`.

### [x] 2.2 MRT и переиспользование подпассов в `edge` / G-buffer
- **Где:** [src/shader/preview.wgsl](../src/shader/preview.wgsl), [src/gpu/pipeline.rs](../src/gpu/pipeline.rs), [src/gpu/renderer.rs](../src/gpu/renderer.rs).
- **Сделано:** вынесены `compute_depth_rgb` / `compute_normal_rgb`, добавлены MRT entry points (`fs_sky_gbuf`, `fs_surface_gbuf` на 3 `@location(0..2)` цели), `create_gbuf_pipelines` и кэширование G-buffer внутри кадра (`rendered_frame_id` + `rendered_depth_range`). Активируется при наличии `edge` или ≥2 пассов из `depth`/`matte`/`normal`. Проверено тестом `mrt_multipass_matches_standalone_control_passes` (MAD `< 1.0`).

### [x] 2.3 GPU `RGBA -> NV12` перед readback и FFmpeg-пайпом
- **Где:** [src/shader/nv12.wgsl](../src/shader/nv12.wgsl), [src/gpu/nv12.rs](../src/gpu/nv12.rs), [src/video/writer.rs](../src/video/writer.rs), [src/video/discover.rs](../src/video/discover.rs), [src/inspect/audit.rs](../src/inspect/audit.rs).
- **Сделано:** BT.709 limited-range упаковка `RGBA -> R8Unorm NV12` на GPU (`2.67×` меньше трафика через pipe: `8.29 MB` → `3.11 MB` на кадр 1080p), прямой `-pixel_format nv12 -color_range tv` для `h264_nvenc`/`qsv`/`amf` и лёгкий `format=yuv420p` / `hwupload` для `libx264`/`videotoolbox`/`vaapi`, `TemporalAuditor::capture_nv12` по Y-плоскости и ленивый `nv12_to_rgba` только для кадров contact sheet / cut strip. Проверено `bt709_nv12_roundtrip_is_accurate` и `capture_nv12_detects_same_flags_as_rgba`.

### [x] 2.4 Ускорение софтверного `--cpu-raster`
- **Где:** [src/cpu_raster/raster.rs](../src/cpu_raster/raster.rs), [src/cpu_raster/passes.rs](../src/cpu_raster/passes.rs).
- **Сделано:** инкрементальный `inv_z` по строкам и пикселям (`inv_z_start` / `inv_z_dx` / `inv_z_dy`), консервативный `scanline_start_skip` + early-break после выхода из выпуклого треугольника во всех 5 циклах (`matte`, `depth`, `normal`, `wire`, `guide`), отложенное вычисление `b0/b1/b2` после z-теста и `OnceLock` LUT `[u8; 4096]` вместо `powf(2.4)` в некалиброванном `raster_depth`. Проверено `auto_depth_lut_within_1_lsb` и `scanline_start_skip_never_misses_valid_pixels`.

### [x] 2.5 Адаптивный `--jobs` для лёгких GPU-сцен
- **Где:** [src/commands/render/mod.rs](../src/commands/render/mod.rs), [src/commands/render/backend.rs](../src/commands/render/backend.rs).
- **Сделано:** при отсутствии явного `--jobs` на GPU-пути замеряется 1 пробный кадр — лёгкие сцены (`eval_ms < 1.5`, `< 15k` треугольников и `< 1k` инстансов) остаются на `1` тёплой Luau VM, а тяжёлые сцены и `--cpu-raster` автоматически используют пул `2..=4`. Явный `--jobs N` всегда соблюдается. Проверено `adaptive_jobs_stays_single_vm_on_light_gpu_scene`.

### [x] 2.6 Half-res пирамида в `PostprodRenderer`
- **Где:** [src/gpu/postprod.rs](../src/gpu/postprod.rs), [src/postprod/presets.rs](../src/postprod/presets.rs).
- **Сделано:** `PostPassSpec { wgsl, uses_orig_tex, scale_div }` с автоматической выделенной парой `ping_half`/`pong_half` и отдельным `uniforms_half`; включено (`scale_div: 2`) на blur/halo/streak проходах пресетов `film-print`, `bloom`, `anamorphic-flare`, `neon-night`.

### [x] 2.7 Устранение лишнего zero-init RGBA и опциональный `wgpu::PipelineCache`
- **Где:** [src/gpu/readback.rs](../src/gpu/readback.rs), [src/commands/render/pipeline.rs](../src/commands/render/pipeline.rs), [src/gpu/context.rs](../src/gpu/context.rs).
- **Сделано:** `out.clear()` + `reserve_exact` + `extend_from_slice` вместо `resize(frame_bytes, 0)` перед полным копированием в `ReadbackRing::collect_slot`; условный `if buf.len() != frame_bytes` в CPU-рендере; опциональный дисковый `wgpu::PipelineCache` (`MG_RENDER_PIPELINE_CACHE=0|off|<dir>`, по умолчанию `$XDG_CACHE_HOME/mg-render/pipelines` / `~/.cache/mg-render/pipelines`, лимит `32 MiB`, атомарная запись с `fallback: true`).

---

## Замеры после оптимизаций (RTX 3060 Vulkan, release, FFmpeg 9.0.1)

| Сценарий | Было ([BENCHMARK.md](BENCHMARK.md)) | Стало | Эффект |
| --- | ---: | ---: | --- |
| Release binary size | `8.7 MiB` | **`9.6 MiB`** | Включает 12 пресетов (18 WGSL), `TemporalAuditor`, NV12, MRT, `PipelineCache` |
| `courier_run.luau` 1080p `h264_nvenc` (528f) | `5.83 s` (`90.6 fps`) | **`2.85 s` (`185.0 fps`)** | **`2.04×` быстрее** |
| `courier_run.luau` 1080p `libx264` (528f) | `7.54 s` (`70.0 fps`) | **`6.74 s` (`78.4 fps`)** | **`1.12×` быстрее** |
| `starter.luau` 24f `960×540` `--cpu-raster` | `25.5 ms/кадр` | **`11.2 ms/кадр`** (`0.269 s`) | **`2.27×` быстрее** |
| `courier_run.luau` `--draft` (528f, `libx264`, warm) | `1.19 s` | `1.30 s` (`jobs=1`) | +`0.11 s` (включая `TemporalAuditor` и row-depad NV12 на `960` px) |
| `starter.luau` 24f 6-pass MRT `--draft` (warm) | `0.51 s` | `0.77 s` | Короткий клип: доминирует старт 6 процессов FFmpeg и NV12 row-depad (`960 % 256 ≠ 0`) |
| `starter.luau` 96f `--draft` (warm) | `0.43 s` | `0.64 s` | На коротких `960×540` клипах NV12 (`padded_bpr=1024`) добавляет row-by-row copy |
| `postprod --preset film-print --draft` (96f, warm) | `0.64 s` (`bloom`) | `0.95 s` (`film-print`), `1.03 s` (`bloom`) | Включает `TemporalAuditor`, NV12 row-depad и `format=yuv420p` |
| `wgpu::PipelineCache` (Vulkan) | — | **`779 KiB`** на диске | `~/.cache/mg-render/pipelines/wgpu_pipeline_cache_vulkan_4318_9476` |

> **Заметка на дальнейшую полировку:** ширина `960` не кратна `256` байтам для `R8Unorm` NV12 (`960 % 256 = 192`, поэтому `zero_copy_readback = false`, `padded_bpr = 1024`). На тяжёлых 1080p-роликах выигрыш от `2.67×` меньшего пайпа перекрывает row-depad с огромным запасом (`2.04×` на `h264_nvenc`), а для коротких `--draft` (`960×540`) при желании можно позже добавить опциональный bypass NV12 (либо выравнивание через buffer-copy в compute/staging).

---

## Сводная таблица приоритетов

| Идея | Категория | Статус / эффект | Сложность | Главный риск |
| --- | --- | --- | --- | --- |
| `PostParams::eval` без аллокаций | Оптимизация | `[x]` Готово (`O(log K)`, `0` alloc) | Низкая | Нет |
| Адаптивный `--jobs` на лёгких GPU-сценах | Оптимизация | `[x]` Готово (`jobs=1` на `starter`/`courier_run`) | Низкая | Порог проверен тестом |
| MRT + переиспользование в `edge` | Оптимизация | `[x]` Готово (MAD `< 1.0`) | Средняя | Закрыто тестом паритета |
| Half/Quarter-res в `PostprodRenderer` | Оптимизация | `[x]` Готово (`scale_div: 2` на blur/halo/streak) | Средняя | Закрыто тестами пресетов |
| GPU `RGBA -> NV12` readback | Оптимизация | `[x]` Готово (**`2.04×`** на 1080p NVENC) | Средняя | `960` px не кратен `256` |
| Ускорение `--cpu-raster` | Оптимизация | `[x]` Готово (**`2.27×`** на `960×540`) | Средняя | Закрыто unit + parity тестами |
| Zero-memset `ReadbackRing` + `PipelineCache` | Оптимизация | `[x]` Готово (`779 KiB` кэш на Vulkan) | Низкая | `fallback: true` безопасен |
| `G-buffer` в `postprod` | Tier 2 | `[ ]` Опционально | Высокая | Нет паритета с `--cpu-raster` |
| Генеративный WGSL-режим | Tier 2 | `[ ]` Опционально | Средняя–высокая | GPU TDR, сложность WGSL для LLM |
| Кэширование по шотам (`--cache`) | Tier 2 | `[ ]` Опционально | Высокая | Сложная инвалидация + GOP concat |
