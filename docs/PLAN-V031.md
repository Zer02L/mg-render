# План улучшений `mg-render` (`v0.3.1` → подготовка к `v0.4.0`)

> **Статус:** ✅ Волны 1–5 выполнены в `v0.3.1` (`0` новых Cargo-зависимостей; **`37` unit + `25` пиксельных/интеграционных тестов**, бинарь **`8.5 MiB` (`8,923,376 B`)**, `clippy -D warnings` и `cargo fmt --check` — `0` замечаний; Этап B Shadow Map вынесен в [PLAN-V032.md](PLAN-V032.md) как **важный опциональный** этап `v0.3.2`, а `postprod` реализован в `v0.4.0`). Цель — закрыть баги корректности и пробелы песочницы, заметно поднять качество картинки и телеметрии для AI-агентов, ускорить многопассовый и GPU-пайплайн и заложить чистый фундамент для `v0.4` (`postprod`), сохраняя **`0` новых Cargo-зависимостей**, инварианты GPU ABI (где это возможно без потери читаемости) и 100% паритет GPU ↔ CPU.

План опирается на текущую дорожную карту [PLAN-ROADMAP.md](PLAN-ROADMAP.md), архитектуру [ARCHITECTURE.md](ARCHITECTURE.md) и реальные выводы из 11-шотового стресс-теста [BENCHMARK.md](BENCHMARK.md).

---

## Принципы выбора решений

Перед каждой задачей сравнивались альтернативы; ниже зафиксированы критерии, по которым выбраны именно указанные реализации:

1. **`0` новых тяжёлых зависимостей:** максимально переиспользуются уже подключённые `wgpu`, `naga`, `png`, встроенный `CpuRasterizer` и песочница `AssetRegistry`.
2. **Стабильность GPU ABI:** раскладки `Triangle` (`48 B`), `MeshTriangle` (`64 B`), `InstanceData` (`80 B`) сохраняются неизменными; `CameraUniforms` (`144 B`) расширяется только там, где это избавляет от хрупкой битовой упаковки (Этап A теней).
3. **Строгий паритет GPU ↔ CPU:** любое изменение математики нормалей, освещения, теней, пассов и проверок в [preview.wgsl](../src/shader/preview.wgsl) синхронно зеркалится в `src/cpu_raster/`.
4. **Обратная совместимость CLI и JSON-контрактов:** существующие команды и флаги остаются валидными; вводятся явные расширения и `schema_version` для безопасной эволюции AI-скилов.

---

## Волна 1 — Безопасность, багфиксы корректности и консистентность CLI/API (`v0.3.1-a`, критический приоритет)

### ✅ 1.1. Фикс знака нормалей при отрицательном масштабе (`det(M) < 0`)
**Файлы:** [src/assets/glb.rs](../src/assets/glb.rs), [src/assets/glb_tests.rs](../src/assets/glb_tests.rs), [src/scene/types.rs](../src/scene/types.rs), [src/shader/preview.wgsl](../src/shader/preview.wgsl), [src/cpu_raster/mod.rs](../src/cpu_raster/mod.rs)

- **Проблема:** `cofactor_mat3(M) = det(M) * (M^-1)^T` инвертирует направление нормалей при `det(M) < 0` (зеркальные узлы в `.glb` вроде `scale: [-2, 3, 1]` и отрицательный `scale` в `scene:model`). Сейчас `flip_winding` корректно разворачивает обход вершин наружу, а нормали остаются направленными внутрь (в рендере это частично маскируется проверкой `dot(n, fn_vec) < 0`, но портит сглаженные силуэтные нормали).
- **Выбранный вариант:** добавить helper `normal_matrix(m: Mat3)` в [src/scene/types.rs](../src/scene/types.rs) и `normal_mat3(m: mat4x4<f32>)` в [src/shader/preview.wgsl](../src/shader/preview.wgsl): вычислить `cof = cofactor(m)`, затем `det = dot(c0, cof[0])` (одно дополнительное скалярное произведение), и при `det < 0.0` инвертировать знак (`-cof`).
- **Почему лучше альтернативы (`inverse().transpose()`):** нет деления на `det`, поэтому вычисление численно устойчиво даже при малых масштабах (`0.001`), не порождает `NaN`/`Inf` и не тратит время на полное обращение матрицы.
- **Критерий проверки:** расширить `hierarchy_non_uniform_negative_scale_and_strip` в [src/assets/glb_tests.rs](../src/assets/glb_tests.rs) проверкой `decode_oct_normal(tri.na).z > 0.99` и добавить тест паритета GPU ↔ CPU на зеркальном `.glb`.

