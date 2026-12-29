# План: гибридный `mg-studio` (нативный `winit + wgpu` + `--serve` на Vue + TS + CodeMirror)

> **Архитектура:** единое ядро `StudioSession` внутри `crates/mg-studio` (не раздувает `mg-render`, сохраняет `wgpu 31.0.1` и MSRV `1.88`).
> - **Нативный клиент** (`winit + wgpu`): быстрый локальный плеер с одним общим `wgpu::Device` и zero-copy blit без GPU→CPU→GPU копирования.
> - **Веб-редактор** (`mg-studio --serve`): HTTP + WebSocket сервер с вшитым single-file бандлом **Vue 3 + TypeScript + CodeMirror 6** (собирается через Vite, вшивается через `include_str!`, без Node в рантайме и без WASM).

---

## Фаза 1 — Поддержка общего `wgpu::Device` / zero-copy в `mg-render`
- [x] Добавить опциональный `GpuContext::new_with_surface` (или helper для создания surface-compatible адаптера и устройства без потери совместимости с headless-режимом).
- [x] Добавить на `HeadlessRenderer` метод `new_with_ctx(...)` и `render_pass_to_view(...)` (либо `color_texture_view()` / `device()` / `queue()`), чтобы `mg-studio` рисовал сцену и сразу делал blit в swapchain **без readback и второго `wgpu::Device`**.
- [x] Проверить, что `mg-render` не получает новых зависимостей и проходит `cargo check` / `cargo test`.

## Фаза 2 — Ядро `StudioSession` + апгрейд нативного `mg-studio`
- [x] Вынести `crates/mg-studio/src/session.rs`:
  - `StudioCommand` (`SetFrame`, `SetPass`, `SetGuides`, `SetPlaying`, `SetVar`, `Reload`, `ExportPng`, `ExportMp4`, `SaveFile`, ...);
  - `StudioSnapshot` (метаданные фильма, шоты, `BeatGrid`, `waveform_peaks`, `audio_lufs`, `has_audio`, `vars`, `pass`, `guides`, `frame`, `playing`, `reload_error`, `error_line`, `files`, `warnings`);
  - `StudioSession` (Luau runtime, `AssetRegistry`, `FileWatcher`, кэш `audio_mix` WAV-байтов для локального воспроизведения и `/api/audio.wav`, валидация песочницы для чтения/записи `.luau`/`.wgsl`/`.json`, экспорт PNG/MP4, рендер кадра в RGBA/PNG).
- [x] Вынести `crates/mg-studio/src/native.rs`:
  - перевести на **один общий `wgpu::Device`** + zero-copy blit текстуры сцены в `surface`;
  - починить хитбокс скраба (`bar_h = 30 + wf_h`, а не фиксированные `36 px`);
  - включить ресайз окна с корректным UV blit.
- [ ] Опциональный `cpal` (за Cargo feature `audio-preview` в `crates/mg-studio/Cargo.toml`) — точка подключения готова, оставим на отдельный шаг чтобы не тянуть ALSA-dev заголовки.

## Фаза 3 — Режим `mg-studio --serve` (HTTP + WebSocket)
- [x] Добавить минимальные зависимости только в `crates/mg-studio/Cargo.toml`: `serde`, `serde_json`, `tungstenite` (чистый sync HTTP + WS на одном `TcpListener`, без `tokio`/`axum`).
- [x] Реализовать `crates/mg-studio/src/server.rs` с флагами `--serve`, `--host` (по умолчанию `127.0.0.1`), `--port` (по умолчанию `4173`):
  - `GET /` → вшитый `crates/mg-studio/web/dist/index.html` через `include_str!`;
  - `GET /api/snapshot` → JSON `StudioSnapshot`;
  - `GET /api/frame/<n>?pass=&guides=` → PNG текущего/любого кадра (on-demand seek);
  - `GET /api/audio.wav` → WAV-поток с поддержкой HTTP `Range` (для скраббинга `<audio>` / Web Audio);
  - `GET /api/file?path=...` и `POST /api/file` → чтение/сохранение файлов сцены строго внутри sandbox (`scene_root` / `assets_dir`);
  - `GET /api/health` → статус сервера;
  - `GET /ws` → двусторонний WebSocket: JSON команды (`StudioCommand`), JSON события (`snapshot`, `reloaded`, `error`, `export`), бинарные кадры (PNG по запросу/на тиках playback).
- [x] Проверить защиту от path-traversal на `/api/file` и ограничение размера тела POST.

## Фаза 4 — Веб-UI на Vue 3 + TypeScript + CodeMirror 6
- [x] Инициализировать `crates/mg-studio/web/` (`package.json`, `tsconfig.json`, `vite.config.ts` с `vite-plugin-singlefile`, `index.html`).
- [x] Спроектировать чистый, профессиональный тёмный UI без визуального шума (под стать motion-инструменту):
  - **Вьюпорт:** живой кадр, fit-scaling, overlay времени/шота/бита/пасса, баннер ошибки с кнопкой перехода к строке.
  - **Транспорт и пассы:** Play/Pause (`Space`), Step (`←`/`→`), прыжок по шотам (`[`/`]`), переключатель пассов `1..7` (`guide`..`clean`), `G` (guides), экспорт PNG (`E`) и MP4 (`R`), статус WS-подключения.
  - **Интерактивный таймлайн:** зум, сегменты шотов, жёлтые маркеры склеек, тики `BeatGrid`, реальный audio waveform, drag-скраббинг и синхронное аудио (`/api/audio.wav`).
  - **Инспектор (правая панель):**
    - вкладка **`Vars`**: живые контролы для `SceneVar` (`bool` switch, `number` slider/input, hex-color picker, `string` input);
    - вкладка **`Shots & QA`**: список шотов, переход по клику, `warnings` из `validate` и `error_line`.
  - **Редактор кода (CodeMirror 6):**
    - переключатель файлов сцены и sandboxed зависимостей (`.luau` / `.wgsl` / `.json`);
    - подсветка синтаксиса (Lua legacy mode для `.luau`, C/JS-like для `.wgsl`/JSON), номера строк, тема под студийный UI;
    - сохранение по `Ctrl/Cmd+S` → запись через `/api/file` → мгновенный hot-reload превью и подсветка строки ошибки.
- [x] Собрать `crates/mg-studio/web/dist/index.html` (`402 KB`, `138 KB gzip`) и убедиться, что `mg-studio` вшивает его через `include_str!`.

## Фаза 5 — Проверка, тесты и синхронизация документации
- [x] Unit-тесты в `crates/mg-studio` (`8/8`: сериализация протокола, парсинг `error_line`, sandbox-проверка `/api/file`, кодирование WAV, `Range`-заголовок, `percent_decode`, WS packet framing).
- [x] `npm run build` и `vue-tsc --noEmit` в `crates/mg-studio/web/` (`dist/index.html` = `402 KB`, `138 KB` gzip).
- [x] `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test`.
- [x] `cargo build --release -p mg-studio` (`13.18 MB`, `mg-render` остался `12.14 MB`) и живой smoke-тест `--serve` (`/`, `/api/health`, `/api/snapshot`, `/api/frame/0`, `/api/file`, защита от traversal `403`, бинарный WS-поток кадров).
- [ ] Дополнительно (при спросе): `cpal` живое аудио в нативном окне (feature `audio-preview`), NV12/H.264-стриминг на playback для `--serve` поверх SSH.
