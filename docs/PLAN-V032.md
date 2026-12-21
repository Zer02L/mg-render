# План `v0.3.2` — Shadow Map (`--shadows planar|map|off`)

> **Статус и приоритет:** **Важный опциональный этап** (не блокирует релиз `v0.4.0` и `v1.0`, но критически полезен для многоуровневых 3D-сцен — мостов, пандусов, платформ, крыш, интерьеров и самозатенения объектов). Опирается на `v0.3.1` (`CameraUniforms = 160 B`, per-fragment Phong shading, `GpuContext`), **`0` новых Cargo-зависимостей**, строгий паритет GPU ↔ CPU.

Документ выносит в отдельный план Этап B задачи 2.2 из [PLAN-V031.md](PLAN-V031.md) и дополняет дорожную карту [PLAN-ROADMAP.md](PLAN-ROADMAP.md).

---

## 1. Мотивация и граница применимости

После Этапа A (`v0.3.1`) режим плоских теней (`planar`) сохраняет цвет грунта (`ground_color`), процедурную метровую сетку и атмосферную дымку практически без накладных расходов. Однако у плоской проекции на `ground_y` есть принципиальное ограничение: **тень не ложится на другую 3D-геометрию** (`SET`/`PROP` — мосты, эстакады, пандусы, крыши, стены, ящики) и не создаёт самозатенения — она всегда проваливается вниз на плоскость `ground_y`.

| Режим `--shadows` | Механизм | Когда использовать |
| --- | --- | --- |
| `planar` *(по умолчанию)* | Проекция геометрии на `ground_y`, затемнение `lit * 0.42` с сохранением сетки и дымки | Быстрый превиз, `--draft`, плоский грунт, минимальная нагрузка в `--cpu-raster` |
| `map` *(вводимый в `v0.3.2`)* | Ортогональный depth-pass (`2048×2048` `Depth32Float` GPU / `512×512` CPU) + `2×2` PCF | Многоуровневые сцены (`SET`/`PROP`), архитектура, контактные тени на машинах/крышах/стенах, самозатенение |
| `off` | Все проходы теней и вычисления shadow map пропущены | Максимальная скорость, чистый технический/плоский превиз без теней |

---

## 2. CLI, Luau и JSON-контракт

- **Новый enum `ShadowMode`** в [src/scene/types.rs](../src/scene/types.rs):
  ```rust
  #[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum, Serialize)]
  #[serde(rename_all = "lowercase")]
  pub enum ShadowMode {
      #[default]
      Planar,
      Map,
      Off,
  }
  ```
- **Флаг CLI `--shadows <planar|map|off>`** (по умолчанию `planar`) в `RenderArgs` ([src/cli.rs](../src/cli.rs)).
- **JSON-манифест (`schema_version: 1`):** фиксировать выбранный режим `shadows: "planar" | "map" | "off"` в `RenderReport` ([src/commands/render/mod.rs](../src/commands/render/mod.rs)).
- **Фиксированное разрешение shadow map в MVP:** не добавлять флаг `--shadow-res` — закрепить `2048×2048` на GPU и `512×512` на CPU, чтобы CLI оставался компактным и детерминированным.
- **Взаимодействие с Luau `scene:shadows(bool)` и `INST_FLAG_CAST_SHADOW`:**
  - `Scene::shadows` ([src/scene/mod.rs](../src/scene/mod.rs)) и `INST_FLAG_CAST_SHADOW` (`bit 1` в `InstanceData::flags`) сохраняют смысл в обоих теневых режимах.
  - Если `--shadows off`, `!scene.shadows` или `sun_dir.y <= 0.01`, любая теневая работа полностью пропускается.
  - В режиме `map`:
    - **кастеры** (рисуются в shadow map): все группы, кроме `GROUND` (`0`), `FX` (`10`) и `BACKDROP` (`11`), а для инстансов — дополнительно проверяется `(inst.flags & INST_FLAG_CAST_SHADOW) != 0`;
    - **приёмники** (сэмплируют shadow map): `GROUND`, `SET`, `PROP`, `LEAD`, `SECOND`, `CROWD`, кроме материалов с флагом `INK_FLAG` (unshaded/emissive).
- **Строгая изоляция пассов:** как и `planar`, режим `map` применяется **только** к `RenderPass::Guide` и никогда не затрагивает `clean`, `wire`, `depth`, `matte`, `normal` и `edge`.

---

## 3. Математика ортогонального светового фрустума (без shadow swimming)

Вынести расчёт матриц и параметров в отдельный чистый модуль `src/scene/shadow.rs` (или в `src/scene/math.rs`), единый для GPU и CPU.

1. **Ортонормированный базис света:**
   - `light_dir = -sun_dir.normalize()`;
   - защита от сингулярности в зените: если `sun_dir.y.abs() > 0.99`, в качестве опорного `up` использовать `(0.0, 0.0, 1.0)`, иначе `(0.0, 1.0, 0.0)`;
   - построить правую тройку `(light_right, light_up, light_dir)`.