### ✅ 1.2. Защита парсера `.glb` от DAG-бомб и флуда индексами
**Файлы:** [src/assets/glb.rs](../src/assets/glb.rs), [src/assets/mod.rs](../src/assets/mod.rs), [src/assets/glb_tests.rs](../src/assets/glb_tests.rs)

- **Проблема:** `visit_node` ограничивает только глубину (`MAX_GLTF_NODE_DEPTH = 64`), но не общее число посещений узлов — компактный `.glb` с бинарным DAG из 30 пустых узлов порождает $2^{30}$ рекурсивных вызовов. Кроме того, `reader.read_indices().into_u32().collect()` аллоцирует вектор без предварительной проверки длины, а вырожденные треугольники отбрасываются в `emit_triangle` без учёта в `MAX_GLB_TRIANGLES`.
- **Выбранный вариант:**
  - строгое соблюдение спецификации glTF 2.0 §3.7.3.1 (граф узлов обязан быть деревом): отслеживать `visited_nodes: Vec<bool>` (запрет повторного посещения одного и того же узла) + жёсткий лимит `MAX_GLTF_NODE_VISITS = 65_536`;
  - `O(1)`-проверка `prim.indices().map(|a| a.count())` **до** вызова `.collect()` против `MAX_GLB_TRIANGLES * 3`;
  - счётчик `processed_triangles`, включающий отброшенные вырожденные грани, с проверкой против `MAX_GLB_TRIANGLES`.
- **Почему лучше альтернативы (таймаут в отдельном потоке):** детерминированный `O(1)` отказ ещё до аллокации памяти, мгновенное завершение без гонок и накладных расходов на потоки.
- **Критерий проверки:** unit-тесты на циклический/DAG `.glb` и `.glb` с избыточным числом вырожденных индексов.

### ✅ 1.3. Корректная валидация портретных сцен, `first/mid/last` framing и автоподсказка `--depth-range`
**Файлы:** [src/cli.rs](../src/cli.rs), [src/commands/basic.rs](../src/commands/basic.rs), [src/lua_rt/mod.rs](../src/lua_rt/mod.rs), [src/telemetry.rs](../src/telemetry.rs)

- **Проблема:** в [src/lua_rt/mod.rs](../src/lua_rt/mod.rs) зашито `build_uniforms(1920, 1080, ...)`, из-за чего на портретных сценах (`1080×1920`) флаги `clipped` / `outside_safe_frame` / `bbox_norm` неверны. Кроме того, даже с `--all-frames` функция `analyze_frame_framing` вызывается только на `mid_frame`.
- **Выбранный вариант:**
  - добавить опциональные `--width` / `--height` в команду `validate` (и поддержку опциональных полей `width`/`height` в корневой таблице `.luau` с приоритетом флагов CLI);
  - проверять видимость и клиппинг `LEAD` на `first`, `mid` и `last` кадрах каждого шота (добавляя сообщения в `framing[].notes` без ломки структуры `ShotFraming`);
  - вычислять и возвращать в JSON `suggested_depth_range: Option<[f32; 2]>` по минимальной/максимальной view-space глубине не-фоновой геометрии.
- **Почему лучше альтернативы (всегда прогонять полную телеметрию на каждом кадре):** `first`/`mid`/`last` сохраняют мгновенный отклик `validate` (`~4 ms`), одновременно отлавливая выходы объекта за кадр в начале и конце плана.
- **Критерий проверки:** тест `validate --width 1080 --height 1920 --json` на портретной сцене и проверка `suggested_depth_range`.

### ✅ 1.4. Консистентность Luau stdlib, `--still` без чётности и структурированные `--json` ошибки
**Файлы:** [src/lua_rt/stdlib.rs](../src/lua_rt/stdlib.rs), [src/lua_rt/mod.rs](../src/lua_rt/mod.rs), [src/commands/render/mod.rs](../src/commands/render/mod.rs), [src/cli.rs](../src/cli.rs), [src/main.rs](../src/main.rs), [src/scene/primitives.rs](../src/scene/primitives.rs)

- **Проблемы:**
  - `mix` и `catmull_rom` принимают только `Value::Vector(_)`, игнорируя `{x, y, z}`-таблицы, которые поддерживаются в остальных функциях через `value_to_vec3`;
  - `cmd_render` вызывает `validate_resolution(..., true)` с сообщением про `yuv420p` даже для `--still` и `--no-video`;
  - при ошибке с `--json` сообщение печатается только обычным текстом в `stderr`, а `stdout` пуст;
  - `check_cap` в [src/scene/primitives.rs](../src/scene/primitives.rs) проверяет только `MAX_TRIANGLES`, не учитывая суммарный бюджет `MAX_EFFECTIVE_TRIANGLES`.
