# `mg-render`

[English](README.md) | **Русский**

Headless, кроссплатформенный 3D motion-guide и WGSL post-production рендерер для ИИ-агентов — написан на **Rust**, **`wgpu`** и **Luau** (`v1.0.0`).

`mg-render` позволяет ИИ-агенту локально заблокировать сцену, зафиксировать траектории камеры, фокусные расстояния, точные целочисленные длительности планов, жёсткие склейки, 7 управляющих пассов (`guide`, `wire`, `depth`, `matte`, `clean`, `normal`, `edge`) и многопассовый граф WGSL-шейдеров (`postprod`) в одном бинаре размером **`10.0 MiB`** — без Python, компилятора C++ и браузера — до траты кредитов на платные модели генерации видео.

---

## Ключевые возможности

- **Один бинарь, кроссплатформенный GPU + CPU fallback:** единый бэкенд `wgpu` (`vulkan` на Linux, `metal` на macOS, `dx12` на Windows) и один шейдер ([preview.wgsl](src/shader/preview.wgsl)), плюс встроенный pure-Rust софтверный растеризатор с reversed-Z ([cpu_raster/mod.rs](src/cpu_raster/mod.rs)), который включается по флагу `--cpu-raster` или автоматически при отсутствии Vulkan-адаптера/ICD.
- **Песочница Luau:** один файл сцены объединяет декларативный контракт (`{ fps, shots }`) и процедурную геометрию с нативным unboxed 3D-вектором `vector`, `sandbox(true)`, лимитом памяти `64 MiB`, бюджетом `500 ms` / `500k` шагов на кадр, проверкой вершин на `NaN`/`Inf` и ограничением `2 000 000` треугольников.
- **7 синхронных пассов рендера + мультипасс `--passes` за 1 загрузку геометрии:** `guide` (попиксельный Phong-свет + небо + тени в цвет грунта с сохранением сетки и дымки), `wire`, `depth` (с опциональным `--depth-range near,far`), `matte`, `normal` (camera-space сглаженные нормали), `edge` (силуэтный и складчатый лайнарт через 3×3 Sobel по `depth`/`normal`/`matte`, без диагоналей плоских граней) и `clean` (без актёров/пропов/FX). `4×` MSAA применяется к `guide`/`clean`/`wire`; `depth`/`matte`/`normal`/`edge` остаются чёткими `1×`.
- **Бинарные `.glb`-ассеты и GPU-инстансинг:** retained-буфер (`MeshTriangle`, 64 Б с октаэдрическими сглаженными нормалями) и triple-buffered `InstanceData` (80 Б) рисуют `.glb`-модели и базовые примитивы (`box`/`ball`/`cylinder`/`cone` со сглаженными боковыми нормалями) за 1 draw call на уникальный меш с паритетом барицентрического `wire`, теней, эмиссивного `INK_FLAG`, среднего цвета встроенных PNG-текстур, защитой от DAG/индексных бомб и паритетом с `--cpu-raster`. Доступны `scene:model(...)`, песочный read-only `include("shared/props.luau")` и `mg-render inspect-glb model.glb [--preview out.png] [--quad-view] [--json]`.
- **Встроенная визуальная инспекция и телеметрия окклюзий для ИИ:** `--still <frame> --quad-view` (2×2 PNG), shot-aware `--contact-sheet` (`--sheet-mode auto|shots|uniform`, с сохранением aspect ratio), `--cuts`, `--guides`, `mg-render diff a.png b.png`, `validate --width/--height/--jobs/--shader`, `suggested_depth_range`, проверки `first/mid/last`, детектор окклюзий `160×90` (`screen_coverage_percent`, `occluded_percent`) и `schema_version: 1` во всех `--json` ответах (включая ошибки).
- **Многопассовый WGSL-пайплайн `postprod` и 13 встроенных пресетов:** цепочка из `1..=8` кастомных фрагментных шейдеров (`blur_h` → `blur_v` → `bloom_composite` с опциональным `@binding(3) orig_tex`) или готовых `--preset` (`selective-recolor` с OKLab, сглаживанием 4:2:0 и цветным `bloom`, `film-print`, `bloom`, `anamorphic-flare`, `neon-night`, `risograph`, `crt-scanlines` и др.), маски `--mask <mp4|png>` через `ffmpeg alphamerge` в `orig_tex.a` (`--mask-invert`, `--mask-feather`, `--mask-mode`, `--show-mask`), 1D/3D LUT `.cube` (`--lut`, `--lut-mix`, `--lut-space`), шторка до/после `--wipe <0..1|sweep>`, пипетка `mg-render sample`, аудио-реактивные ключи `mg-render audio-keys`, быстрый гибридный seek для `--still <N>`, сохранение аудиодорожки (`--no-audio` чтобы убрать), keyframed `--params params.json`, `--draft` даунскейл, `--contact-sheet`, режим PNG→PNG без `ffmpeg` и `validate --shader fx.wgsl`.
- **Воспроизводимый атомарный MP4-пайплайн:** быстрая проверка `ffprobe` (1 видеопоток и 0 аудио для `render`, опциональное копирование аудио для `postprod`, `h264`, `bt709`, точное число кадров), параллельный `VideoWriter::finish`, атомарная запись PNG/JSON через temp-файл + `rename`, хэши `scene_sha256` и per-pass `video_sha256`, защита от перезаписи (`--force`), фоновый перехват `stderr` у `ffmpeg` и аппаратное кодирование (`--hw auto|nvenc|vaapi|videotoolbox|qsv|amf|off`) с fallback на `libx264`.
- **Параллельный пул Luau VM и CPU-растеризатора:** `--jobs N` (авто `2..=4` при 30+ кадрах) детерминированно вычисляет кадры в независимых `mlua::Lua` VM (и параллельных воркерах `CpuRasterizer` под `--cpu-raster`) с ограниченной очередью и переиспользованием буферов.
- **Zero-config на NixOS / Linux:** автоматически выставляет `DISABLE_MANGOHUD=1` при старте на Linux, сам ищет `ffmpeg`/`ffprobe` в системных путях и `/nix/store`, а также поставляет [flake.nix](flake.nix) и wrapper [scripts/mg-render.sh](scripts/mg-render.sh).

