# Бенчмарк и воспроизводимый рецепт: `mg-render` vs `fframes` vs `bloodshot`

> **Дата замеров:** `2026-12-29`
> **Стенд:** Linux x86_64 · AMD Ryzen 5 5600X (6C/12T) · 31 GiB RAM · NVIDIA GeForce RTX 3060 (12 GiB, driver `620.85.02`, Vulkan) · FFmpeg `9.1`
> **Версии инструментов:** `mg-render v1.0.0` (`target/release/mg-render`, `12.09 MB`) · `fframes v1.5.0` (`8.8 MB` bin + `43 MB` `libfframes_dylib.so`) · `bloodshot v0.1.1` (`21.9 MB` standalone CLI)

---

## 1. Сводные замеры производительности и ресурсов (`LIGHT & SIGNAL`, 1920×1080 @ 30 fps)

Все замеры сняты скриптом [bench_measure.py](../renders/comparison_v2/bench_measure.py) через `os.wait4` (`ru_maxrss` Peak RSS, `ru_utime + ru_stime`, wall clock).

| Тест | Wall | CPU (`user+sys`) | CPU % | Peak RSS | Скорость | Размер выхода |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `mg-render` 30s 1080p (`h264_nvenc`, `--shadows map`, `cinematic-grade`) | **11.64s** | **28.16s** | `242.0%` | **524.4 MB** | **77.3 fps** | `4.6 MB` |
| `mg-render` 30s 1080p (`libx264` CPU, `--shadows map`, `cinematic-grade`) | `16.42s` | `63.60s` | `387.3%` | `732.0 MB` | `54.8 fps` | `5.8 MB` |
| `mg-render` 1080p `--pathtrace` (`f285`, `spp=48`, `bounces=5`) | **3.28s** | **0.43s** | `13.2%` | **280.2 MB** | `0.30 fps` | `3.6 MB` PNG |
| `fframes` 30s 1080p (`tiny-skia` CPU, `libx264 crf=20`) | `13.67s` | `96.57s` | **`706.7%`** | **`3817.6 MB`** | `65.8 fps` | **3.2 MB** |
| `bloodshot` `celadon` 1080p still (`f57`, OpenPBR + DOF + denoise) | `4.38s` | `6.14s` | `140.1%` | `922.4 MB` | `0.23 fps` | `3.4 MB` PNG |
| `bloodshot` `copper_relay` 2.5s 1080p (75 кадров, 8× shutter blur) | `21.93s` | `27.30s` | `124.5%` | `527.0 MB` | `3.4 fps` | `0.5 MB` MP4 |
| `bloodshot` `celadon` 2.0s 540p draft (`960×540`, 60 кадров) | `~25–32s` | — | — | — | `~1.8–2.3 fps` | `0.18 MB` MP4 |
| `bloodshot` `celadon` 0.5s 1080p (15 кадров) | `18.03s` | — | — | — | `~0.8 fps` | `0.14 MB` MP4 |

### Ключевые выводы по ресурсам
1. **Память (Peak RSS):** `fframes` потребляет **`3.82 GB` RAM** — в **7.3×** больше `mg-render` NVENC (`524 MB`) и в **5.2×** больше `mg-render` `libx264` (`732 MB`).
2. **Процессорное время:** `mg-render` NVENC тратит **`28.2` CPU-сек**, `fframes` — **`96.6` CPU-сек** (`3.4×` выше, загрузка ~7 потоков из 12).
3. **Path tracing (1 кадр 1080p, `spp=48`, `bounces=5`):** `mg-render` быстрее (`3.28s` vs `4.38s`) и в **3.3×** легче по RAM (`280 MB` vs `922 MB`), почти не нагружая CPU (`0.43s`), потому что трассировка идёт целиком в compute-шейдере `wgpu`.
4. **Компиляция / цикл итераций:**
   - `mg-render`: **0 сек** (Luau в песочнице).
   - `fframes`: **`53.46s`** холодная release-сборка (нужны `pkg-config`, `ffmpeg.dev`, `clang`, `libclang`), **`6.92s`** инкрементальная пересборка сцены.
   - `bloodshot v0.1.1`: JSON-режим `bloodshot project` на Linux не работает (`unknown command '_project-render'`); кастомный `.blood`-фильм требует `blood 0.0.23`, `pkg/` и `wgpu-native v29`.