- **Выбранный вариант:**
  - перевести `mix` и `catmull_rom` на проверку обоих представлений (вектор или таблица `{x, y, z}`);
  - расширить `format_luau_error` подсказками для частых ошибок LLM: вызов через точку (`scene.box(...)` вместо `scene:box(...)`) и C++-комментарии (`//`);
  - в `cmd_render` вычислять `let for_video = args.still.is_none() && !args.no_video;` и передавать в `validate_resolution`;
  - добавить `Cli::wants_json(&self) -> bool` и единый вывод ошибки `{"ok":false,"schema_version":1,"error":"..."}` при сбое команды в JSON-режиме;
  - дополнить `check_cap` проверкой `self.total_triangles().saturating_add(extra) > MAX_EFFECTIVE_TRIANGLES`.
- **Критерий проверки:** unit-тесты `mix`/`catmull_rom` с таблицами, тест нечётного разрешения в `--still`, тест JSON-ошибки с ненулевым exit code и тест подсказок ошибок Luau.

---

## Волна 2 — Качество картинки, тени и управляющие пассы (`v0.3.1-b`)

### ✅ 2.1. Per-fragment (Phong) освещение и гладкие аналитические нормали примитивов
**Файлы:** [src/shader/preview.wgsl](../src/shader/preview.wgsl), [src/assets/primitives.rs](../src/assets/primitives.rs), [src/cpu_raster/mod.rs](../src/cpu_raster/mod.rs), [src/cpu_raster/passes.rs](../src/cpu_raster/passes.rs)

- **Проблема:** сейчас `apply_lighting` выполняется в вершинном шейдере (Gouraud), хотя `v.normal` всё равно интерполируется до фрагментного шейдера. Одновременно `Sphere`, `Cylinder` и `Cone` в [src/assets/primitives.rs](../src/assets/primitives.rs) строятся с плоскими нормалями (`flags: 0`), из-за чего низкополигональные примитивы выглядят гранёными в пассе `normal`.
- **Выбранный вариант:**
  - перенести `apply_lighting` из `vs_surface` / `vs_instanced` в `fs_surface`, передавая базовый цвет и плоский флаг `@location(4) @interpolate(flat) flags: u32` (`bit 0 = is_ink`, `bit 1 = is_shadow`) — **без изменения размеров GPU-буферов**;
  - в `src/cpu_raster/` оставить быстрый путь для `flat_shading == true` (свет считается один раз на треугольник), а для `smooth` — выполнять попиксельное освещение по интерполированной нормали;
  - в [src/assets/primitives.rs](../src/assets/primitives.rs) генерировать гладкие нормали (`MESH_TRI_SMOOTH_NORMAL`) для `Sphere` (`v.normalize()`), боковых стенок `Cylinder` (крышки остаются плоскими) и боковой поверхности `Cone` (основание плоское; для апекса конуса использовать нормаль по среднему азимуту сектора, чтобы избежать вырожденного нуля в вершине).
- **Почему лучше альтернативы (оставить Gouraud и поднять сегментацию):** заметно меньше треугольников, идеально гладкий `--pass normal` для видео-моделей/ControlNet и отсутствие полос Маха на `.glb`.
- **Критерий проверки:** обновить/прогнать тесты паритета GPU ↔ CPU на всех 6 пассах; проверить гладкость градиента нормалей на `Sphere(12)` и `Cylinder(12)` и сохранение плоских торцов крышек.

### ✅ 2.2. Двухэтапное улучшение теней (Этап A выполнен; Этап B Shadow Map запланирован на `v0.3.2`)
**Файлы:** [src/scene/types.rs](../src/scene/types.rs), [src/scene/mod.rs](../src/scene/mod.rs), [src/shader/preview.wgsl](../src/shader/preview.wgsl), [src/cpu_raster/mod.rs](../src/cpu_raster/mod.rs), [src/cpu_raster/passes.rs](../src/cpu_raster/passes.rs)

