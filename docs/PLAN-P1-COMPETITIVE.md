# План внедрения P1: конкурентные улучшения с учётом производительности и нагрузки на ПК

> **Базовый коммит:** `20968d9` (`mg-render v1.0.0`, release `12.39 MB`, `180` тестов, `0` новых Cargo-крейтов в P0–P3)
> **Источники идей:** сравнение с `bloodmotion`, `bloodshot`, `fframes`, `hyperframes`
> **Жёсткие инварианты:**
> - `0` новых Cargo-крейтов (чистый Rust + существующие зависимости + внешний `ffmpeg`/`ffprobe`);
> - `InstanceData` остаётся `80 B`, дефолтный `H.264`/`HEVC` + GPU `zero-copy NV12` путь не деградирует;
> - чистая MIT-лицензия, никаких `ffmpeg-sys`, `skia-safe`, Headless Chrome или Sparse SDF `1024³`;
> - любая новая тяжёлая фича строго **opt-in** и снабжена защитой от взрыва CPU/RAM/диска;
> - финальная проверка: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --workspace`.

---

## Цели и бюджет нагрузки на ПК

| Этап | Фича | Горячий путь (дефолт) | RAM / VRAM | CPU / GPU | Диск | Бинарь |
| --- | --- | --- | --- | --- | --- | --- |
| **A** | `--batch rows.json` | **Быстрее** (переиспользование `GpuContext`/`AssetRegistry`) | `0` дельта (дроп `VideoWriter`/`FrameSink` после каждой строки) | Ниже старт | Выходные файлы | `~0` |
| **B** | Каталог Luau-блоков (`catalog` / `add`) | `0` | `0` | `0` | КБ | `+~0.05–0.1 MB` |
| **C** | `2D QA / WCAG` в `validate` | `0` (только в `validate`, не в `render`) | `~0` | `<1 мс` на срез | `0` | `~0` |
| **D** | `mg-render beats` | `0` (отдельная CLI-команда) | `<50 MB` (потоковый анализ PCM) | `<1 с` на трек | JSON | `~0` |
| **E** | Opt-in `vp9-alpha` / `prores4444` / `gif` / `png-seq` | `0` для `h264`/`hevc` (`NV12` не трогаем) | `RGBA` только при opt-in | Предупреждение для `vp9-alpha`/`gif` | Предупреждение для `prores4444`/`png-seq` | `~0` |

---

## Этап A · Параметризованный батч-рендер (`--batch`)

**Зачем (`hyperframes`, `bloodmotion`):** рендерить 10–100 вариантов/локализаций одной сцены (разные `vars` через JSON-массив строк) **за один запуск процесса**, без повторной инициализации `wgpu`, перекомпиляции WGSL и перезагрузки `.glb`/BVH.

**Файлы:**
- `src/cli.rs` — флаги `RenderArgs`:
  - `--batch <rows.json>` (конфликтует с `--still`, `--shard`, `--cache`);
  - `--batch-continue` (не останавливать весь батч при ошибке одной строки; ошибка попадает в JSON-отчёт).
- `src/commands/render/batch.rs` (новый, компактный модуль):
  - парсит JSON-массив объектов (`[{ "name": "en", "title": "Hello" }, ...]`) или `{ "rows": [...] }`;
  - подстановка `{key}` в шаблон `--out` (обязательна валидация: запрещены `..`, абсолютные пути, слэши внутри значения `{key}` — защита от path traversal!);
  - **переиспользование ресурсов:** один `AssetRegistry` (или `Arc<AssetRegistry>`) и один `FrameRenderer` на весь батч (только если разрешение и `msaa`/`prefer_nv12` одинаковы); после каждой строки `FrameSink` и `VideoWriter` полностью завершаются и освобождаются (плоский профиль RAM!);
  - проверка `check_no_overwrite` по всем целевым путям заранее до старта рендера;
  - сводный отчёт `BatchReport { schema_version, ok, total, succeeded, failed, items, elapsed_seconds }`.
- `src/commands/render/mod.rs` — ранний диспатч `if args.batch.is_some() { return batch::run_batch_render(args); }`.

**Приёмка:** тест с 2 строками `rows.json` рендерит 2 разных ролика за один вызов, проверяет `ok: true`, разные SHA-256 и отказ при попытке path traversal в `{name}`.

---

## Этап B · Оффлайн-каталог редактируемых Luau-блоков (`catalog` / `add`)

**Зачем (`hyperframes-registry`):** резко поднять качество сцен, которые создают пользователи и AI-агенты с первой попытки, не таща сеть или браузер. Каждый блок — обычный редактируемый `.luau`-файл, подключаемый через существующий `include(...)`.

**Файлы:**
- `src/blocks/*.luau` (небольшие чистые, sandbox-безопасные Luau-модули, `<= 150` строк каждый):
  1. `lower_third.luau` — аккуратная плашка имени/подзаголовка (`overlay-2d`, авто-масштаб через `ui:scale()`, `ease_out`).
  2. `kinetic_title.luau` — поэтапное появление заголовка и акцента с правильным safe-area.
  3. `bar_chart_race.luau` — анимированный рейтинг столбцов с плавной интерполяцией значений и рангов.
  4. `callout_badge.luau` — 2D/3D указатель-выноска (линия + подпись + бейдж).
  5. `progress_timer.luau` — тонкий прогресс-бар главы/таймкод.
  6. `camera_rigs.luau` — готовые детерминированные риги камеры (`push_in`, `arc_hero`, `whip_pan`, `breathing_hold`).
- `src/commands/catalog.rs` (новый):
  - `mg-render catalog [--query <q>] [--tag <t>] [--json]` — оффлайн-поиск по имени, описанию и тегам;
  - `mg-render add <name> [--out <dir/file.luau>] [--force] [--json]` — атомарно копирует блок в проект (по умолчанию `blocks/<name>.luau`) и печатает готовый сниппет `local m = include("...")`.
- `src/cli.rs`, `src/commands/mod.rs` — подкоманды `Catalog`, `Add`.

**Оптимизация:** все файлы компактные (суммарно десятки килобайт), вшиты через `include_str!`, нулевая нагрузка в рантайме.

**Приёмка:** тесты проверяют `catalog --json`, поиск по `--tag`, установку `add lower-third` с защитой от перезаписи и **реальную загрузку** каждого блока через sandboxed Luau runtime.

---

## Этап C · Zero-cost 2D QA-аудит (`overlay-2d`) в `validate`

**Зачем (`hyperframes check --json`):** ловить типографический и композиционный брак до запуска дорогого рендера, **не замедляя** сам `render`.

**Файлы:**
- `src/overlay/qa.rs` (новый, за `#[cfg(feature = "overlay-2d")]`):
  - принимает уже вычисленное `taffy`-дерево (`OverlayLayoutItem { kind, text, rect, fg, bg }`) из `layout.rs`;
  - проверяет:
    - **`outside_title_safe`** — текст/субтитры выходят за `80%` title-safe зону (`x ∈ [0.1W, 0.9W]`, `y ∈ [0.1H, 0.9H]`);
    - **`outside_action_safe`** — панели/виджеты выходят за `90%` action-safe зону;
    - **`text_overlap`** — попарное пересечение прямоугольников текстовых/субтитровых узлов с площадью пересечения `> 4%`;
    - **`low_contrast`** — WCAG 2.1 contrast ratio (`< 4.5:1` для обычного текста, `< 3.0:1` для крупного `>= 24px`) при известном `bg` панели/субтитра, **плюс `suggested_color`** (`#ffffff` / `#111111` или ближайший контрастный оттенок);
  - возвращает компактный `Vec<OverlayFinding>` (ограничение до разумного числа, чтобы не раздувать JSON).
- `src/overlay/layout.rs` — публичный хелпер `audit_overlay_doc(...) -> Vec<OverlayFinding>` поверх существующей сборки `taffy`-дерева (переиспользование логики, без дублирования).
- `src/commands/basic.rs` — подключение в `cmd_validate` (на `first`/`mid`/`last` или `--all-frames`), поле `overlay_qa` в `ValidateReport` (`skip_serializing_if = "Vec::is_empty"`).

**Оптимизация:** выполняется **только** в `validate` (не в покадровом `render`), не читает GPU-текстуры и не ломает `zero-copy NV12`.

**Приёмка:** unit/интеграционные тесты ловят выход за title-safe, пересечение двух текстов и низкий контраст с валидным `suggested_color`.

---

## Этап D · Потоковая авто-детекция битов (`mg-render beats`)

**Зачем (`hyperframes beats`, `bloodshot BeatGrid`):** дать детерминированный список битов и оценку BPM из произвольного WAV/MP3/MP4 — чтобы привязывать склейки, анимации и `BeatGrid` к реальной музыке.

**Файлы:**
- `src/postprod/beats.rs` (новый, чистый Rust, 0 новых зависимостей):
  - потоковый расчёт RMS / half-wave rectified spectral-energy onset curve с окном `~23 ms` (`1024` сэмплов @ `44100 Hz`, hop `512` ≈ `11.6 ms`), `Vec<f32>` содержит только огибающую (`~86` чисел/сек → `< 1 MB` на 30-минутный трек!);
  - оценка BPM нормализованной автокорреляцией в диапазоне `60..=180` BPM (с учётом октавного предпочтения к `90..=150`);
  - пики onset-кривой (локальный максимум + адаптивный порог `median/mean + k*std` + минимальный интервал `~200 ms`) → `beats_sec: Vec<f64>` и `beat_frames: Vec<usize>` (под `--fps`).
- `src/commands/beats.rs` (новый):
  - переиспользует FFmpeg PCM-декодер (`f32le`, mono `44100 Hz`, `spawn_stderr_reader`) по аналогии с `audio_keys.rs`;
  - флаги: `input`, `--out <beats.json>` (опционально — можно только stdout `--json`), `--fps <24.0>`, `--min-bpm <60>`, `--max-bpm <180>`, `--force`, `--json`;
  - возвращает `{ schema_version, ok, input, duration_sec, bpm, confidence, beat_count, beats_sec, beat_frames, luau_snippet }`.
- `src/cli.rs`, `src/commands/mod.rs` — подкоманда `Beats`.

**Приёмка:** тест на синтезированном WAV с кликами ровно на `120 BPM` определяет `bpm` в пределах `118..=122`, правильное число ударов и укладывается в `< 1 s`.

---

## Этап E · Opt-in прозрачный экспорт и форматы (`vp9-alpha`, `prores4444`, `gif`, `png-seq`)

**Зачем (`bloodmotion`, `hyperframes`):** отдавать прозрачные титры, VFX и оверлеи прямо в DaVinci/Premiere/OBS/веб, сохранив `H.264`/`HEVC` `NV12` дефолт абсолютно нетронутым.

**Файлы:**
- `src/video/discover.rs`:
  - расширить `VideoCodec`: `H264`, `Hevc`, `Vp9Alpha`, `Prores4444`, `Gif`, `PngSeq` (плюс `is_alpha()`, `is_mp4()`, `requires_rgba()`, `default_extension()`);
  - `configure_encoder_args_full` для `Vp9Alpha` (`libvpx-vp9`, `yuva420p`, `-auto-alt-ref 0`, `-b:v 0 -crf`, `-row-mt 1`), `Prores4444` (`prores_ks`, `-profile:v 4`, `yuva444p10le`, `.mov`), `Gif` (однопроходный потоковый `split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=bayer` для разумного расхода памяти — или предупреждение при `> 300` кадров);
  - для `PngSeq` — прямой writer атомарных PNG-файлов `frame_000001.png` без `ffmpeg`.
- `src/video/writer.rs`:
  - поддержка расширений `.webm`, `.mov`, `.gif`, проверка через `ffprobe` с учётом контейнера/кодека (`vp9`, `prores`, `gif`) и без `yuv420p`-ограничения для альфы/GIF;
  - при `PngSeq` — лёгкий отдельный writer или ветка в `FrameSink` (не спавнит `ffmpeg`, ноль лишней RAM).
- `src/cli.rs`:
  - флаг `--transparent` на `RenderArgs` (очищает фон `sky` с `alpha = 0` для `vp9-alpha`/`prores4444`/`gif`/`png-seq`, отклоняется для `h264`/`hevc` с понятной подсказкой!).
- `src/commands/render/mod.rs` & `backend.rs`:
  - `prefer_nv12` автоматически выключается при `codec.requires_rgba() || args.transparent`;
  - для `Vp9Alpha` / `Prores4444` / `Gif` печатается краткая честная подсказка/warning в stderr (только не в `--json` stdout!) о CPU/диске.
- `src/shader/preview.wgsl` + `src/cpu_raster/` (минимальный флаг в `CameraUniforms.extra`? Нет — **не меняем** ABI `CameraUniforms`!):
  - проверяем, как `sky` и `overlay-2d` пишут `alpha`. Если `guide`/`clean` пишут `alpha = 1.0`, аккуратно используем неиспользуемый бит в `u.flags` (уже есть `u32` флаги, `0` байт роста ABI!) для `TRANSPARENT_BG_FLAG` на GPU и CPU, чтобы `sky` выводил `vec4(..., 0.0)`, а объекты и `overlay-2d` сохраняли корректный альфа-канал!

**Оптимизация:**
- дефолтный `h264`/`hevc` путь (и `InstanceData 80 B`, и `CameraUniforms 160 B`, и `NV12`) — **нулевые изменения**;
- `png-seq` вообще не тратит CPU на видеокодек;
- для `gif` при `frame_count > 300` выдаётся явное предупреждение (защита от перегруза RAM/CPU).

**Приёмка:**
- unit-тесты на аргументы `ffmpeg` для `vp9-alpha`, `prores4444`, `gif` и `is_alpha()`/`default_extension()`;
- интеграционный тест `--codec png-seq --transparent` проверяет реальную прозрачность углового пикселя (`alpha == 0`) и непрозрачность 3D-объекта (`alpha == 255`);
- интеграционный тест `--codec vp9-alpha` или `--codec gif` (если кодер доступен в локальном `ffmpeg`).

---

## Порядок выполнения и верификация

1. Записать этот план ([docs/PLAN-P1-COMPETITIVE.md](PLAN-P1-COMPETITIVE.md)).
2. Внедрить **Этап A (`--batch`)** → локальный тест.
3. Внедрить **Этап B (`catalog` / `add`)** → локальный тест.
4. Внедрить **Этап C (`2D QA / WCAG` в `validate`)** → локальный тест.
5. Внедрить **Этап D (`beats`)** → локальный тест.
6. Внедрить **Этап E (Alpha / GIF / PNG-seq + `--transparent`)** → локальный тест.
7. Прогнать полный гейт качества:
   ```bash
   cargo fmt --check
   cargo clippy --all-targets -- -D warnings
   cargo test --workspace
   cargo build --release -p mg-render
   ```
8. Проверить размер нового release-бинаря (`mg-render` должен остаться `~12.5 MB`).
9. Обновить `docs/COMPETITIVE-TRACKER.md` фактами (добавить `bloodmotion`/`hyperframes` или отметить выполненный P1).

---

## Осознанно вне скоупа этого PR

- Покадровый / GOP-кэш (`bloodmotion`) — отдельная фаза `P2` с `--cache-max-gb` LRU.
- `timeline` CLI + turn-scoped `history undo` (`hyperframes`) — отдельная фаза `P2`.
- `cpal` в нативном `mg-studio`, `OpenPBR` clearcoat/DOF, WASM-вьюер, процедуры SFX — `P3`/по спросу.
- Headless Chrome, встроенные `skia-safe`/`ffmpeg-sys`, Sparse SDF `1024³` — `Non-Goals`.