---

## 2. Метрики качества изображения (PSNR / SSIM) и аудио (EBU R128)

### 2D-паритет: Акт 1 (`copper_relay`, `t=1.40s`, 1920×1080)
| Пара | PSNR (avg) | SSIM (All) | Комментарий |
| --- | ---: | ---: | --- |
| `mg-render` vs `fframes` | **29.06 dB** | **0.9860** | Практически 1:1 совпадение геометрии и типографики |
| `mg-render` vs `bloodshot` | `24.92 dB` | `0.8563` | Разница обусловлена 8× shutter motion blur у Bloodshot |
| `fframes` vs `bloodshot` | `24.49 dB` | `0.8451` | Та же причина (чёткий вектор vs shutter blur) |

### 3D-паритет: Акт 2 (`celadon`, `f285` / `t=9.50s` vs эталон `bloodshot s2_hero.png`)
| Движок | PSNR (avg) | SSIM (All) | Почему такой балл |
| --- | ---: | ---: | --- |
| `fframes` (3D-проекция в SVG) | `19.94 dB` | `0.8288` | Ближе фон/тон, но видны плоские фасеты SVG-квадов |
| `mg-render --pathtrace` (`spp=48`) | `16.96 dB` | `0.4652` | Точный GI и золотой отблеск кольца, но **нет денойзера** (шум Монте-Карло резко роняет SSIM) |
| `mg-render` raster (`GGX + map`) | `16.40 dB` | `0.5955` | Плавная геометрия и тени, но темнее студийный фон и чуть ближе FOV |

### Аудио и потоки (`ffmpeg ebur128` + `ffprobe`)
| Файл | Размер | Видеопоток | Аудиопоток | Integrated LUFS | LRA | Peak |
| --- | ---: | --- | --- | ---: | ---: | ---: |
| `mg_render_ls.mp4` | `4.54 MB` | H.264 `yuv420p`, `1068 kbps` | AAC `48 kHz`, `192 kbps` | **`-17.5 LUFS`** | `3.3 LU` | `-1.2 dBFS` |
| `fframes_ls.mp4` | `3.19 MB` | H.264 `yuv420p`, `694 kbps` | AAC **`44.1 kHz`**, `192 kbps` | **`-14.7 LUFS`** | `3.4 LU` | `-1.0 dBFS` |
| `bloodshot_ls.mp4` | `6.65 MB` | H.264 `yuv420p`, `1660 kbps` | AAC `48 kHz`, `192 kbps` | **`-17.5 LUFS`** | `3.3 LU` | `-1.2 dBFS` |

> **Наблюдение по аудио:** `fframes` при экспорте ресэмплирует 48 kHz → **44.1 kHz** и поднимает громкость на **+2.8 LU** относительно исходного WAV (`light_and_signal.wav`). `mg-render` и `bloodshot` сохраняют 48 kHz и исходную громкость без сдвига.

---

## 3. Оптимизация итогового файла (перекодирование 30s 1080p)

Исходник для `mg-render`: `mg_render_ls.mp4` (`4.54 MB`, `h264_nvenc`).

| Профиль | Размер | Сжатие | Время encode | PSNR vs исходник |
| --- | ---: | ---: | ---: | ---: |
| `libx264` (`CRF 18`, `medium`) | `3.54 MB` | `1.28×` | `7.40s` | **`57.17 dB`** (визуально без потерь) |
| `libx264` (`CRF 22`, `medium`) | `2.61 MB` | `1.74×` | `12.80s` | `54.62 dB` |
| `libx264` (`CRF 26`, `medium`) | `1.97 MB` | `2.30×` | `4.72s` | `51.95 dB` |
| **`libx265` (`CRF 24`, `medium`)** | **`1.57 MB`** | **`2.89×`** | `10.03s` | **`53.50 dB`** (~`52 KB/s` на 1080p30 + звук!) |