- **Проблема:** текущая проекция на `ground_y` рисует тень плоским серым `[74, 73, 76]`, затирая цвет грунта, процедурную метровую сетку и дымку; а на геометрии `SET` (мосты, пандусы, крыши) тень проваливается вниз.
- **Выбранный вариант (два этапа):**
  - **Этап A (`v0.3.1`, обязательно):** сохранить сверхбыстрый `Depth32Float` без stencil и без двойного затемнения, но расширить `CameraUniforms` со `144 B` до `160 B` полем `ground_color: [f32; 4]` (обновить compile-time assert и `preview.wgsl`, сохранив читаемость и запас под будущие флаги). В `fs_surface` при `is_shadow` затенять реальный цвет земли (`ground_rgb * 0.58`) с сохранением `ground_grid_factor` и атмосферной дымки `haze`.
  - **Этап B ([PLAN-V032.md](PLAN-V032.md), `v0.3.2`, важный опциональный — `--shadows planar|map|off`):** отдельный ортогональный `2048×2048` `Depth32Float` shadow map с `DepthBiasState` (slope-scaled bias) и 2×2 PCF на GPU (`512×512` на CPU), с автоподгоном фрустума под видимую область (`min(far_fog, 80 m)`). Режим `--shadows planar` остаётся быстрым значением по умолчанию для `--draft` и `--cpu-raster`.
- **Почему двухэтапный выбор надёжнее немедленной замены на shadow map:** сохраняет высокую скорость `--cpu-raster`, не вносит артефакты shadow acne / peter-panning на сценах от `5 m` до `200 m`, при этом сразу чинит сетку и цвет земли под тенями.
- **Критерий проверки:** обновить проверку размера `CameraUniforms == 160`, пиксельный тест того, что линия метровой сетки остаётся различимой внутри области тени на GPU и CPU, и тест совпадения оттенка тени с цветом грунта.

### ✅ 2.3. Улучшение материалов `.glb` без тяжёлого PBR
**Файлы:** [src/assets/glb.rs](../src/assets/glb.rs)

- **Проблема:** сейчас из glTF читаются только `baseColorFactor` и `COLOR_0`; текстурированные модели с `baseColorFactor = [1, 1, 1, 1]` выглядят полностью белыми, а светящиеся детали (фары, маяки, экраны) затеняются как обычный матовый пластик.
- **Выбранный вариант:**
  - учитывать `emissive_factor`: при яркости выше `0.5` автоматически выставлять `INK_FLAG`, чтобы эмиссивные детали оставались яркими в `guide`;
  - при наличии встроенной PNG-текстуры `baseColorTexture` и белом `baseColorFactor` вычислять её средний sRGB-цвет с помощью уже подключённого крейта `png` (с жёсткими лимитами безопасности: размер стороны `<= 4096×4096`, декодированный буфер `<= 16 MiB`).
- **Почему лучше альтернативы (полные текстурные атласы и PBR-материалы):** сохраняет компактность `MeshTriangle` (`64 B`), не требует UV-координат/сэмплеров/мипмапов и новых крейтов, при этом убирает эффект «меловых» моделей в превизе.
- **Критерий проверки:** unit-тесты на эмиссивный материал и на `.glb` со встроенной PNG-текстурой (включая отказ при превышении лимита размера).

### ✅ 2.4. Новый управляющий пасс `edge` (силуэтный лайнарт) и отсрочка `flow`
**Файлы:** [src/scene/types.rs](../src/scene/types.rs), [src/shader/preview.wgsl](../src/shader/preview.wgsl), [src/cpu_raster/mod.rs](../src/cpu_raster/mod.rs), [src/gpu/renderer.rs](../src/gpu/renderer.rs)

- **Выбранный вариант для `edge`:** screen-space 3×3 Sobel по разрывам `depth` + `normal` + `matte` ID (одинаковый алгоритм на GPU и CPU). В отличие от `wire`, не рисует диагонали триангуляции и даёт чистый архитектурный лайнарт для ControlNet/Lineart conditioning.
- **Почему `flow` (2D optical flow) сознательно отложен в `v0.4+`:** в процедурном immediate-mode рендере нет стабильных ID объектов между кадрами. Без явных идентификаторов инстансов и трекинга трансформаций между `t` и `t+1` честный motion-vector pass невозможен, а приближение только по ego-motion камеры создаст вводящие в заблуждение артефакты на движущихся актёрах.
- **Критерий проверки:** тест `edge` на сцене с кубом и перекрывающимся цилиндром (линии есть на силуэте и рёбрах с изломом нормали, отсутствуют на диагоналях плоских граней) + паритет GPU ↔ CPU.

---

## Волна 3 — Телеметрия окклюзий и эргономика Luau для AI-агентов (`v0.3.1-c`)

### ✅ 3.1. Детектор окклюзий `LEAD` / `SECOND` на базе низкоразрешённого CPU `matte` (`160×90`)
**Файлы:** [src/telemetry.rs](../src/telemetry.rs), [src/cpu_raster/mod.rs](../src/cpu_raster/mod.rs), [src/lua_rt/mod.rs](../src/lua_rt/mod.rs)

