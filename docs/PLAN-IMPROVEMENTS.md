# План улучшений `mg-render` (по итогам аудита `cpp-motion-guide`)

> **Статус:** ✅ Выполнено полностью (Волны 1–3 закрыты в `v0.1.3`; `11` unit + `8` пиксельных/интеграционных тестов, бинарь `7.6 МБ`, отчёт в [BENCHMARK.md](BENCHMARK.md)).

## Контекст и цель

Базовый MVP `v0.1` из [PLAN-MVP.md](PLAN-MVP.md) уже реализован и проверен на **RTX 3060 (Vulkan)** + **FFmpeg 9.0.2**:
- одиночный релизный бинарь **`7.4 МБ`** без Python и компилятора C++;
- один кроссплатформенный бэкенд `wgpu` + один шейдер [preview.wgsl](../src/shader/preview.wgsl) с 5 пассами (`guide`, `wire`, `depth`, `matte`, `clean`);
- агент-ориентированный цикл (`validate` за ~`15 ms`, `--draft` `960×540` с zero-copy readback, `--still`, `--contact-sheet` 3×3, `--cuts`, `--json`, песочница Luau);
- **96 кадров `--draft`** + 2 PNG-листа + `h264` (`bt709`) + проверка `ffprobe` выполняются за **`0.53 s`**.