Для `fframes_ls.mp4` (`3.19 MB`, `libx264 CRF 20`):
- **`libx265` (`CRF 24`, `medium`)** → **`1.62 MB`** (**`1.97×`** компактнее).

---

## 4. Как воспроизвести оба видео (v1 и v2) для дальнейших тестов

### Тест v1 — «THREE ENGINES» (разные нативные сильные стороны)
Все файлы сохранены в `renders/comparison/`:
- **Саундтрек (120 BPM, 30s, 48 kHz):** `python3 renders/comparison/make_soundtrack.py` → `renders/comparison/shared_soundtrack.wav`
- **`mg-render` (3D SDF + lathe + extrude + curl particles + `overlay-2d` + `bloom` + `--shadows map`):**
  ```bash
  ./target/release/mg-render render renders/comparison/mg_render_30s.luau \
    --post-preset bloom --shadows map --hw nvenc --contact-sheet --force \
    --out renders/comparison/mg_render_30s.mp4 --json > renders/comparison/mg_render_30s.json
  ```
- **`fframes` (резервная копия исходника v1 сохранена в `renders/comparison/fframes_v1_lib.rs.bak`):**
  ```bash
  cp renders/comparison/fframes_v1_lib.rs.bak renders/comparison/fframes_app/src/lib.rs
  cp renders/comparison/shared_soundtrack.wav renders/comparison/fframes_app/media/soundtrack.wav
  FFMPEG_DEV=$(nix eval --raw nixpkgs#ffmpeg.dev)
  LIBCLANG_DIR=$(nix eval --raw nixpkgs#libclang.lib)/lib
  nix shell nixpkgs#pkg-config nixpkgs#ffmpeg.dev nixpkgs#clang nixpkgs#libclang.lib --command bash -c "
    cd renders/comparison/fframes_app
    export PKG_CONFIG_PATH='$FFMPEG_DEV/lib/pkgconfig'
    export LIBCLANG_PATH='$LIBCLANG_DIR'
    cargo build --release && ./target/release/fframes_app render -o ../fframes_30s.mp4
  "
  ```
- **`bloodshot` (сборка из реальных `copper_relay_1080p.mp4` + `celadon` дублей с `--set`):**
  ```bash
  ./renders/comparison/assemble_bloodshot.sh
  ```
- **Склейка 2×2 сравнения v1:**
  ```bash
  ./renders/comparison/compose_3way.sh
  ```

### Тест v2 — «LIGHT & SIGNAL» (идентичные 1:1 геометрия, камера и свет)
Все файлы сохранены в `renders/comparison_v2/`:
- **Саундтрек:** `python3 renders/comparison_v2/make_audio.py` → `light_and_signal.wav`
- **`mg-render` видео + 1080p path-trace кадр:**
  ```bash
  ./target/release/mg-render render renders/comparison_v2/mg_render_ls.luau \
    --post-preset cinematic-grade --shadows map --hw nvenc --force \
    --out renders/comparison_v2/mg_render_ls.mp4 --json > renders/comparison_v2/mg_render_ls.json

  ./target/release/mg-render render renders/comparison_v2/mg_render_ls.luau \
    --still 285 --pathtrace --spp 48 --bounces 5 --force \
    --out renders/comparison_v2/mg_render_pt_f285.png
  ```
- **`bloodshot` дубли (с `ffmpeg` в `PATH`, `MANGOHUD=0` и `timeout` из-за зависания/SIGABRT на выходе v0.1.1):**
  ```bash
  export PATH="$(dirname $(command -v ffmpeg || echo /nix/store/gpgklgmijk9gykwpbv1fwn4cr8a10g5d-ffmpeg-9.1-bin/bin/ffmpeg)):$PATH"
  export MANGOHUD=0
  timeout 55 bloodshot demo celadon --from 0s --to 2.0s --draft --no-verify \
    --set key_x=-2.85 --set key_width=2.9 --set glaze=0.215 --set lift=220ms \
    -o renders/comparison_v2/bs_takes/celadon_default.mp4
  ./renders/comparison_v2/assemble_bloodshot_v2.sh
  ```