- **Проблема:** по данным [BENCHMARK.md](BENCHMARK.md), **3 из 4 реальных ошибок блокинга** в `courier_run.luau` (`S03`, `S05`, `S06`) связаны с перекрытием бегуна ящиком или колонной. Геометрическая проекция точек в [src/telemetry.rs](../src/telemetry.rs) окклюзии не видит.
- **Выбранный вариант:** компактный `OcclusionProbe` поверх существующего `cpu_raster` с разрешением по длинной стороне `160 px` с сохранением aspect ratio (`160×90` = 14 400 пикселей, `< 0.5 ms` на кадр):
  1. Растеризует всю сцену в `(zbuf_all, group_buf)` (`u8` ID группы на пиксель, `~14 КБ` — целиком помещается в L1-кэш).
  2. Отдельно растеризует геометрию целевой группы (`LEAD`, `SECOND`) в `zbuf_actor` без декораций (`SET`/`PROP`).
  3. Вычисляет точные `visible_pixels`, `unoccluded_pixels`, `occluded_percent` и `screen_coverage_percent`. При `occluded_percent >= 50%` добавляет мягкую заметку в `framing[].notes` (например, `"LEAD 68% occluded by foreground geometry on frame 195"`).
- **Почему лучше альтернативы (raycast-сэмплинг или анализ пересечения AABB):** ноль ложных срабатываний на пустых углах AABB, точный результат для сложных `.glb`-силуэтов, работает на CPU прямо в `validate` без запуска GPU и напрямую ловит главный класс ошибок агента до первого рендера PNG.
- **Критерий проверки:** unit- и интеграционные тесты: полностью открытый актёр (`occluded_percent ≈ 0%`), частично/полностью скрытый за стеной `SET` (`occluded_percent >= 50%`, есть заметка в `notes`).

### ✅ 3.2. Песочный `include("shared/props.luau")` для модульных сцен
**Файлы:** [src/lua_rt/mod.rs](../src/lua_rt/mod.rs), [src/lua_rt/stdlib.rs](../src/lua_rt/stdlib.rs), [src/assets/mod.rs](../src/assets/mod.rs)

- **Выбранный вариант:** переиспользовать path-traversal / symlink-escape песочницу из [src/assets/mod.rs](../src/assets/mod.rs) (разрешены только относительные пути с расширением `.luau` внутри `scene_root` или `--assets-dir`), ввести лимит глубины вложенности `<= 8`, защиту от циклических импортов, кэширование результата на уровне VM и `table.freeze` для возвращаемой таблицы, чтобы `stage(scene, beat)` оставалась чистой и детерминированной при `--jobs N`.
- **Почему лучше альтернативы (полноценный `require`):** в песочнице Luau глобальный `require` открывает риск мутабельного общего состояния и непредсказуемого поиска путей; read-only `include` с жёсткой привязкой к корню сцены полностью безопасен.
- **Критерий проверки:** тесты на корректный `include`, кэширование, блокировку `../`, абсолютных путей, symlink escape, циклических импортов и попытку мутации замороженной таблицы.

---

## Волна 4 — Производительность, отказоустойчивость записи и лимиты GPU (`v0.3.1-d`)

### ✅ 4.1. Параллельное завершение `VideoWriter` при `--passes`
**Файлы:** [src/video/writer.rs](../src/video/writer.rs), [src/commands/render/sink.rs](../src/commands/render/sink.rs)

- **Проблема:** в [src/commands/render/sink.rs](../src/commands/render/sink.rs) писатели завершаются последовательно: пока первый `ffmpeg` докодирует хвост, пишет `+faststart` и проходит `ffprobe` + `sha256`, остальные 4 процесса ждут закрытия `stdin`.
- **Выбранный вариант:** разделить `VideoWriter::finish()` на два шага: `close_stdin(&mut self)` (немедленный `drop(self.tx.take())`) и `wait_and_verify(self)`. В `FrameSink::finish` сначала закрыть `stdin` **всех** писателей, затем дождаться их и выполнить `verify_mp4` + `sha256_file` параллельно через `std::thread::scope`.
- **Почему лучше альтернативы (асинхронный runtime):** `std::thread::scope` уже используется в проекте, не тянет `tokio` и даёт мгновенное перекрытие докодирования всех пассов.
- **Критерий проверки:** существующие тесты `--passes` остаются зелёными; при сбое одного из процессов остальные корректно завершаются без осиротевших `.tmp-*.mp4`.