2. **Описывающая сфера усечённого фрустума камеры + texel snapping:**
   - взять ближнюю/дальнюю плоскости камеры в диапазоне `near .. min(far_fog, 80.0)`, вычислить 8 углов фрустума и минимальную описывающую сферу `(center, radius)` (инвариантна к повороту камеры);
   - перевести `center` в координаты света, вычислить размер текселя `texel_size = 2.0 * radius / shadow_res` и округлить `(center_ls.x, center_ls.y)` до ближайшего кратного `texel_size`.
   - **Почему это лучше плотного AABB:** при панорамировании и вращении камеры границы теней не «плывут» и не мерцают (нет shadow edge shimmering).
3. **Запас назад для кастеров (`back-extended z_near`):**
   - сдвинуть `z_near` фрустума света назад вдоль `sun_dir` на `caster_pad = radius.max(40.0)`, чтобы высокие здания, колонны или мосты за спиной камеры продолжали отбрасывать тени в кадр.
4. **Диапазон глубины `[0.0, 1.0]` и `CompareFunction::LessEqual`:**
   - в отличие от основного перспективного рендера (reversed-Z `[1, 0]`, `GreaterEqual`), для ортогональной карты теней выбирается стандартный линейный `[0.0, 1.0]` и `LessEqual`:
     - у ортографической проекции равномерная точность глубины по всему диапазону, reversed-Z не даёт выигрыша;
     - положительный `DepthBiasState` (`constant`, `slope_scale`) работает предсказуемо и одинаково на Vulkan/Metal/DX12 без инверсии знаков;
     - напрямую сочетается с `sampler_comparison` (`LessEqual`) и `textureSampleCompareLevel`.

---

## 4. GPU-архитектура и ABI (`wgpu`)

### Сохранение существующих раскладок
Существующие структуры остаются **без изменений**:
- `Triangle = 48 B`
- `MeshTriangle = 64 B`
- `InstanceData = 80 B`
- `CameraUniforms = 160 B`

### Новая группа `@group(2)` и `ShadowUniforms` (`80 B`)
```rust
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct ShadowUniforms {
    pub light_vp: [[f32; 4]; 4], // 64 B: ortho world -> light clip [0..1]
    pub params: [f32; 4],        // 16 B: inv_shadow_res, normal_bias, shadow_strength, map_enabled
}
const _: () = assert!(std::mem::size_of::<ShadowUniforms>() == 80);
```

- `@group(2) @binding(0)`: `var<uniform> shadow_u: ShadowUniforms;` (тройной буфер `[wgpu::Buffer; RING_SIZE]`, синхронный с основным слотом кадра).
- `@group(2) @binding(1)`: `var shadow_tex: texture_depth_2d;`
- `@group(2) @binding(2)`: `var shadow_sampler: sampler_comparison;` (`CompareFunction::LessEqual`, линейная фильтрация для аппаратного PCF).
- **Dummy-текстура для `planar`/`off`:** одна `1×1` `Depth32Float` текстура, очищенная в `1.0`, привязывается к `@group(2)` при выключенном `map`, чтобы не плодить пермутации основных пайплайнов и WGSL-шейдеров.

### Depth-only проход карты теней
- Текстура `2048×2048` `Depth32Float` (`RENDER_ATTACHMENT | TEXTURE_BINDING`), `sample_count: 1`.
- Пайплайн без фрагментного шейдера (`fragment: None`), `cull_mode: None`, `depth_write_enabled: Some(true)`, `depth_compare: Some(CompareFunction::LessEqual)`, `DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 }`.
- Две вершинные точки входа в [src/shader/preview.wgsl](../src/shader/preview.wgsl): `vs_shadow_surface` и `vs_shadow_instanced`, читающие геометрию из того же `geo_slot` (`tri_buffers[gs]`, `instance_buffers[gs]`, `mesh_triangles`).
- Выполняется **не более одного раза на кадр** (только когда среди запрошенных пассов есть `RenderPass::Guide` и активен `ShadowMode::Map`), внутри того же `CommandEncoder` непосредственно перед проходом `guide`.

### Сэмплирование в `fs_surface` ([src/shader/preview.wgsl](../src/shader/preview.wgsl))
- Передавать интерполируемую мировую позицию `world_pos: vec3<f32>` из `vs_surface` / `vs_instanced` (не меняя размеры storage-буферов).
- Использовать **`textureSampleCompareLevel(..., 0.0)`** вместо `textureSampleCompare`: это исключает неявные производные (`ddx`/`ddy`) и гарантирует корректный **uniform control flow** WGSL рядом с `fwidth` в `ground_grid_factor`, даже внутри ветки `if (shadow_u.params.w > 0.5)`.
- Применять normal-offset bias: `let p_biased = world_pos + vn * shadow_u.params.y;`.
- Выполнять `2×2` PCF (4 выборки со сдвигами `±0.5 * inv_shadow_res`).
- Добавлять плавное затухание у границы светового фрустума (`border fade`), чтобы тени не обрывались жёсткой линией на дистанции `80 m`.
- В `apply_lighting` ослаблять **только прямой солнечный вклад** (`0.47 * max(0.0, dot(n, u.light.xyz))`) на коэффициент видимости `vis`, оставляя ambient (`0.52 + 0.14 * n.y`), процедурную метровую сетку и атмосферную дымку нетронутыми.