- **2×2 видео-сравнение v2 + дуэль `hero_cup_3way.png`:**
  ```bash
  ./renders/comparison_v2/compose_v2.sh
  ```
- **Повторный запуск замеров скорости / CPU / Peak RSS:**
  ```bash
  python3 renders/comparison_v2/bench_measure.py
  ```

---

## 5. Топ-4 практических улучшения для `mg-render` по итогам дуэли

1. **Денойзер для `--pathtrace` (высокий приоритет):** при `spp=48` физика и золотой отблеск отличные, но шум Монте-Карло снижает SSIM до `0.465`. Лёгкий двусторонний/À-Trous WGSL-денойзер (или опц. OIDN) поднимет визуальное качество до уровня `bloodshot` без роста SPP.
2. **Shutter motion blur на 2D/3D (средний):** в `copper_relay` именно 8× shutter blur сделал движение у `bloodshot` заметно более «кинематографичным».
3. **Пресет экспорта `--codec hevc` / `--crf` (быстрая победа):** перекодирование `h264_nvenc` (`4.54 MB`) в `libx265 CRF 24` уменьшает файл почти в **3 раза** (`1.57 MB`, PSNR `53.5 dB`).
4. **Адаптивные координаты `overlay-2d` (удобство):** сейчас `ui:width()`/`ui:height()` в Luau отдают физические пиксели — стоит задокументировать (или добавить `ui:scale()`) шаблон `local s = ui:height() / 1080.0`, чтобы `--draft` (`960×540`) и `1080p`/`4K` всегда совпадали 1:1.

---

## 6. Замеры «ДО / ПОСЛЕ» после внедрения P0-пакета

Реализованы пункты с максимальным ROI (`0` новых Cargo-крейтов, размер `target/release/mg-render`: `12.14 MB` / `12,136,784 B`):
1. **À-Trous edge-preserving WGSL-денойзер + `AgX`** в `--still --pathtrace` (флаги `--no-denoise`, `--tonemap agx|aces`).
2. **`--codec h264|hevc` + `--crf <0..=51>`** с тегом `hvc1` и проверкой `expected_codec` в `ffprobe` (`h264_nvenc`: `-rc constqp -qp`, `hevc_nvenc`: `vbr + aq`, `libx265`: `crf`, дефолт `18` для H.264 и `24` для HEVC).
3. **`ui:scale()`** (`height / 1080`) в `overlay-2d`.

### Path tracing (`1920×1080`, `f285`, `bounces=5` vs эталон `bloodshot s2_hero.png`)

| Режим | Время | PSNR | SSIM |
| --- | ---: | ---: | ---: |
| **ДО:** `raw ACES spp=48` (`--no-denoise`) | `3.17s` | `16.96 dB` | `0.4652` |
| **ПОСЛЕ:** `ACES + À-Trous spp=48` | `3.05s` | `17.07 dB` | **`0.6463` (`+39%`)** |
| **ПОСЛЕ:** `AgX + À-Trous spp=48` *(default)* | **`3.03s`** | **`17.46 dB`** | `0.6373` |
| **ПОСЛЕ:** `AgX + À-Trous spp=24` | **`1.62s`** | **`17.46 dB`** | **`0.6370`** |
| **ПОСЛЕ (SAH 12-bin BVH):** `AgX + À-Trous spp=24` | **`0.78s`** (`2.09×` быстрее) | **`17.46 dB`** | **`0.6370`** |
| Эталон `bloodshot celadon` (`f57`) | `4.38s` | — | — |

### Opt-in GPU Shutter Motion Blur (`courier_run.luau`, `120f`, `1920×1080`, `h264_nvenc`)

| Режим | Wall | CPU (`user+sys`) | Peak RSS (`mg-render`) | VRAM (прибавка) | `zero_copy` |
| --- | ---: | ---: | ---: | ---: | :---: |
| `shutter=1` *(default)* | `1.34s` | `1.37s` | `502.2 MB` | `0 MiB` | `true` |
| `shutter=4` *(CPU accum, до оптимизации)* | `9.98s` | — | — | `0 MiB` | `false` |
| `shutter=4` *(GPU `Rgba16Float` + NV12)* | **`1.27s`** | `1.40s` | `502.3 MB` | `+15.82 MiB` | **`true`** |
| `shutter=8` *(GPU `Rgba16Float` + NV12)* | **`1.29s`** | `1.39s` | `480.3 MB` | `+15.82 MiB` | **`true`** |
| `--draft --shutter 8` *(auto-off)* | **`0.98s`** | `0.95s` | `280.9 MB` | `0 MiB` | `true` |