### ✅ 4.2. Triple-buffering геометрии (`tri_buffer`, `instance_buffer`) и лимиты адаптера GPU
**Файлы:** [src/gpu/renderer.rs](../src/gpu/renderer.rs), [src/gpu/pipeline.rs](../src/gpu/pipeline.rs)

- **Проблема:** uniform-буферы в [src/gpu/renderer.rs](../src/gpu/renderer.rs) тройные (`[wgpu::Buffer; 3]`), а `tri_buffer` и `instance_buffer` — одиночные; перезапись SSBO через `queue.write_buffer` вынуждает wgpu/Vulkan вставлять барьер `SHADER_READ → COPY_DST` между кадрами. Кроме того, запрашивается `wgpu::Limits::default()` (`128 MiB` на storage-буфер), хотя `MAX_RETAINED_TRIANGLES` (`1.5M × 64 B = 96 MiB`) уже близок к этому порогу.
- **Выбранный вариант:**
  - перевести `tri_buffer` и `instance_buffer` на массив `[wgpu::Buffer; RING_SIZE]` с отдельным индексом `geo_slot`, который переключается **ровно один раз в `upload_frame`**, а не в `submit_pass`! Это критический инвариант: все проходы `--passes` одного кадра обязаны читать один и тот же `geo_slot`, при этом кадр `N+1` не сериализуется барьером поверх кадра `N`;
  - запрашивать `max_storage_buffer_binding_size` и `max_buffer_size` из `adapter.limits().min(512 MiB)` вместо фиксированных `128 MiB`.
- **Критерий проверки:** тест многопассового `--passes` с меняющейся геометрией на каждом кадре (GPU ↔ CPU паритет) и проверка на синтетической сцене `120k` tris/кадр.

### ✅ 4.3. Устранение лишних аллокаций при `--jobs > 1`, параллельный `validate --all-frames` и атомарная запись PNG/JSON
**Файлы:** [src/commands/render/mod.rs](../src/commands/render/mod.rs), [src/commands/render/pipeline.rs](../src/commands/render/pipeline.rs), [src/lua_rt/mod.rs](../src/lua_rt/mod.rs), [src/inspect/png_io.rs](../src/inspect/png_io.rs)

- **Выбранный вариант:**
  - не создавать неиспользуемый `CpuRasterizer` (с `zbuf` `~8 MiB` для `1080p`) на главном потоке, когда `effective_jobs > 1` (поднимать воркеры напрямую);
  - добавить флаг `--jobs` для `validate --all-frames`, переиспользуя пул независимых `mlua::Lua` VM;
  - писать PNG ([src/inspect/png_io.rs](../src/inspect/png_io.rs)) и JSON-манифест ([src/commands/render/mod.rs](../src/commands/render/mod.rs)) через временный файл `.<name>.tmp-<pid>-<seq>` + `std::fs::rename` с RAII-очисткой при ошибке (по аналогии с `VideoWriter`), защищая артефакты от повреждения при `Ctrl-C`.
- **Критерий проверки:** unit-тест атомарной записи (при сбое/существовании целевого файла не остаётся мусора) и интеграционный тест `validate --all-frames --jobs 4`.

---

## Волна 5 — Архитектурная подготовка к `v0.4` (`postprod`), CI и стабилизация контрактов

### ✅ 5.1. Выделение `GpuContext` (`src/gpu/context.rs`)
- Вынести `instance`, `adapter`, `device`, `queue`, `adapter_info` и `max_storage_binding_size` из `HeadlessRenderer` ([src/gpu/renderer.rs](../src/gpu/renderer.rs)) в переиспользуемую структуру `GpuContext` (новый модуль `src/gpu/context.rs`).
- **Зачем:** единая точка выбора адаптера, инициализации лимитов и работы с `ReadbackRing` для обоих пайплайнов — `render` и будущего `postprod`.

### ✅ 5.2. Валидатор ABI пользовательских WGSL (`validate --shader fx.wgsl`) через `naga`
- **Стандартная прелюдия:** автоматически подставлять `PostUniforms`, `srgb_to_linear`, `linear_to_srgb`, `luma` и `hash21` перед пользовательским `fx.wgsl`, но вычитать число строк прелюдии из позиций ошибок `naga`, чтобы диагностика всегда указывала точные `fx.wgsl:line:col`.
- **Проверка контракта ABI и безопасности:** валидировать `@group(0)` bindings (`uniform`, `texture_2d<f32>`, `sampler`), наличие entry point `fs_main` и запрещать небезопасные для LLM-шейдеров конструкции (`STORAGE_TEXTURE`, atomics), снижая риск GPU TDR-зависаний.
- **Проектирование ядра `postprod`:** ping-pong текстуры `Rgba8Unorm` в памяти GPU для цепочки из 2–3 шейдеров без лишних пайпов, двойной ring-buffer (`upload_ring` + `readback_ring`), `--draft` даунскейл прямо в декодере `ffmpeg` и сохранение аудиодорожки (`-map 0:v -map 1:a? -c:a copy`).