Этот план дополняет [PLAN-ROADMAP.md](PLAN-ROADMAP.md) точечными улучшениями из анализа [`cth9191/cpp-motion-guide`](https://github.com/cth9191/cpp-motion-guide) и наблюдений с локальной машины (NixOS + RTX 3060). Цель — превзойти `cpp-motion-guide` не только по архитектуре и скорости, но и по качеству режиссёрского workflow, воспроизводимости, автотестам и удобству работы «из коробки».

---

## Волна 1 — Быстрые победы (`v0.1.1`, максимальный ROI для AI-скила)

### ✅ 1.1. 5-шаговый режиссёрский workflow и шаблоны промптов
**Файлы:** [SKILL.md](../skill/SKILL.md), [workflow.md](../skill/references/workflow.md)

Забрать самую сильную не-кодовую часть `cpp-motion-guide` (`WORKFLOW.md`, `WHITEOUT.md`) — 0 строк Rust, максимум качества на выходе агента:
- [x] **Фаза 1 — утверждённый `shot-list` до кода.** Таблица планов со строгими целыми кадрами, проверкой суммы (`duration * fps`), реальными размерами объектов в метрах, позицией/высотой камеры («где её реально могла бы поставить съёмочная группа»), объективным ориентиром масштаба и явным списком ограничений («чего greybox не покажет», например метель, пыль, мимика).
- [x] **Фаза 2 — итерация «меняй одну вещь за раз».** Изолированные правки по одной переменной и быстрый перерендер отдельного плана (`--shot N`) перед полным экспортом.
- [x] **Фаза 3 — шаблоны lookdev-референсов.** Промпты для генерации чистых стилевых изображений (персонаж, объект, локация, insert) без упоминания серых примитивов превиза.
- [x] **Фаза 4 — шаблон handoff-промпта в видео-модель.** Единая структура с жёсткими секциями: `[GOAL]`, `[REFERENCES]` (`@video1`, `@image1`, ключ цветов пассов), `[CONTINUITY]`, `[TIMED SHOTS]`, `[VISUAL STYLE]`, `[AUDIO]`, `[EXCLUSIONS]`.

**Критерий готовности:** ✅ в [workflow.md](../skill/references/workflow.md) лежат готовые copy-paste шаблоны, а [SKILL.md](../skill/SKILL.md) явно ведёт агента через утверждение `shot-list` → блокинг → визуальный просмотр → handoff.

### ✅ 1.2. Воспроизводимость и защита от ошибок агента
**Файлы:** [cli.rs](../src/cli.rs), [main.rs](../src/main.rs), [video.rs](../src/video.rs), [sha256.rs](../src/sha256.rs), [Cargo.toml](../Cargo.toml)

- [x] **Подкоманда `mg-render list [--dir films] [--json]`** — перечисляет все `.luau`-сцены в рабочей папке, чтобы агент не тратил лишний вызов на `ls`/`find`.
- [x] **`sha256` в JSON-манифесте** — реализован потоковый pure-Rust FIPS 180-4 хэшер в [sha256.rs](../src/sha256.rs) без новых зависимостей; пишутся `scene_sha256` и `video_sha256`.
- [x] **Защита `--out` от случайной перезаписи** — если целевой `.mp4`, `.json` или `.png` уже существует, завершается с понятной ошибкой; перезапись разрешена только при явном `--force`.

**Критерий готовности:** ✅ повторный рендер в тот же `--out` без `--force` возвращает ненулевой exit code и не портит прошлый дубль; манифест содержит `scene_sha256` и `video_sha256`; `mg-render list --json` возвращает отсортированный список сцен.

### ✅ 1.3. Пиксельные регрессионные тесты
**Файлы:** [pixel_regression.rs](../tests/pixel_regression.rs)

По образцу `cpp-motion-guide/tests/starter.py` проверять не только `exit == 0`, но и реальные пиксели (защита от тихих регрессий шейдера, проекции, инверсии Y и фильтрации пассов):
- [x] отрендерить [starter.luau](../examples/starter.luau) на Vulkan (или `lavapipe` / `--cpu-raster`);
- [x] найти центроид мяча (`LEAD`) на кадрах `0, 47, 48, 95` (по `matte` силуэту) и сверить координаты с аналитической проекцией камеры;
- [x] проверить через `ffprobe`, что итоговый MP4 строго немой (ровно 1 видеопоток, 0 аудиопотоков);
- [x] проверить, что `--pass guide` и `--pass clean` на одном и том же кадре заметно отличаются (актёры действительно скрыты в `clean`, `0` оранжевых пикселей);
- [x] проверить наличие ожидаемых ID-цветов (`SET`, `PROP`, `LEAD`, `SECOND`) на `--pass matte`.

**Критерий готовности:** ✅ интеграционный тест запускается через `cargo test` (`8/8` тестов зелёные), автоматически выбирает доступный бэкенд (`GPU` / `--software` / `--cpu-raster`) и ловит сломанную камеру/шейдер.

### ✅ 1.4. Аппаратное кодирование `--hw`
**Файлы:** [cli.rs](../src/cli.rs), [video.rs](../src/video.rs), [main.rs](../src/main.rs)

На машине стоит **RTX 3060**, а [video.rs](../src/video.rs) раньше всегда кодировал на CPU (`libx264`). На длинных 1080p-роликах (600+ кадров) CPU-энкодер станет главным узким местом:
- [x] добавлен флаг `--hw auto|nvenc|vaapi|videotoolbox|off` (по умолчанию `off`);
- [x] для `nvenc`: `-c:v h264_nvenc -preset p4 -tune hq -rc constqp -qp 14` (для `--draft` — `-preset p1 -rc constqp -qp 22`);
- [x] в `mg-render doctor --json` перечисляются доступные аппаратные энкодеры из `ffmpeg -encoders` (`hw_encoders`);
- [x] при ошибке инициализации драйвера / недоступности энкодера — 1-кадровая проверка, предупреждение в `stderr` и безопасный fallback на `libx264`.

**Критерий готовности:** ✅ `doctor --json` рапортует `["h264_amf", "h264_nvenc", "h264_vaapi"]`; 1080p на RTX 3060 через `--hw nvenc` проходит `ffprobe` (`h264`, `bt709`, точное число кадров) и фиксирует `encoder` в JSON-манифесте.

---

## Волна 2 — Производительность и «работа из коробки» (`v0.1.2`)

### ✅ 2.1. Zero-config запуск на NixOS / Linux
**Файлы:** [gpu.rs](../src/gpu.rs), [video.rs](../src/video.rs), [main.rs](../src/main.rs), [mg-render.sh](../scripts/mg-render.sh), [flake.nix](../flake.nix)

Сейчас на NixOS для запуска `mg-render` больше не приходится вручную выставлять `LD_LIBRARY_PATH`, `PATH` под `ffmpeg` и `DISABLE_MANGOHUD=1`:
- [x] автоустановка `DISABLE_MANGOHUD=1` на старте Linux-процесса, плюс wrapper [mg-render.sh](../scripts/mg-render.sh) и [flake.nix](../flake.nix) (`nix-instantiate --parse` OK);
- [x] улучшена диагностика и автопоиск в [video.rs](../src/video.rs) и [gpu.rs](../src/gpu.rs) (системные пути, `/nix/store`, конкретные NixOS-команды исправления).

**Критерий готовности:** ✅ `mg-render doctor --json` и `mg-render render ... --draft` работают из чистого `env -i` shell без ручных `export` и с `0` байт MangoHud-логов в `stderr`.

### ✅ 2.2. Параллельная CPU-генерация кадров
**Файлы:** [lua_rt.rs](../src/lua_rt.rs), [main.rs](../src/main.rs)

Реализован пул независимых `mlua::Lua` VM для перекрытия Luau-генерации, GPU-рендера и записи в FFmpeg:
- [x] пул из `N` (авто `2..=4`, флаг `--jobs N`) независимых `mlua::Lua` VM через `std::thread::scope` с round-robin раздачей кадров и переиспользованием `Vec<Triangle>`;
- [x] ограниченная очередь (backpressure) `bounded(2)` на воркер и строгий порядок упорядоченных `PreparedFrame`;
- [x] для коротких сцен (`< 30` кадров или `--jobs 1`) сохранён однопоточный путь с нулевым оверхедом на старт VM.

**Критерий готовности:** ✅ `--jobs 1` и `--jobs 4` дают побайтово идентичный `sheet.png`, а на синтетической сцене `120k` треугольников × `60` кадров даёт ускорение **`1.67×`** (`0.490 s` → `0.294 s`).

### ✅ 2.3. Автономный CPU-растеризатор без Vulkan
**Файлы:** [cpu_raster.rs](../src/cpu_raster.rs), [main.rs](../src/main.rs)

Для минимальных Docker-образов и VPS, где нет ни GPU, ни установленной Mesa (`lavapipe`):
- [x] реализована чистая софтверная растеризация треугольников с reversed-Z z-buffer и near-plane clipping для всех 5 пассов (`guide`/`wire`/`depth`/`matte`/`clean`) и `--guides`;
- [x] включается по явному `--cpu-raster` или автоматически при полном отсутствии Vulkan-адаптеров, не утяжеляя основной Vulkan-путь.

**Критерий готовности:** ✅ с `VK_DRIVER_FILES=/nonexistent VK_ICD_FILENAMES=/nonexistent` автоматически активируется `CpuRaster`, `--still` (`1920×1080` за `0.082 s`) и `matte` совпадают с GPU (центроид в пределах `≤ 2 px`).

---

## Волна 3 — Живой стресс-тест AI-скила и шлифовка API (`v0.1.3`)

### ✅ 3.1. Реальный бенчмарк на 10–12-шотовом брифе
**Файлы:** [BENCHMARK.md](BENCHMARK.md), [courier_run.luau](../examples/courier_run.luau)

Аналог `WHITEOUT` / `BENCHMARK.md` из `cpp-motion-guide`, чтобы оценивать улучшения по фактам, а не по догадкам:
- [x] создан 11-шотовый бриф длительностью `22.00 s` (`528` кадров @ `24 fps`) в [courier_run.luau](../examples/courier_run.luau) по [workflow.md](../skill/references/workflow.md);
- [x] зафиксированы замеры `validate`, `--draft`, `1080p` (`libx264` vs `h264_nvenc`), `--jobs 1` vs `--jobs 4` (включая `120k`-стресс-тест), `--cpu-raster`, LOC и найденные ошибки кадрирования;
- [x] выполнен повторный прогон Pass 2 после расширения Luau stdlib, фикса вырожденных конусов в `tube()` и правок кадрирования `S03`/`S05`/`S06`/`S10`.

### ✅ 3.2. Точечное расширение Luau stdlib и оверлеев
**Файлы:** [scene.rs](../src/scene.rs), [lua_rt.rs](../src/lua_rt.rs), [preview.wgsl](../src/shader/preview.wgsl), [cpu_raster.rs](../src/cpu_raster.rs), [luau-api.md](../skill/references/luau-api.md)

Добавлено по итогам стресс-теста Pass 1:
- [x] примитивы `cylinder`, `cone`, стрелка направления взгляда (`arrow`), плюс оптимизация вырожденных граней в `tube()` (`-50..-58` zero-area треугольников/кадр);
- [x] хелперы траекторий камеры: `catmull_rom`, `cam_orbit`, `cam_dolly`, `cam_handheld`;
- [x] опциональный флаг `--guides` (сетка третей, центр, 90% safe-frame) в обоих бэкендах ([preview.wgsl](../src/shader/preview.wgsl) и [cpu_raster.rs](../src/cpu_raster.rs)) с регрессионным тестом.

---

## Сводная матрица приоритетов

| Волна | Задача | Основные файлы | Сложность | Эффект для AI-скила | Критерий проверки | Статус |
| --- | --- | --- | :---: | :---: | --- | :---: |
| 1 | 1.1. 5-шаговый workflow и шаблоны промптов | `skill/SKILL.md`, `skill/references/workflow.md` | Низкая | Очень высокий | Готовые шаблоны `shot-list`, lookdev и handoff | ✅ Готово |
| 1 | 1.2. `list`, `sha256` в манифесте, защита `--out` + `--force` | `src/cli.rs`, `src/main.rs`, `src/video.rs`, `src/sha256.rs` | Низкая | Высокий | Не перезаписывает дубль; хэши совпадают; `list --json` OK | ✅ Готово |
| 1 | 1.3. Пиксельные регрессионные тесты | `tests/pixel_regression.rs` | Средняя | Высокий | Центроиды мяча, 0 аудио, `guide != clean`, `matte` OK | ✅ Готово |
| 1 | 1.4. Аппаратный энкодер `--hw` (NVENC + fallback) | `src/cli.rs`, `src/video.rs`, `src/main.rs` | Средняя | Высокий | `doctor` видит `nvenc`; 1080p MP4 проходит `ffprobe` | ✅ Готово |
| 2 | 2.1. Zero-config запуск на NixOS / Linux | `src/gpu.rs`, `src/video.rs`, `scripts/mg-render.sh`, `flake.nix` | Низкая–средняя | Высокий | Работает без ручных `export` и без логов MangoHud | ✅ Готово |
| 2 | 2.2. Пул из 2–4 Luau VM (`--jobs`) | `src/lua_rt.rs`, `src/main.rs` | Средняя | Средний | Ускорение на сценах 100k+ треугольников, порядок кадров сохранён | ✅ Готово |
| 2 | 2.3. Pure-Rust CPU-растеризатор без Vulkan | `src/cpu_raster.rs` | Высокая | Средний (VPS/Docker) | Рендер работает при полном отсутствии ICD / `libvulkan.so.1` | ✅ Готово |
| 3 | 3.1. Бенчмарк 10–12-шотового брифа | `docs/BENCHMARK.md`, `examples/courier_run.luau` | Средняя | Высокий | Зафиксированы итерации, время, ошибки и узкие места | ✅ Готово |
| 3 | 3.2. Расширение Luau stdlib и `--guides` | `src/scene.rs`, `src/lua_rt.rs`, `src/shader/preview.wgsl` | Низкая–средняя | Средний | Добавлено востребованное по итогам 3.1 | ✅ Готово |

---

## Правило ресурсосбережения при внедрении

Поскольку на диске ограниченное место и система не должна перегружаться при разработке:
- сохранять настройки в [config.toml](../.cargo/config.toml) (`jobs = 4`, линкер `lld`) и [Cargo.toml](../Cargo.toml) (`debug = "line-tables-only"` для своего кода, `debug = 0` и `opt-level = 2` для зависимостей, плюс профиль `fast-release` для быстрой инкрементальной `-O3`-сборки);
- во время правок опираться на `cargo check` (~`0.44 s`, ~`226 MiB` RAM) и `cargo test` (или `cargo build --profile fast-release` для быстрых `-O3`-проверок);
- запускать `cargo build --release` (~`98 s`, пик ~`1.9 GiB` RAM, бинарь **`7.4 МБ`**) **только в конце волны**;
- во время активной разработки после обновления `~/.local/bin/mg-render` запускать **`cargo clean --release`** (сохраняя `target/debug/` для быстрой инкрементальной сборки), а полный **`cargo clean`** — только когда работа над проектом надолго останавливается.