### Кодирование видео (`30s`, `1920×1080 @ 30 fps`, `LIGHT & SIGNAL`)

| Режим | Кодек | Время | Размер |
| --- | --- | ---: | ---: |
| **ДО:** `--hw nvenc` (`constqp 14`) | `h264_nvenc` | `11.64s` | `4.6 MB` |
| **Проба:** `--hw nvenc` (`vbr+aq cq=18` / `cq=24`) | `h264_nvenc` | `11.26–11.35s` | `12 MB` / `6.0 MB` *(откачено на `constqp`)* |
| **СЕЙЧАС:** `--hw nvenc` (`constqp 18`) | `h264_nvenc` | **`11.65s`** | **`3.1 MB`** *(меньше `fframes` `3.2 MB`)* |
| **СЕЙЧАС:** `--hw nvenc --codec hevc` (`vbr+aq cq=24`) | `hevc_nvenc` | **`11.53s`** | **`3.8 MB`** |
| **СЕЙЧАС:** `--hw off --codec hevc` (`crf=24`) | `libx265` | `16.18s` | **`1.6 MB`** *(в `2.9×` меньше старого `4.6 MB`)* |

---

## 7. Новый срез: 2D motion-card (`mg-render` vs `bloodmotion 0.6.0`, `1920×1080 @ 30 fps`, 150f)

Замерено локально (`2027-01-02`, `os.wait4`): `bloodmotion 0.6.0` (CPU HTML/CSS движок) vs `mg-render` (`12.75 MB` release, `overlay-2d` `tiny-skia` + `wgpu`/`--cpu-raster`). `hyperframes` локально не установлен (`npx` есть, бинарь отсутствует), `bloodshot 0.1.2` замерен ранее в разделе 1.

| Команда | Wall | CPU (`user+sys`) | Peak RSS | Скорость | Размер выхода |
| --- | ---: | ---: | ---: | ---: | ---: |
| `bloodmotion 0.6.0 check` | `0.25s` | `1.42s` | `80.2 MB` | — | — |
| `mg-render validate` | **`0.02s`** | **`0.02s`** | **`15.6 MB`** | — | — |
| `mg-render timeline` | **`0.01s`** | **`0.01s`** | **`15.6 MB`** | — | — |
| `bloodmotion 0.6.0 render` | **`1.18s`** | `6.10s` | **`269.5 MB`** | **`127.3 fps`** | `73.2 KB` |
| `mg-render` (`libx264`) | `1.64s` | `4.84s` | `718.6 MB` | `91.2 fps` | **`28.9 KB`** |
| `mg-render` (`h264_nvenc`) | `2.26s` | **`2.55s`** | `480.9 MB` | `66.5 fps` | `36.7 KB` |
| `mg-render` (`--cpu-raster`, `libx264`) | `2.29s` | `7.50s` | `751.4 MB` | `65.4 fps` | `29.5 KB` |
| `mg-render --still 0 --out card.exr` | `0.40s` | — | — | — | `15.84 MB` (Half-EXR) |

**Вывод:**
- На чистом 2D HTML/CSS `bloodmotion 0.6.0` быстрее по wall-clock (`1.18s` vs `1.64s`) и легче по Peak RSS (`270 MB` vs `481–719 MB`), потому что `mg-render` перерисовывает `tiny-skia` overlay-буфер каждый кадр на 1080p.
- `mg-render` в **12.5×** быстрее на preflight (`validate` `0.02s` vs `0.25s`, RSS `15.6 MB` vs `80.2 MB`), тратит в **2.4×** меньше CPU с `NVENC` (`2.55s` vs `6.10s`) и даёт в **2.5×** компактнее MP4 (`28.9 KB` vs `73.2 KB`).