### ✅ 5.3. Версионирование JSON, Nix `flake.lock`, CI и актуальные бенчмарки
**Файлы:** [.github/workflows/ci.yml](../.github/workflows/ci.yml), [docs/BENCHMARK.md](BENCHMARK.md), [README.md](../README.md), [README.ru.md](../README.ru.md), [skill/references/luau-api.md](../skill/references/luau-api.md)

- Добавить поле `schema_version: 1` во все `--json` ответы (`doctor`, `validate`, `render`, `diff`, `info`, `list`, `inspect-glb` и единый JSON-формат ошибок).
- Зафиксировать `flake.lock` и добавить `nix flake check` / smoke-тест релизной сборки в [.github/workflows/ci.yml](../.github/workflows/ci.yml).
- Актуализировать замеры в [BENCHMARK.md](BENCHMARK.md), [README.md](../README.md) и [README.ru.md](../README.ru.md) (устранить расхождение между шапкой `8.4 МБ` и таблицей `7.6 МБ` от `v0.1.3`, добавить цифры GPU-инстансинга `.glb`, `v0.3.x` и эффекта от triple-buffering SSBO / параллельного завершения `ffmpeg`).

---

## Сводная матрица приоритетов и рисков

| Волна | Задача | Основные файлы | Сложность | Риск | Эффект | Выбранный вариант |
| --- | --- | --- | :---: | :---: | :---: | --- |
| 1 | 1.1. Нормали при `det < 0` | `glb.rs`, `scene/types.rs`, `preview.wgsl`, `cpu_raster/mod.rs` | Низкая | Низкий | Высокий | `cofactor` с инверсией знака при `det < 0` |
| 1 | 1.2. DAG-бомба и индексы в `.glb` | `glb.rs`, `assets/mod.rs`, `glb_tests.rs` | Низкая | Низкий | Высокий | `visited_nodes` + `MAX_GLTF_NODE_VISITS` + проверка до `collect()` |
| 1 | 1.3. Портретный `validate`, `first/mid/last`, `--depth-range` | `cli.rs`, `basic.rs`, `lua_rt/mod.rs`, `telemetry.rs` | Средняя | Низкий | Высокий | `--width`/`--height` + `suggested_depth_range` |
| 1 | 1.4. `mix`/`catmull_rom`, `--still`, JSON-ошибки, cap | `stdlib.rs`, `render/mod.rs`, `cli.rs`, `main.rs`, `primitives.rs` | Низкая | Низкий | Средний–высокий | Единый парсинг векторов + `Cli::wants_json()` |
| 2 | 2.1. Phong shading + гладкие примитивы | `preview.wgsl`, `assets/primitives.rs`, `cpu_raster/*` | Средняя | Низкий–средний | Очень высокий | Свет в `fs_surface` + `flags` без роста буферов; гладкие нормали боковин |
| 2 | 2.2. Тени (Этап A: цвет грунта; Этап B: Shadow Map) | `scene/*`, `preview.wgsl`, `cpu_raster/*` | Низкая (A) / Высокая (B) | Низкий (A) / Средний (B) | Высокий | Сначала `ground_color` (`CameraUniforms` `160 B`), затем опц. `--shadows map` |
| 2 | 2.3. Материалы `.glb` (`emissive`, avg PNG) | `glb.rs` | Низкая–средняя | Низкий | Средний–высокий | `INK_FLAG` для эмиссии + средний цвет PNG (крейт `png`) |
| 2 | 2.4. Пасс `edge` (и отсрочка `flow`) | `scene/types.rs`, `preview.wgsl`, `cpu_raster/mod.rs`, `gpu/renderer.rs` | Средняя | Средний | Высокий | 3×3 Sobel по `depth + normal + matte` |
| 3 | 3.1. Детектор окклюзий в `validate` | `telemetry.rs`, `cpu_raster/mod.rs`, `lua_rt/mod.rs` | Средняя | Низкий | Очень высокий | `OcclusionProbe` `160×90` CPU `matte` (`zbuf_all` vs `zbuf_actor`) |
| 3 | 3.2. Песочный `include()` в Luau | `lua_rt/*`, `assets/mod.rs` | Средняя | Низкий | Средний | Песочница `AssetRegistry`, глубина `<= 8`, `table.freeze` |
| 4 | 4.1. Параллельный `VideoWriter::finish` | `video/writer.rs`, `render/sink.rs` | Низкая | Низкий | Средний–высокий | `close_stdin()` всем → `std::thread::scope` wait/verify |
| 4 | 4.2. Triple-buffered SSBO + лимиты GPU | `gpu/renderer.rs`, `gpu/pipeline.rs` | Средняя | Средний | Высокий (100k+ tris) | `geo_slot` на кадр в `upload_frame` + лимиты до `512 MiB` |
| 4 | 4.3. Убрать лишний `CpuRasterizer`, паралл. `validate`, атомарная запись | `render/*`, `lua_rt/mod.rs`, `png_io.rs` | Низкая–средняя | Низкий | Средний | Ленивая инициализация + temp-file/rename с RAII |
| 5 | 5.1–5.3. `GpuContext`, `validate --shader`, `schema_version`, Nix/CI/доки | `src/gpu/context.rs` (новый), `ci.yml`, `README*.md`, `BENCHMARK.md` | Средняя | Низкий | Высокий (фундамент `v0.4`) | Выделенный контекст + прелюдия WGSL со сдвигом строк |