### Замеры производительности (`v0.3.1`–`v0.4.0`)

Стенд: NixOS (x86_64), NVIDIA GeForce RTX 3060 (Vulkan), FFmpeg 9.0.1 — подробности в [docs/BENCHMARK.md](docs/BENCHMARK.md) и [docs/PLAN-V031.md](docs/PLAN-V031.md):

| Сценарий | Результат |
| --- | --- |
| Размер релизного бинаря (thin LTO, stripped) | **`10.0 MiB`** (`10,462,384 B`) |
| `validate --json` (11 шотов, окклюзии `160×90`, `suggested_depth_range`) | **`19.37 ms`** |
| `validate --all-frames` (528f) | `48.10 ms` (`--jobs 1`) → **`18.60 ms`** (`--jobs 4`, **`2.59×`**) |
| `glb_showcase.luau --draft --contact-sheet` (96f, `.glb` + инстансинг) | **`0.73 s`** |
| `courier_run.luau --draft --contact-sheet --cuts --guides` (528f, MSAA 4×) | **`1.19 s`** |
| `starter.luau --draft --frames 24` (6 пассов с `edge`, параллельный finish) | **`0.51 s`** |
| `postprod --shader grade.wgsl --draft` (96f, `960×540`, 1 пасс) | **`0.615 s`** (**`156.0 fps`**) |
| `postprod` 3-пассовый bloom + keyframes `--draft` (96f, `960×540`) | **`0.641 s`** (**`149.9 fps`**) |

---

## Сравнение: `mg-render` vs `cpp-motion-guide` vs Three.js vs Blender

