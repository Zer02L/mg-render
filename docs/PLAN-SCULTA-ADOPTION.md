# План внедрения практик из `wrong-nebula/sculta`

> **Статус:** Завершено (`6/6`) · **Создан:** `2026-12-29`
> **Источник:** [`wrong-nebula/sculta`](https://github.com/wrong-nebula/sculta) (отобраны пункты 1–6 по рейтингу цена/качество)
> **Принцип:** 0 новых Cargo-зависимостей, без раздувания бинаря и без поломки существующих контрактов (`ModelAnchor::BottomCenter` и `sdf_bake.rs` уже есть).

---

## Чеклист реализации

| # | Задача | Статус | Файлы | Критерий приёмки |
| :-: | --- | :---: | --- | --- |
| 1 | Рецепт связки `sculta → .glb → scene:model()` в скиллах | `[x]` | `skills/mg-geometry-safety/SKILL.md`, `skill/references/workflow.md` | Чёткая инструкция (Y-up метры, `anchor = "bottom_center"`, PBR, `--smooth`), вшивается в `mg-render skills` |
| 2 | Геометрический Layer A lint в `validate --json` | `[x]` | `src/inspect/geom_lint.rs`, `src/inspect/mod.rs`, `src/lua_rt/mod.rs`, `src/lua_rt/validate.rs`, `src/commands/basic.rs` | Детерминированные коды `PART_INTERSECTION`, `GRAZING_GAP`, `FLOATING_OBJECT`, `EXTREME_ASPECT`, `DEGENERATE_INSTANCE`; не ломает `examples_validate_cleanly`, покрыто unit + integration тестами |
| 3 | Symlink-safe `--root` guard (включая несуществующие пути) | `[x]` | `crates/mg-core/src/fs_roots.rs`, `crates/mg-core/src/lib.rs`, `src/lib.rs` | Резолв симлинков (в т.ч. висячих, до 40 переходов), схлопывание `.`/`..` в хвосте несуществующих выходных путей; unit-тесты на escape/symlink/dangling |
| 4 | Компактный MCP-сервер (`mg-render mcp`) | `[x]` | `src/commands/mcp.rs`, `src/commands/mod.rs`, `src/cli.rs`, `src/commands/skills.rs` | 4 инструмента (`validate`, `inspect`, `render`, `postprod`) по stdio JSON-RPC 2.0, progressive `inspect(topic=...)`, delta-вывод в `validate`, inline PNG base64, защита `--root` через `fs_roots`, опц. `--log <jsonl>`; E2E тест |
| 5 | Clippy hygiene-линты в workspace `Cargo.toml` | `[x]` | `Cargo.toml`, `crates/mg-core/Cargo.toml`, `crates/mg-studio/Cargo.toml`, `crates/mg-studio/src/sandbox.rs`, `crates/mg-studio/src/server.rs`, +24 файла в `src/` | Включены `unsafe_op_in_unsafe_fn`, `undocumented_unsafe_blocks`, `allow_attributes_without_reason`, `clone_on_ref_ptr`, `redundant_clone`, `wildcard_imports`, `dbg_macro`, `todo`, `rc_buffer`, `string_add`; `cargo clippy --workspace --all-targets -- -D warnings` зелёный |
| 6 | Token ledger (`mg-render ledger`) по 5 бакетам | `[x]` | `src/commands/ledger.rs`, `src/commands/mod.rs`, `src/cli.rs` | Разбор JSONL-логов `mg-render mcp --log` (+ опц. `--skill-file`) в `skill_docs`, `script_source`, `retries_after_errors`, `diagnostics_renders`, `exports`; `--json` с `schema_version: 1`; unit + CLI тест |

---

## Заметки по дизайну

- **По п. 2 (`geom_lint.rs`):** Сравнение строится по мировым AABB инстансов (`AssetRegistry::mesh_bounds` × `InstanceData.model` по 8 углам, чтобы корректно учитывать повороты). Чтобы не генерировать ложные срабатывания на намеренно летающих объектах (например, самолёт в `examples/alpine.luau`), `FLOATING_OBJECT` проверяет диапазон `0.02..=0.40 м` над `ground_y` при отсутствии опоры под XZ-проекцией. Результаты идут в отдельное поле `geometry_lint` в `ValidationReport` (не загрязняют `warnings`).
- **По п. 3 (`fs_roots.rs`):** Общий модуль в `mg-core`, без привязки к CLI/GPU; переменная окружения `MG_RENDER_ROOT`.
- **По п. 4 (`mcp.rs`):** Ноль новых крейтов; использует уже встроенные `serde_json`, `AssetRegistry`, `SceneRuntime`, CPU/GPU рендер PNG и `EMBEDDED_SKILLS` из `commands::skills`. Base64-кодирование реализуется небольшой чистой функцией (~20 строк).
- **По п. 5 (clippy):** `unwrap_used` сознательно не переводим в жёсткий error на всём workspace без отдельного аудита, чтобы не создавать шумный дифф по тестам.
- **По п. 6 (`ledger.rs`):** Прямая интеграция с `mg-render mcp --log <path>` (оценка токенов по `bytes / 4` + константа для inline PNG, плюс точный подсчёт схемы `tools/list`).

---

## Журнал прогресса

- `2026-12-29`: План создан после аудита `rust-render-engine` и `wrong-nebula/sculta` (`v0.6.0`).
- `2026-12-29`: Реализованы и проверены все 6 пунктов (0 новых Cargo-зависимостей). Попутно исправлен двойной учёт `arg_toks` на retry в `src/commands/ledger.rs`.
- Верификация: `cargo clippy --workspace --all-targets -- -D warnings` — 0 предупреждений; `cargo test --workspace` — зелёные `mg-core` (`6/6`), `mg-render` unit (`95/95`), `pixel_regression` (`64/64`), `mg-studio` (`8/8`).