---

## 5. Паритет `--cpu-raster`

- Новый модуль `src/cpu_raster/shadow_map.rs`: лениво выделяемый буфер `512×512` `Vec<f32>` (`1 MiB`), переиспользуемый между кадрами (в режимах `planar`/`off` память не выделяется).
- Полностью зеркалирует `light_vp`, фильтр кастеров (`GROUND`/`FX`/`BACKDROP`/`INST_FLAG_CAST_SHADOW`), `normal_bias`, `2×2` PCF и формулу затенения прямого солнечного терма.
- **Ожидаемый допуск паритета GPU (`2048²`) ↔ CPU (`512²`):** совпадение положения и формы теней и яркости внутри тени; допустимы незначительные расхождения `1–2 px` на самой границе полутени из-за разницы разрешений shadow map.

---

## 6. План реализации по шагам

| Шаг | Содержание | Основные файлы |
| --- | --- | --- |
| 1 | `ShadowMode`, флаг `--shadows planar\|map\|off`, запись в JSON-манифест и проброс в пайплайн рендера | [src/scene/types.rs](../src/scene/types.rs), [src/scene/mod.rs](../src/scene/mod.rs), [src/cli.rs](../src/cli.rs), [src/commands/render/mod.rs](../src/commands/render/mod.rs), [src/commands/render/pipeline.rs](../src/commands/render/pipeline.rs) |
| 2 | Расчёт ортогонального фрустума света (bounding sphere, texel snapping, `back-extended z_near`) и unit-тесты | `src/scene/shadow.rs` *(новый)* или [src/scene/math.rs](../src/scene/math.rs) |
| 3 | Группа `@group(2)`, `ShadowUniforms`, dummy `1×1` текстура, depth-only shadow pass, `vs_shadow_*`, `textureSampleCompareLevel` + `2×2` PCF в WGSL и проверка `naga` | [src/gpu/pipeline.rs](../src/gpu/pipeline.rs), [src/gpu/renderer.rs](../src/gpu/renderer.rs), [src/shader/preview.wgsl](../src/shader/preview.wgsl) |
| 4 | Ленивая CPU shadow map `512×512`, интеграция в растеризатор, пиксельные тесты, замеры и синхронизация документации | `src/cpu_raster/shadow_map.rs` *(новый)*, [src/cpu_raster/mod.rs](../src/cpu_raster/mod.rs), [src/cpu_raster/passes.rs](../src/cpu_raster/passes.rs), [tests/pixel_regression/shadows.rs](../tests/pixel_regression/shadows.rs), [docs/BENCHMARK.md](BENCHMARK.md), [README.md](../README.md), [README.ru.md](../README.ru.md), [skill/SKILL.md](../skill/SKILL.md) |

---

## 7. Риски, инварианты и критерии приёмки

### Ключевые риски и меры
- **Shadow acne / peter-panning на сценах `5 m .. 200 m`:** комбинация slope-scaled `DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 }` + `normal_bias` (подобрать и зафиксировать константу по тестам на плоских крышах и тонких колоннах) + ограничение сферы `min(far_fog, 80.0)` + `border fade`.
- **Нарушение uniform control flow в WGSL:** использовать строго `textureSampleCompareLevel(..., 0.0)`; обязательна валидация `preview.wgsl` через `naga` в `doctor` и `validate`.
- **Рассинхрон буферов при `--passes`:** индекс `geo_slot` продолжает переключаться **ровно один раз на кадр** в `upload_frame`; shadow pass и все проходы `--passes` одного кадра читают один и тот же `geo_slot`.
- **Влияние на скорость по умолчанию:** в режиме `planar` (дефолт) не должно быть заметной просадки скорости и лишних аллокаций (`1×1` dummy текстура на GPU, `Option` без выделения `512×512` на CPU).

### Критерии приёмки
- `0` новых зависимостей в `Cargo.toml`, совместимость с MSRV Rust `1.88` (Edition `2024`).
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, полный `cargo test` (с Vulkan и `--cpu-raster`) проходят без замечаний.
- Новые пиксельные тесты в [tests/pixel_regression/shadows.rs](../tests/pixel_regression/shadows.rs):
  1. приподнятая платформа/мост отбрасывает тень на нижележащую геометрию `SET` (чего не умеет `planar`);
  2. самозатенение составного объекта в `map`;
  3. `--shadows off` полностью убирает тень;
  4. паритет GPU ↔ CPU в пределах допуска полутени;
  5. изоляция пассов (`clean`, `wire`, `depth`, `matte`, `normal`, `edge` не меняются между `planar`, `map` и `off`).