| Критерий | `mg-render` (этот проект) | [`cth9191/cpp-motion-guide`](https://github.com/cth9191/cpp-motion-guide) | Three.js (headless browser) | Blender / Headless Blender (`blender -b`) |
| --- | --- | --- | --- | --- |
| **Рантайм и размер установки** | Один бинарь **`10.0 MiB`** (+ опциональные `ffmpeg`/`ffprobe` для MP4) | Python + компилятор C++17 (Xcode/Clang или MSVC) + `ffmpeg` | Node/npm + `three` + headless Chromium / Playwright (`~200–400 МБ+`) + `ffmpeg` | Полный Blender (`~300 МБ–1 ГБ+`), встроенный Python, тяжёлые GPU/OS-зависимости |
| **Графические бэкенды** | Один `wgpu` (Vulkan/Metal/D3D12) + pure-Rust CPU fallback | Раздельные нативные Metal (macOS) и D3D11 (Windows); Linux вторичен | WebGL/WebGPU внутри Chromium (софтверный SwiftShader в headless капризен) | OpenGL/Vulkan (`EEVEE`) и `Cycles` (CPU/CUDA/HIP/Metal/OptiX) |
| **Язык сцен** | Изолированный **Luau** (`{ fps, shots }` + процедурные функции) | **C++17** (отдельная компиляция под каждую сцену) | **JS / TypeScript** (лучше всего знаком LLM, огромная экосистема) | **Python (`bpy`)** (частые изменения API между версиями, stateful-сцена) |
| **Трение при генерации LLM** | Низкое–среднее (`~=` вместо `!=`, 1-based массивы, `local`; закрыто подсказками и доками) | Низкое–среднее (C++ хорошо знаком, но заголовки/шаблон/ошибки компиляции замедляют цикл) | Очень низкое (нативный JS/TS, максимальный корпус примеров) | Среднее–высокое (ошибки контекста `bpy.ops`, расхождения версий API) |
| **Цикл правка → просмотр** | **`~4 ms` validate**, **`~25 ms`–`0.4 s` still**, **`1.3 s`** draft на 528f (без компиляции) | Перекомпиляция и линковка C++ на каждую правку | Быстрая перезагрузка, но запуск Chromium + захват кадров/IPC дают задержку | Медленный холодный старт (`~1–5 s+`), компиляция шейдеров `EEVEE`/`Cycles` |
| **Песочница для кода LLM** | **Строгая встроенная:** `sandbox(true)`, `64 MiB` RAM, interrupt `500 ms` / `500k` шагов, без I/O | **Нет:** произвольный нативный C++ с полным доступом к ОС/ФС/памяти (UB/segfault/зависания) | Песочница браузера помогает, но Node-обвязка и флаги Chromium требуют осторожности | **Нет:** произвольный Python (`bpy`) с полным доступом к ОС/ФС/сети |
| **Инспекция для ИИ и воспроизводимость** | Нативные `--still`, `--quad-view`, shot-aware `--contact-sheet`, `--cuts`, `--guides`, `diff`, JSON + `scene_sha256`/`video_sha256`, защита `--force` | Скрипты в Python-обёртке (`guide.py`) + пиксельные тесты | Нужно собирать самостоятельно (скриншоты Puppeteer, пайп в `ffmpeg`, листы) | Нужно собирать самостоятельно (композитор Python, `ffmpeg`, листы, хэши) |
| **Управляющие пассы** | 7 встроенных: `guide`, `wire`, `depth`, `matte`, `clean`, `normal`, `edge` | 5 встроенных: `guide`, `wire`, `depth`, `matte`, `clean` | Ручная настройка (материалы, `EffectComposer`, render targets) | Эталон индустрии: AOV, Cryptomatte, Z/Mist, Normal, Clay, Freestyle |
| **Кодирование видео** | Встроенный пайп: `libx264` + `--hw auto\|nvenc\|vaapi\|videotoolbox\|qsv\|amf`, `bt709`, проверка `ffprobe` | Через пайплайн `ffmpeg` | Отдельный вызов `ffmpeg` или медленный MediaRecorder / дамп кадров | Встроенный вывод FFmpeg (плюс внешние пайплайны) |
| **3D-ассеты, PBR, риггинг и симуляции** | Процедурные greybox-примитивы и бинарные `.glb`-ассеты (иерархия узлов, flat/smooth нормали, GPU-инстансинг) | Процедурная C++-геометрия и лёгкие меши | Сильные `.glb`/`.gltf`, PBR, шейдеры, огромная экосистема загрузчиков и контролов | Полноценный DCC: скульпт, риггинг, IK, ткань/жидкости/дым, фотореализм `Cycles` |
| **Headless Linux / Docker / VPS** | Отлично (нативный Vulkan, `lavapipe` или zero-dep `--cpu-raster`) | Слабое место на Linux/Docker (ориентирован прежде всего на macOS/Windows) | Работает, но флаги Chromium, `/dev/shm` и проброс GPU капризны | Работает через `xvfb`/`egl`, но образ контейнера тяжёлый и старт медленнее |

### Когда какой инструмент выбрать

- **Выбирай `mg-render`**, если ИИ-агенту нужен быстрый, безопасный, воспроизводимый и кроссплатформенный CLI для блокинга планов, просмотра контакт-листов/склеек/сеток и экспорта немых `guide`/`depth`/`matte`/`wire`/`clean` MP4 — особенно на Linux, NixOS, CI или VPS/Docker без GPU.
- **Выбирай [`cpp-motion-guide`](https://github.com/cth9191/cpp-motion-guide)**, если тебе принципиальна статическая проверка типов C++17 во всех ветках сцены (опечатки в редких `if`-ветках середины шота ловятся на этапе компиляции) или максимальная нативная скорость `-O2` для миллионов процедурных треугольников на кадр под macOS/Windows.
- **Выбирай Three.js**, если нужен **интерактивный веб-просмотрщик / UI в браузере**, клиентское превью в реальном времени, богатая экосистема JS/TS или уже есть готовый пайплайн на Node/Playwright, где размер Chromium не критичен.
- **Выбирай Blender / Headless Blender**, если нужен **финальный рендер** или сложный DCC-пайплайн: персонажный риггинг, мокап/IK, симуляции ткани/частиц/жидкостей, фотореалистичный свет `Cycles`, Cryptomatte AOV, композитинг или сложные `.blend`/FBX/USD-ассеты.

Итого: `mg-render` занимает **нишу превиза и motion-guide** — он на порядок легче, быстрее стартует и безопаснее в автоматизации, чем Blender или headless Chromium, и заметно удобнее в итерациях и кроссплатформенной доставке, чем компиляция C++ под каждую сцену.

---

## Быстрый старт

### Готовые бинарники (GitHub Releases)

Установка последнего готового бинарника (с апдейтером) через `cargo-dist`:

```sh
# macOS / Linux (shell)
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/Zer02L/mg-render/releases/latest/download/mg-render-installer.sh | sh
```

```powershell
# Windows (PowerShell)
powershell -ExecutionPolicy ByPass -c "irm https://github.com/Zer02L/mg-render/releases/latest/download/mg-render-installer.ps1 | iex"
```

```bash
# Или запуск напрямую через Nix flakes
nix run github:Zer02L/mg-render -- doctor --json
```

### Сборка из исходников

Требуется Rust `1.88+` (Edition `2024`). `ffmpeg` и `ffprobe` опциональны — PNG-инспекция (`--still`, `--contact-sheet`, `--cuts`, `--guides`, `--no-video`) работает и без них.

```bash
cargo build --release
# Опционально: установить локально
cp target/release/mg-render ~/.local/bin/mg-render
```

### NixOS / Nix

```bash
# Собрать обёрнутый пакет (DISABLE_MANGOHUD=1, ffmpeg-full, vulkan-loader, mesa)
nix build

# Войти в devShell
nix develop

# Или запустить zero-config wrapper поверх target/release или ~/.local/bin
./scripts/mg-render.sh doctor --json
```

### Типовой 5-шаговый цикл

```bash
# 1. Проверить GPU/CPU fallback, WGSL-шейдер, ffmpeg и аппаратные энкодеры
mg-render doctor --json
mg-render list --dir examples --json

# 2. Создать сцену (после утверждения shot-list — см. skill/references/workflow.md)
mg-render new chase --dir films

# 3. Проверить точные границы кадров и провалидировать (CPU-only, ~4 ms)
mg-render info films/chase.luau --json
mg-render validate films/chase.luau --json

# 4. Отрендерить быстрый 960x540 черновик + контакт-лист + полосу склеек + сетки
mg-render render films/chase.luau --draft --contact-sheet --cuts --guides \
  --out renders/chase-draft.mp4 --json

# 5. Экспортировать финальный 1080p MP4 (+ все управляющие пассы за 1 загрузку через --passes)
mg-render render films/chase.luau --hw auto \
  --passes guide,depth,matte,wire,normal \
  --depth-range 1,40 \
  --out renders/chase.mp4 --json
```

Существующие `.mp4`, `.json` и `.png` защищены от случайной перезаписи — для замены дубля передай **`--force`**. На окружениях без Vulkan/ICD работает `--cpu-raster` (и включается автоматически, если Vulkan-адаптер не найден).

---

## Минимальный пример сцены на Luau

Единицы измерения: **метры**, ось **Y вверх**, правая система координат. Все длительности задаются целыми кадрами; функция `stage(scene, beat)` должна быть чистой (без изменяемого состояния между кадрами):

```lua
return {
    fps = 24,
    shots = {
        {
            name = "establish",
            frames = 48,
            stage = function(scene, beat)
                scene:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 90)
                scene:ground(80, 0x8d959b, 0)

                scene:group(SET)
                scene:cylinder(vec(-3, 1.5, -4), 0.35, 3.0, 0x4b5c6b)

                scene:group(LEAD)
                local x = mix(-4.5, 4.5, ease_in_out(beat.u))
                scene:ball(vec(x, 0.7, 0), 0.7, 0xff511b, 16)
                scene:arrow(vec(x, 1.7, 0), vec(x + 1.4, 1.7, 0), ink(0xe63946))

                scene:camera(cam_dolly(vec(-2, 2.6, 10.5), vec(2, 2.2, 9.5), beat.u), vec(x * 0.4, 1.0, -0.5), 35)
            end,
        },
    },
}
```

Полная шпаргалка по API (примитивы, `frame`, цвета, `catmull_rom`, `cam_orbit`, `cam_dolly`, `cam_handheld`, поля `beat` и пассы): [skill/references/luau-api.md](skill/references/luau-api.md).

---

## Справочник CLI

| Команда | Назначение |
| --- | --- |
| `mg-render doctor [--json]` | Проверка GPU/Vulkan-адаптеров, CPU fallback, WGSL, `ffmpeg`/`ffprobe`, `codecs` (`h264`, `hevc`) и `hw_encoders`. |
| `mg-render list [--dir films] [--json]` | Рекурсивный отсортированный список `.luau`-сцен. |
| `mg-render new <name> [--dir films]` | Создание стартового файла сцены `.luau`. |
| `mg-render validate [<scene>] [--shader fx.wgsl] [--params params.json] [--width W --height H] [--assets-dir <dir>] [--all-frames] [--jobs N] [--json]` | CPU-проверка WGSL (`naga` + ABI), `params.json` и/или Luau (первый/средний/последний или параллельно все кадры) + окклюзии/кадрирование + `suggested_depth_range`. |
| `mg-render info <scene> [--json]` | Точные диапазоны кадров, таймкоды и точки склеек. |
| `mg-render inspect-glb <model.glb> [--preview out.png] [--quad-view] [--json]` | Размеры AABB, число мешей/узлов/треугольников, статус нормалей, SHA-256 и опциональное превью PNG. |
| `mg-render diff <a.png> <b.png> [--out map.png] [--json]` | Сравнение двух PNG-кадров: число изменённых пикселей, PSNR и тепловая карта. |
| `mg-render render <scene> [flags]` | Рендер MP4 и/или PNG-артефактов инспекции. |
| `mg-render postprod <input> [--preset <name>] [--shader <fx.wgsl>] [...]` | Применение встроенного пресета и/или `1..=8` кастомных WGSL-шейдеров поверх видео (с копированием аудио и темпоральным `audit`) или PNG, с keyframed `--params`, `--mask`, `--lut`, `--wipe`, `--draft`, `--still` и `--contact-sheet`. |
| `mg-render presets [--find <q> \| --tag <t> \| --show <name> \| --extract <name>]` | Поиск, просмотр метаданных (`signature`/`optics`/`risk`/`check`/`bypass`) или извлечение встроенных WGSL-пресетов и `params.json`. |
| `mg-render sample <input> --at <x,y> \| --box <x,y,w,h> [--frame N] [--json]` | Пипетка RGB/OKLab/OKLCH по кадру видео или PNG для `selective-recolor` и цветокоррекции. |
| `mg-render audio-keys <input> --out <params.json> [--band all\|bass\|mid\|high\|overall] [--slot paramsN] [--json]` | Анализ аудиодорожки в RDP-упрощённые keyframed `params.json` для `postprod`. |
| `mg-render track <input> --point <x,y> [--point2 <x2,y2>] --out <params.json> [--slot paramsN] [--debug-out path.png] [--json]` | 2D-трекинг 1 точки (`[x,y,dx,dy]`) или 2 точек (`[mid_x,mid_y,scale,angle_rad]`) пирамидальным Lucas–Kanade (FB + ZNCC, экстраполированный re-acquire, предупреждение на однородном патче). |
| `mg-render capabilities [--json]` | Сводка включённых features, пассов, шаблонов, пресетов (вкл. `gbuffer_presets`), типов переходов и энкодеров. |
| `mg-render concat <s1.mp4> <s2.mp4> ... --out <out.mp4> [--audio-scene scene.luau] [--force] [--json]` | Бесшовная склейка MP4-шардов `--shard I/N` с опциональным подмешиванием аудиодорожки сцены. |
| `mg-render skills [--target .agents/skills] [--force] [--json]` | Установка встроенных AI-скиллов прямо из бинаря (без Node/npx). |

Основные флаги `render`:
- `--draft` (`960×540`, zero-copy packed NV12 readback, быстрое кодирование, авто контакт-лист)
- `--width <u32> --height <u32>` (чётные размеры `1..=4096`)
- `--shot <N>` (1-based) или `--start <frame> --frames <count>`
- `--pass guide|wire|depth|matte|clean|normal|edge` или `--passes guide,depth,matte,wire,normal,edge` (один проход геометрии)
- `--shadows planar|map|off` (по умолчанию **`planar`** — быстрые плоские тени; **`map`** — ортогональная карта теней `2048²` GPU / `512²` CPU с `2×2` PCF для многоуровневых сцен: мостов, крыш, `SET`/`PROP`; `off` отключает тени; влияет только на `guide`)
- `--data-lossless` (опциональное сжатие без потерь `libx264` CRF 0 `yuv444p` для контрольных пассов `depth`/`matte`/`normal`/`edge` — для ComfyUI/ControlNet/композа без мыла `yuv420p`)
- `--post-preset <name>`, `--post-shader <fx.wgsl>` (можно повторять), `--post-params <params.json>`, `--post-lut <file.cube>` (опциональный **GPU-only** пост-пайплайн прямо в VRAM поверх `guide` без повторного MP4; в `--post-shader` доступны опциональные G-buffer текстуры `@binding(4) depth_tex` [`Rgba16Float`: `r`=метры, `g`=norm, `b`=hit], `@binding(5) normal_tex`, `@binding(6) matte_tex`)
- `--still <frame>` (с опциональным `--quad-view` 2×2 PNG, работает без `ffmpeg`)
- `--contact-sheet`, `--sheet-mode auto|shots|uniform`, `--cuts`, `--guides`, `--no-video`
- `--msaa 1|4` (по умолчанию `4` для `guide`/`clean`/`wire`; `depth`/`matte`/`normal` всегда `1×`)
- `--depth-range near,far` (калиброванная линейная глубина в метрах)
- `--hw off|auto|nvenc|vaapi|videotoolbox|qsv|amf` (безопасный fallback на `libx264`)
- `--codec h264|hevc` и `--crf 0..=51` (`hevc` с тегом `hvc1`; дефолты: `18` для H.264, `24` для HEVC; `h264_nvenc` использует компактный `constqp`, `hevc_nvenc` — `vbr + aq`; единое обнаружение/fallback по всем 6 бэкендам, без AV1)
- `--shutter <1..=64>` и `--shutter-angle <1..=360>` (opt-in linear-light shutter motion blur, по умолчанию `shutter=1` выкл. и `180°`; авто-отключается на `--draft`; накопление в VRAM `Rgba16Float` с сохранением `zero-copy NV12` и `overlay-2d`, плюс 4 КБ LUT fallback на CPU; контрольные пассы остаются чёткими)
- `--pathtrace` (с `--still`: кроссплатформенный compute 12-bin SAH BVH path tracing на `wgpu` с `AgX` тон-мэппингом и 4-проходным À-Trous WGSL-денойзером по умолчанию; флаги `--spp`, `--bounces`, `--tonemap agx|aces`, `--no-denoise`)
- `--jobs <N>` (число параллельных потоков Luau VM / CPU-растеризатора)
- `--software` (принудительный fallback Vulkan-адаптер вроде `lavapipe`) / `--cpu-raster` (встроенный pure-Rust растеризатор)
- `--assets-dir <dir>` (опциональная дополнительная директория для относительных путей `scene:model("...")`)
- `--out <path>`, `--force`, `--json`

---

## AI-скил, примеры и тестирование

- **Скил и шаблоны промптов:**
  - [skill/SKILL.md](skill/SKILL.md) — 5-шаговый цикл работы агента и памятка по граблям Luau для LLM.
  - [skills/](skills/) — профильные скилы (`mg-camera-continuity`, `mg-geometry-safety`, `mg-lookdev-postprod`, `mg-scene-qa`).
  - [skill/references/workflow.md](skill/references/workflow.md) — шаблоны `shot-list`, ограничений greybox, lookdev-референсов и 7-секционный handoff-шаблон (с палитрой `matte`).
  - [skill/references/luau-api.md](skill/references/luau-api.md) — краткий справочник Luau API.
- **Примеры сцен:**
  - [examples/starter.luau](examples/starter.luau) — 2 шота, 96 кадров (`4.0 s @ 24 fps`).
  - [examples/alpine.luau](examples/alpine.luau) — 120 кадров (`5.0 s @ 24 fps`), процедурный самолёт над горными хребтами.
  - [examples/courier_run.luau](examples/courier_run.luau) — 11 шотов, 528 кадров (`22.0 s @ 24 fps`), сцена бенчмарка.
  - [examples/glb_showcase.luau](examples/glb_showcase.luau) — 2 шота с `.glb`-конвоем и инстансингом столбиков на базе [examples/assets/rover.glb](examples/assets/rover.glb).
  - [examples/shaders/](examples/shaders/grade.wgsl) — `grade.wgsl`, 3-пассовый bloom (`blur_h.wgsl`, `blur_v.wgsl`, `bloom_composite.wgsl`) и keyframed `bloom_params.json`.
- **Тесты:** `cargo test --workspace` (`6` `mg-core` + `100` `mg-render` unit + `65` пиксельных/интеграционных тестов в [tests/pixel_regression/](tests/pixel_regression/main.rs) + `9` `mg-studio` unit-тестов: включая `overlay-2d` с GPU zero-copy NV12, `ui:video` PiP, SVG градиенты/дуги/`clipPath`, `postprod --generate`, UV-текстуры и stateless TRS-анимации `.glb`, `audio-mix` BS.1770-4, `BeatGrid`, `--set`, реальные GPU WGSL-переходы, `--cache` (аудио, переходы, `.cube` LUT), `--shard`/`concat`, `skills`, per-instance PBR + 8-tap Vogel PCF, SAH BVH `--pathtrace`, opt-in `--shutter` motion blur с авто-отключением на `--draft`, `h264`/`hevc` discovery и все базовые проверки GPU↔CPU паритета и `ffprobe`/SHA-256).
- **Документация и планы:**
  - [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — карта модулей, схема потока данных, инварианты GPU/CPU и инструкции по расширению.
  - [docs/BENCHMARK.md](docs/BENCHMARK.md) — стресс-тест на 11 шотов и замеры `v0.3.1`.
  - [docs/PLAN-MVP.md](docs/PLAN-MVP.md) — завершённый MVP (`v0.1`).
  - [docs/PLAN-IMPROVEMENTS.md](docs/PLAN-IMPROVEMENTS.md) — завершённые Волны 1–3 (`v0.1.1`–`v0.1.3`).
  - [docs/PLAN-V02.md](docs/PLAN-V02.md) — завершённые улучшения `v0.2.0` (багфиксы, мультипасс, MSAA, `normal`, телеметрия, CI).
  - [docs/PLAN-V031.md](docs/PLAN-V031.md) — завершённые Волны 1–5 (`v0.3.1`: безопасность, Phong, `edge`, окклюзии, `include()`, triple-buffered SSBO, подготовка к `v0.4`).
  - [docs/PLAN-V032.md](docs/PLAN-V032.md) — важный опциональный план `v0.3.2` Shadow Map (`--shadows planar|map|off`).
  - [docs/PLAN-ROADMAP.md](docs/PLAN-ROADMAP.md) — закрытая дорожная карта `v0.1`–`v1.0` и опциональный бэклог.
  - [CHANGELOG.md](CHANGELOG.md) — история релизов (`v0.1.0`–`v1.0.0`).

---

## Лицензия

MIT
