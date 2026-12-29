# План развития `mg-render` v2: от motion-guide к полному 2D+3D+WGSL видеодвижку

> **Стратегическая цель:** сделать `mg-render` достойным конкурентом [`dmtrKovalenko/fframes`](https://github.com/dmtrkovalenko/fframes), **не форкая** его и **не теряя** наши сильные стороны: лёгкий headless-бинарь (~`10 MiB`), песочницу Luau без перекомпиляции сцен, единый `wgpu`-стек (без `skia-safe` и `ffmpeg-sys`), pure-Rust `--cpu-raster` fallback, 7 control passes и WGSL `postprod`.

---

## 1. Отправная точка (актуальный срез на `50b29c1`)

**Уже реализовано и не требует дублирования:**
- Headless 3D-движок на `wgpu 31.0.1` (Vulkan/Metal/DX12) + pure-Rust reversed-Z `--cpu-raster` с паритетом по всем 7 пассам (`guide`, `wire`, `depth`, `matte`, `clean`, `normal`, `edge`).
- Песочница Luau (`mlua 0.12.3`, `sandbox(true)`, `64 MiB`, `500 ms` / `500k` шагов, `include()` read-only).
- `.glb` ассеты с инстансингом, тенями (`--shadows planar|map|off`), `--data-lossless` (`yuv444p` CRF 0).
- WGSL `postprod` (до `8` проходов, `13` пресетов, `.cube` 1D/3D LUT, `--mask`, `--wipe`, keyframed `--params`, inline VRAM G-buffer для `--post-shader`).
- Инструменты анализа: `validate --shader/--params/--all-frames`, `inspect-glb`, `diff`, `sample` (OKLab/OKLCH), `audio-keys`, `track` (Lucas–Kanade 1/2-point), `TemporalAuditor`, `--still`, `--quad-view`, `--contact-sheet`, `--cuts`, `--guides`.
- Быстрый GPU-пайплайн: `cs_nv12_pack` zero-copy compute readback (`234.4 fps` на 1080p `h264_nvenc`, `679.1 fps` на `960×540` `--draft`), `wgpu::PipelineCache`, параллельный `--jobs`.

**Главные пробелы против `fframes`:**
1. Нет полноценного 2D/текст/SVG/лейаут-слоя (сейчас только `font8x8` для HUD).
2. Нет субтитров (`.srt` / `.vtt` / word-level JSON).
3. Нет аудио-микшера и `audio ducking` (сейчас только passthrough `-c:a copy` и `audio-keys`).
4. Нет интерактивного live-preview с таймлайном и hot-reload.
5. Нет декларативных переходов между шотами, контент-адресного кэша шотов и шаблонов готовых роликов.

---

## 2. Ключевой архитектурный принцип

Чтобы расширение **не раздувало** базовый `mg-render` (`~10 MiB` для CI/Docker/VPS/агентов):
- Выделяем **Cargo workspace**, как только появляется первый тяжёлый опциональный слой (`2D/text`, `studio`):
  - `crates/mg-core` — сцена, `.glb`, `wgpu`, `cpu_raster`, `lua_rt`, `postprod`, `video`, `inspect`.
  - `crates/mg-render` — тонкий headless CLI-бинарь (по умолчанию без GUI; `overlay-2d` и `audio-mix` — через Cargo features).
  - `crates/mg-studio` — опциональный интерактивный live-preview (`winit` + `egui` + `egui-wgpu` + file watcher).
- Инварианты сохраняются во всех фазах:
  - `schema_version: 1` на всех `--json` ответах и ошибках;
  - `depth`, `matte`, `normal`, `edge` **никогда** не загрязняются 2D-оверлеями, субтитрами и `--guides`;
  - `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` обязательны на каждом этапе.

---

## 3. Дорожная карта по фазам

### Фаза 0 — Гигиена и фундамент (`P0`, ~1–2 дня)
- [x] Актуализировать устаревшие места в [PLAN-ROADMAP.md](PLAN-ROADMAP.md) под фактическое состояние (`shadow maps`, `inline VRAM postprod`, `track`, `cs_nv12_pack`, `--data-lossless`, `validate --params`, 14 CLI-команд в [cli.rs](../src/cli.rs)).
- [x] Добавить команду `mg-render capabilities --json` (список включённых features, пассов, пресетов, шаблонов, переходов, энкодеров, `schema_version`).
- [x] Подготовить границы модулей под workspace (`src/lib.rs` + `[workspace] members = [".", "crates/mg-studio"]`, `default-members = ["."]`) **без изменения CLI-поведения**.
- [x] **Приёмка:** все pixel-regression тесты проходят, `mg-render` остаётся лёгким (`default-features` и `--no-default-features`).

---

### Фаза 1 — 2D-слой, типографика, SVG и субтитры (`P0`, главный разрыв с `fframes`)

**Статус:** `[x]` Реализовано за feature `overlay-2d` (включена по умолчанию; `--no-default-features` отключает). Выбран ультра-лёгкий MSRV-1.88 pure-Rust стек: `ab_glyph 0.2.33` (Unicode/кириллица, перенос, outline/shadow/faux-bold/karaoke), `tiny-skia 0.11.4` + `roxmltree 0.20.0` (панели + SVG subset: `svg`/`g`/`rect`/`circle`/`ellipse`/`line`/`polyline`/`polygon`/`path`), `taffy 0.14.0` (flexbox/grid), zero-dep парсер `.srt`/`.vtt`/Whisper word-JSON. Реализованы `overlay` в сценах/шотах, `postprod --overlay script.luau`, `ui:callout` + `ui:project`, хелперы `title_card`/`lower_third`/`caption_bar`/`counter`, изоляция от `depth`/`matte`/`normal`/`edge`, паритет GPU ↔ `--cpu-raster` и тесты.

**Зачем:** перевести `mg-render` из «только 3D-превиз» в инструмент для готовых эксплейнеров, инфографики, титров, UI-демо и Shorts/Reels.

**Стек (pure Rust, без `skia-safe` и `libass`):**
- **Текст и шрифты:** `cosmic-text` (или `parley` + `swash`) — кириллица, латиница, fallback-шрифты, kerning, перенос строк, измерение ширины/высоты и позиции каждого слова (для анимаций и караоке).
- **Вектор / SVG / карточки:** `resvg` + `tiny-skia` (быстро, предсказуемо, отлично работает на CPU и в CI без GPU; если позже упрёмся в тысячи анимированных кривых — переход на `vello` в Фазе 5).
- **Лейаут:** `taffy` (flexbox/grid на pure Rust) — AI-агенты и люди ошибаются в декларативном flex-лейауте гораздо реже, чем в ручных координатах SVG.
- **Субтитры:** собственный парсер (~250–350 LOC) для `.srt`, `.vtt` и word-level JSON (формат Whisper/транскрибаторов) без внешних зависимостей.

**Luau API (аддитивно, старые сцены не ломаются):**
- Поверх 3D-сцены (в `shot.overlay = function(ui, beat) ... end` или глобально в `scene`):
  - `ui:panel({ w, h, pad, gap, dir, bg, border, radius, align, justify }, children)` (на базе `taffy`);
  - `ui:text(str, { size, font, color, align, weight, max_width, line_height, outline, shadow })`;
  - `ui:svg(path_or_markup, { w, h, fit, tint })` (с теми же sandbox-проверками пути, что и `.glb`/`include()`);
  - `ui:image(path, { w, h, fit, radius, opacity })` (PNG, sandboxed путь, кэш);
  - `ui:subtitles(path, { font, size, y, active_color, style = "line" | "karaoke" | "box" })`.
- В `postprod`: опциональный `--overlay script.luau` — накладывать титры, логотипы и субтитры прямо поверх любого видео за один проход в VRAM без повторного кодирования.

**Точки интеграции:**
- Новый модуль `overlay/` (парсер `.srt`/`.vtt`/JSON, кэш глифов и статических SVG-текстур, `taffy`-расчёт, растеризация в `Rgba8Unorm`).
- Композитинг в `HeadlessRenderer` / [inline.rs](../src/gpu/postprod/inline.rs) только для визуальных пассов (`guide`/`clean`), **строго после** 3D и **до** `--guides`/кодирования.
- В `--cpu-raster`: простой alpha-over blit той же `tiny-skia`-плоскости поверх RGBA-буфера (`guide`/`clean`) → **автоматический паритет GPU ↔ CPU**.

**Риски и митигация:**
- Отсутствие системных шрифтов в Docker/NixOS → встроить 1 компактный OFL-шрифт (или feature `bundled-font`, с латиницей+кириллицей) + поддержку `--fonts-dir` и пути внутри sandbox.
- Дорогая растеризация статичных карточек каждый кадр → кэшировать растрированный SVG/текстовый блок по `(hash(markup/props), width, height)` (аналог compile-time SVG кэша в `fframes`, но в рантайме!).
- Раздувание бинаря → вынести за feature `overlay-2d` (включён в релизных сборках `mg-studio`/full, опционален для минимального headless).

**Приёмка:**
- Unit-тесты парсера `.srt`/`.vtt`/word-JSON, `taffy`-раскладки, sandbox-ограничений путей.
- Pixel-regression тесты: кириллица + перенос строк, караоке-подсветка субтитров, SVG поверх 3D, **отсутствие** оверлея в `matte`/`depth`/`normal`/`edge`, паритет GPU ↔ `--cpu-raster`.

---

### Фаза 2 — Pure-Rust аудио-миксер и `audio ducking` (`P0`)

**Статус:** `[x]` Реализовано в [src/audio_mix/mod.rs](../src/audio_mix/mod.rs) за feature `audio-mix` (0 новых Cargo-зависимостей!): встроенный PCM/float WAV декодер + ресемплер в `48 kHz` stereo, FFmpeg-pipe декодирование сжатых форматов, `role = "voice" | "music" | "sfx"`, auto-ducking (`depth_db`, `attack_ms`, `hold_ms`, `release_ms`, `merge_gap_ms`, 4 кривые `linear`/`equal_power`/`s_curve`/`exponential`), constant-power pan, fade-in/out, soft limiter (`-1 dBFS`), AAC 192k муксинг строго в `guide` MP4 (`--no-audio` отключает). Покрыто unit- и e2e-тестами с `ffprobe`.

**Зачем:** закрыть главный продакшн-сценарий `fframes` — сборку ролика с голосом, фоновой музыкой и SFX без внешних монтажек.

**Архитектура (без `ffmpeg-sys` и `libass`/`rubberband`):**
- Новый модуль `audio_mix/` (pure Rust DSP, детерминированный до сэмпла):
  - декодирование входных дорожек в `f32le` `48 kHz` stereo через существующий `ffmpeg`-pipe (или опционально pure-Rust `symphonia`, если нужно без `ffmpeg`);
  - микшер: `at` (секунды или кадры), `trim_start`, `duration`, `loop`, `gain_db`, `pan`, `fade_in_ms`, `fade_out_ms`, `role = "voice" | "music" | "sfx"`;
  - **auto-ducking** по RMS/огибающей дорожек `role = "voice"` (переиспользуем идеи из `src/postprod/audio.rs`): `depth_db`, `attack_ms`, `hold_ms`, `release_ms`, `merge_gap_ms`, кривые `Linear`, `EqualPower`, `SCurve`, `Exponential`;
  - простой soft-limiter на `-1 dBFS` (защита от клиппинга);
  - запись итогового `mix.wav` во временный файл → подклейка в [writer.rs](../src/video/writer.rs) (`-c:a aac` или `libopus`, с точным `-t <video_dur>` без обрезки кадров видео).

**Luau API:**
```lua
audio = {
    { src = "assets/voice.wav", at = 0, role = "voice", gain_db = 0 },
    {
        src = "assets/music.mp3",
        loop = true,
        gain_db = -10,
        fade_in = 0.5,
        fade_out = 1.2,
        duck = { depth_db = -14, attack_ms = 120, hold_ms = 250, release_ms = 450, curve = "equal_power" },
    },
    { src = "assets/whoosh.wav", at_frame = 48, gain_db = -4, role = "sfx" },
}
```

**Ограничения:**
- В `render` для control passes (`depth`/`matte`/`normal`/`edge`) аудио **не добавляется** (строго silent MP4, как и сейчас).
- Для `guide` / финального ролика включается автоматически при наличии `audio = { ... }` (отключается флагом `--no-audio`).
- Все пути в `audio` проходят те же sandbox-проверки (`scene_dir` / `--assets-dir`, без traversal).

**Приёмка:**
- Unit-тесты огибающей ducking (проверка `depth_db`, `attack`/`hold`/`release`, `merge_gap`, всех 4 кривых и отсутствия NaN/clipping).
- Интеграционный тест с синтетическими WAV: `ffprobe` подтверждает наличие 1 аудиодорожки, точное совпадение `nb_frames` видео и длительности.

---

### Фаза 3 — `mg-studio`: интерактивный live-preview с hot-reload (`P1`, киллер-фича)

**Статус:** `[x]` Реализован отдельный крейт [crates/mg-studio/](../crates/mg-studio/) (`winit 0.30.13` + `wgpu 31.0.1`, без `egui-wgpu` из-за несовместимости `egui-wgpu 0.37` с `wgpu 31` и MSRV `1.95`). Поддерживает: playback (`Space`), шаг по кадрам (`←`/`→`), прыжки по шотам (`[`/`]`), скраббинг мышью по таймлайну, переключение 7 пассов (`1..7`), `--guides` (`G`), экспорт PNG (`E`), hot-reload (150 мс polling) с красным баннером ошибки поверх последнего валидного кадра, а также переходы и `overlay-2d`.

**Зачем:** дать человеку комфортный аналог `fframes-native-player`, но **быстрее**: правка Luau/WGSL/.glb мгновенно обновляет кадр без перекомпиляции Rust.

**Архитектура:**
- Отдельный крейт `crates/mg-studio` (не влияет на размер и зависимости `mg-render`).
- Стек: `winit` + `egui` + `egui-wgpu` поверх существующего `GpuContext`, `HeadlessRenderer` и `InlinePostprod`.
- Минимум зависимостей для file-watching (`notify` или простой поллинг `mtime` раз в 150 мс — без лишних крейтов на старте).

**Функции v1:**
- Окно превью с real-time playback (`Space`), скраббингом таймлайна, переходом по кадрам (`←`/`→`) и шотам (`[`/`]`).
- Переключатель пассов (`1..7`: `guide`, `wire`, `depth`, `matte`, `normal`, `edge`, `clean`) + `--guides` оверлей.
- **Hot-reload** при изменении `.luau`, `include()`-файлов, `.wgsl`, `.glb`, `.srt`/`.vtt`:
  - перед применением гоняем быстрый `validate`;
  - при ошибке показываем понятный оверлей `file:line: message` и **оставляем последний валидный кадр** (окно не падает и не мигает).
- Боковая инспектор-панель: текущий шот/кадр/таймкод, `framing` и `occlusion` предупреждения, FPS, кнопка «Экспорт `--still`» и «Рендер MP4».
- Опциональное аудио-превью (через `cpal`) при воспроизведении и скраббе, с отображением waveform на таймлайне.

**Не делаем в v1:** нодовый редактор, визуальное перетаскивание кейфреймов, веб-редактор на React/ReScript/WASM.

**Приёмка:**
- Правка Luau-сцены отображается в окне за `< 100 ms` на типовой сцене.
- Синтаксическая ошибка в сохраняемом файле не роняет плеер и показывает точный номер строки.
- `cargo build --release -p mg-render` вообще не компилирует `winit`/`egui`.

---

### Фаза 4 — Переходы, кэш шотов, компоненты и AI-DX (`P1`)

**Статус:** `[x]` Реализованы: декларативные переходы (`crossfade`, `wipe`, `dip_black`, `wgsl`) в [src/scene/transition.rs](../src/scene/transition.rs) и `run_composited_rgba`; контент-адресный кэш шотов `--cache <dir>` с lossless `ffmpeg -f concat` в [src/commands/render/cache.rs](../src/commands/render/cache.rs); 5 шаблонов `mg-render new <name> --template 3d-guide|explainer|reel-9x16|storyboard|product-showcase` в [src/commands/templates.rs](../src/commands/templates.rs); Luau-компоненты (`title_card`, `lower_third`, `caption_bar`, `counter`, `ui:bar_chart`, `ui:progress`, `ui:callout`); типизированный рефрейминг `postprod --aspect 9:16|1:1|4:5|16:9` / `--crop x,y,w,h` и `--overlay`; обновлена шпаргалка [skill/references/luau-api.md](../skill/references/luau-api.md).

1. **Декларативные переходы между шотами**
   - `transition = { type = "crossfade" | "wipe" | "dip_black" | "wgsl", frames = 12, shader = "fx.wgsl" }`.
   - Рендерим overlap-кадры обоих шотов и смешиваем в `InlinePostprod` — точный целочисленный таймлайн сохраняется.
2. **Контент-адресный кэш и параллельный рендер шотов (`--cache <dir>`)**
   - Ключ: `SHA-256` от (сцены + транзитивного графа `include()` + хешей `.glb`/SVG/аудио/субтитров + `width`/`height`/`fps`/`msaa`/`depth_range`/`guides`/`passes`/`shadows`/`encoder` + диапазона шота + версии бинаря).
   - Перерендериваются только изменившиеся шоты; финальный MP4 собирается lossless `ffmpeg -f concat` (строго при одинаковых параметрах кодирования/GOP).
   - Попутно решает параллельное сегментное кодирование `libx264` для длинных 4K-роликов.
3. **Библиотека готовых Luau-компонентов + шаблоны**
   - `mg-render new <name> --template 3d-guide|explainer|reel-9x16|storyboard|product-showcase`.
   - Встроенные/шаблонные хелперы: `title_card`, `lower_third`, `caption_bar`, `progress_bar`, `counter`, `bar_chart`, `callout_arrow` (3D → 2D проекция метки на объект!).
4. **Опциональный рефрейминг в `postprod`**
   - Узкие типизированные флаги `--aspect 9:16|1:1|16:9` / `--crop` (без сырого `--pre-vf`) для быстрой адаптации роликов под вертикальные форматы без двойного перекодирования.
5. **Дистрибуция скиллов для AI-агентов**
   - Установка `skill/` и `skills/` одной командой, обновление шпаргалок `luau-api.md` / `workflow.md` под 2D, субтитры, аудио и переходы, а также JSON-схема для `capabilities`.

**Приёмка:**
- Повторный рендер с `--cache` при правке 1 шота из 11 перерендеривает только 1 шот и совпадает по `nb_frames` и `bt709`.
- Все 5 шаблонов проходят `validate --json` и `--draft` рендер в CI.

---

### Фаза 5 — Опциональные расширения (`P2`, только под конкретный запрос)
- **GPU-вектор `vello`**, если появятся ролики с тысячами анимированных векторных кривых на кадр и `tiny-skia`/`resvg` станет узким местом.
- **Темпоральный `prev_tex` в `postprod`** (`Rgba16Float` history, deflicker, шлейфы света, сброс на склейках).
- **Базовые glTF-анимации** (TRS/morph/skeleton playback по `beat.time`).
- **WASM-сборка `mg-core`** (если понадобится шарить/просматривать лёгкие сцены прямо в браузере).
- **Опциональный Rust SDK** поверх `mg-core` для тех, кто всё же хочет писать сцены на компилируемом Rust с полной статической типизацией.

---

## 4. Осознанные Non-Goals (границы)

1. **Не форкаем `fframes` и не добавляем `skia-safe` / `ffmpeg-sys`.**
2. **Не заменяем Luau обязательной компиляцией Rust на каждую сцену.**
3. **Не встраиваем ML-модели** (Whisper, SAM 2, RIFE, Real-ESRGAN) внутрь бинаря — принимаем их выходы снаружи (`--mask`, `.srt`/`.vtt`/word-JSON, видео).
4. **Не строим тяжёлый React/ReScript веб-редактор** до тех пор, пока `mg-studio` не покажет реальный спрос.
5. **Не ломаем headless/CI-сценарий и pure-Rust `--cpu-raster` fallback.**

---

## 5. Сводная таблица приоритетов

| Фаза | Результат | Приоритет | Оценка | Влияние на базовый бинарь |
| --- | --- | --- | --- | --- |
| **0. Гигиена и workspace** | Актуальные доки, `capabilities --json`, границы модулей | `P0` | 1–2 дня | `0` |
| **1. 2D + текст + SVG + субтитры** | Полноценные титры, карточки, инфографика, `.srt`/`.vtt`/karaoke | `P0` | 1–2 недели | За feature `overlay-2d` |
| **2. Аудио-микс + ducking** | Голос + музыка + SFX прямо из Luau, без внешних монтажек | `P0` | 4–7 дней | Малое (DSP ~300 LOC, за feature `audio-mix`) |
| **3. `mg-studio` (live-preview)** | Hot-reload Luau/WGSL за `< 100 ms`, скраб, инспектор | `P1` | 1–2 недели | `0` (отдельный крейт) |
| **4. Переходы, кэш, шаблоны, AI-DX** | Быстрые правки длинных роликов, готовые шаблоны, `callout_arrow` | `P1` | 1–1.5 недели | Малое |
| **5. `vello` / `prev_tex` / glTF-аним / WASM** | По запросу | `P2` | По задаче | Изолировано |

---

## 6. Целевые метрики успеха

- Минимальный headless `mg-render` (`--no-default-features` или базовый профиль): **`≤ 12 MiB`**, сборка без `libclang`/`skia`/`ffmpeg-sys`.
- Полная сборка с `overlay-2d` + `audio-mix`: **`≤ 18 MiB`**, без потери скорости на 3D-сценах без оверлеев.
- `mg-studio` hot-reload типовой сцены: **`< 100 ms`** от сохранения файла до нового кадра на экране.
- Паритет: `guide`/`clean` с 2D/субтитрами работают и на GPU, и на `--cpu-raster`; control passes (`depth`/`matte`/`normal`/`edge`) остаются чистыми и lossless (`--data-lossless`).
- Один сценарий «ролик на 30 с с 3D-фоном, SVG-лого, карточками `taffy`, караоке-субтитрами и музыкой с ducking под озвучку» собирается **одной командой `mg-render render`** за `< 5 s` на RTX 3060.