---

## Итоги проверки (`v0.3.1`, RTX 3060 Vulkan + FFmpeg 9.0.1)

| Метрика | Значение |
| --- | ---: |
| Размер release-бинаря (`target/release/mg-render`, thin LTO, stripped) | **`8.5 MiB`** (`8,923,376 B`) |
| `cargo fmt --check` / `cargo clippy --all-targets -- -D warnings` | **OK / `0` замечаний** |
| Unit-тесты (`cargo test --bin mg-render`) | **`37/37` OK** (`0.14 s`) |
| Пиксельные и интеграционные тесты (`tests/pixel_regression/`) | **`25/25` OK** (`9.60 s`, включая RTX 3060 GPU↔CPU по всем 7 пассам) |
| `validate examples/courier_run.luau --json` (`160×90` occlusion + `first/mid/last` + `depth`) | **`19.37 ms`** (`0` warnings, `suggested_depth_range=[0.1, 69.5]`) |
| `validate examples/courier_run.luau --all-frames` (`528f`) | `48.10 ms` (`--jobs 1`) → **`18.60 ms`** (`--jobs 4`, **`2.59×`**) |
| `render examples/glb_showcase.luau --draft --contact-sheet` (`96f`, `.glb` + instancing) | **`0.73 s`** (`retained=4`, `zero_copy=true`) |
| `render examples/courier_run.luau --draft --contact-sheet --cuts --guides` (`528f`, MSAA 4×) | **`1.19 s`** |
| `render examples/starter.luau --draft --frames 24 --passes guide,depth,matte,wire,normal,edge` | **`0.51 s`** (6 синхронных MP4, параллельный `VideoWriter::finish`) |
| `nix-instantiate --parse flake.nix` + `nix flake lock` | **OK** (`flake.lock` создан) |

---

## Инварианты, проверка и правило ресурсосбережения

### Обязательные проверки после каждой волны
```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --profile fast-release
```

### Ключевые инварианты, которые нельзя нарушать
- Размеры структур GPU ABI (`Triangle = 48 B`, `MeshTriangle = 64 B`, `InstanceData = 80 B`; `CameraUniforms = 144 B` → `160 B` в задаче 2.2 с обновлением compile-time assert и WGSL).
- Reversed-Z depth (очистка `0.0`, сравнение `GreaterEqual` / `>=`).
- Uniform control flow для `fwidth` в [src/shader/preview.wgsl](../src/shader/preview.wgsl).
- Изоляция пассов: MSAA `4×` и `--guides` только для визуальных пассов (`guide`, `clean`, `wire`).
- Индекс `geo_slot` переключается **строго один раз на кадр** в `upload_frame`, а не на каждый проход `--passes`.
- Совместимость с MSRV Rust `1.88` и кроссплатформенными `#[cfg(...)]` гардами.

### Правило ресурсосбережения при сборке
- Сохранять настройки в [.cargo/config.toml](../.cargo/config.toml) (`jobs = 4`, линкер `lld`) и [Cargo.toml](../Cargo.toml) (`opt-level = 2` для зависимостей в `dev`, профиль `fast-release`).
- Во время активной разработки полагаться на `cargo check`, `cargo test` и `cargo build --profile fast-release`.
- Запускать `cargo build --release` **только в конце волны**; после обновления `~/.local/bin/mg-render` очищать `cargo clean --release`, сохраняя `target/debug/`.
