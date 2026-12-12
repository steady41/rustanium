# Rustanium — матрица поддержки платформ (по фактическому коду)

Дата фиксации аудита: 2026-12-13. Репозиторий (только чтение):
`/home/steady/Documents/notes`, HEAD при сдаче аудита:
`d15589ec852f62b876699dbe36d2544551ea04de`
(`wave4 fix: markdown-index tests remove takes &String`).
Аудит начался на `ba6b0a3467c31759b153869f156775d5a50ff706`; единственный
коммит между ними трогает только `crates/markdown-index/src/lib.rs`
(2+/2−, без cfg), поэтому подсчёты на обоих HEAD одинаковы.

Повторная сверка при помещении в репозиторий (scratch-база
`0dfbc9b08d12baaf4803772a78d5fdfd6f2678db`,
`wave4: docs migration guide verify fixes [skip ci]`): diff
`d15589e..0dfbc9b` (perf/home/UI-правки в `crates/app/src/lib.rs` и
`theme.rs`, `crates/graph-view/src/widget.rs`,
`crates/markdown-index/src/lib.rs`, `docs/MIGRATION_GUIDE.md`) новых
платформенных cfg не добавил и не убрал — подсчёт по-прежнему 27 мест.
Единственные сдвиги цитируемых номеров в `crates/app/src/lib.rs`:
тесты `7951→8004`, `7963→8016`, `8390→8443` и первая строка lock-тестов
с фейком `acquire_at_with` `10614+→10667+`; они исправлены ниже. Все
прочие номера/символы подтверждены grep'ом по `0dfbc9b` без изменений.

Метод: grep по `crates/**/*.rs` и `crates/**/Cargo.toml` —
`#[cfg(target_os=…|unix|windows|target_family|…)]`, включая составные
`all()/any()/not()`, плюс макрос `cfg!(…)`. Исключены неплатформенные
`#[cfg(test)]`, `#[cfg(feature=…)]`, `#[cfg(debug_assertions)]`.
Cargo/GUI не запускались, код репозитория не менялся, пуша не было.

**Главный вывод одной фразой:** поддерживаемая и проверяемая платформа —
только Linux x86_64 (`ubuntu-24.04` в CI); ветки macOS/Windows/other-Unix
присутствуют в коде, но CI их не компилирует / не выполняет, и это не
обещание поддержки macOS/Windows.

Статусы в таблице:

- `CI-verified` — ветка/код компилируется (и, где применимо, тесты
  выполняются) в единственном CI-окружении `ubuntu-24.04`.
- `code-only unverified` — код есть, но CI на этой платформе не собирает
  и не запускает; возможен даже непроверенный compile-risk (см. ниже
  про `#[cfg]` vs `cfg!`).
- `known limit` — заведомо известное ограничение / отсутствие фичи.

Важная техническая разница, которую CI маскирует:

- `#[cfg(windows)]`, `#[cfg(all(unix, not(target_os="linux")))]` и т.п. на
  Linux **вырезаются компилятором до типовой проверки**: ошибки в FFI-
  сигнатурах этих веток CI не увидит.
- `cfg!(target_os="windows"/"macos")` в `session_path` /
  `resolve_log_path` — наоборот, обе стороны **типизируются на Linux**,
  но runtime-ветка на Linux никогда не выполняется: проверка — только
  компиляция, не поведение (env-переменные, fallback-пути).

## Подсчёт cfg-мест

Всего платформенных cfg-мест в `crates/`: **27**
= 22 атрибута `#[cfg(…)]` + 5 макросов `cfg!(…)`.

| Форма | Кол-во |
|---|---:|
| `#[cfg(unix)]` | 10 |
| `#[cfg(windows)]` | 6 |
| `#[cfg(target_os = "linux")]` | 2 |
| составные: `all(unix, not(linux))` ×1, `any(unix, windows)` ×1, `not(any(unix, windows))` ×2 | 4 |
| `cfg!(target_os = "windows")` | 2 |
| `cfg!(target_os = "macos")` | 2 |
| `cfg!(target_os = "linux")` | 1 |
| `target_family` / `target_arch` / `target_env` / `cfg_attr` | 0 / 0 / 0 / 0 |
| `[target.'cfg(…)'.dependencies]` в Cargo.toml | 0 |

Полный инвентарь по файлам — в Приложении. Все 27 мест находятся только в
`crates/app/src/{lib,logging,main}.rs` и `crates/vault-core/tests/vault.rs`;
в `markdown-index`, `switcher`, `editor-preview`, `graph-view` и в
prod-коде `vault-core` платформенных cfg нет.

## Главная матрица

| Платформа / подсистема | Статус | Доказательство (file:symbol / строка workflow) |
|---|---|---|
| **Linux x86_64 — сборка и тесты workspace** | CI-verified | `.github/workflows/ci.yml:14` `runs-on: ubuntu-24.04` (единственный job, без matrix); `:32-39` `cargo test --workspace`, `cargo check --all-targets`, `cargo build --release -p app`; `:44-45` artifact `rustanium-linux-x64`. CI — headless: GUI не запускается ни одним шагом. |
| Linux — системные зависимости сборки | CI-verified | `.github/workflows/ci.yml:26` apt: `pkg-config libwayland-dev libxkbcommon-dev libvulkan-dev` — Wayland/XKB/Vulkan предположения зашиты уже в CI-окружение. |
| macOS / Windows / прочие ОС — CI | known limit | `.github/workflows/ci.yml:14` и `.github/workflows/cargo-audit.yml:32` — оба `runs-on: ubuntu-24.04`; `matrix:`/`os:` нигде нет. cargo-audit компиляцию вообще не делает (только аудит lockfile). Никакой macOS/Windows-сборки не существует. |
| **Linux — local-date (Unix FFI)** | CI-verified | `crates/app/src/lib.rs:2192` `TmLocal`, `:2211` `extern "C" localtime_r`, `:2218` `unix_local_parts`, `:2328` `local_parts_from_unix_secs` (unix-диспетчер); тесты `:8004` `set_tz_for_test`, `:8016` `today_local_unix_tz_env_serial` — на ubuntu/glibc выполняются через `ci.yml:33`. |
| macOS / прочие Unix — local-date (`localtime_r`) | code-only unverified | Те же `lib.rs:2192/2211/2218/2328` (`#[cfg(unix)]`): на Linux проверяется только glibc-вариант. Комментарий `:2184-2196` сам оговаривает допущение «первые 9 int полей `struct tm` одинаковы у glibc и Darwin» + 64-байтовый хвост; `:2213-2215` — `time_t` как `i64` «на 64-битных Linux/macOS». Darwin/musl/BSD layout и `tzset`-семантика CI не видит. |
| Windows — local-date (`FileTimeToSystemTime`) | code-only unverified | `lib.rs:2258` `SystemTimeWin`, `:2274` `FileTimeWin`, `:2282` `extern "system" FileTimeToSystemTime`, `:2295` `windows_local_parts`, `:2333` windows-диспетчер `local_parts_from_unix_secs`. Всё под `#[cfg(windows)]` — на Linux вырезается, даже не типизируется. |
| Платформы не-unix и не-windows — local-date | code-only unverified | `lib.rs:2338` `#[cfg(not(any(unix, windows)))] local_parts_from_unix_secs -> None` → fallback в UTC (`today_ymd_local`, `:2346`). Работает «тихо не локально», без единой проверки. |
| **Linux — single-instance `pid_alive`** | CI-verified (компиляция ветки) | `lib.rs:1231` `#[cfg(target_os="linux")]` в `pid_alive` (`/proc/<pid>` exists). Оговорка: unit-тесты lock'а инжектят фейк (`acquire_at_with(dir, |_| true/false)`, `:10667+`), реальный `pid_alive` тестами не дёргается — проверена компиляция, не логика. |
| macOS / прочие Unix — `pid_alive` через `kill(pid,0)` | code-only unverified | `lib.rs:1235` `#[cfg(all(unix, not(target_os="linux")))]`, `extern "C" fn kill`, `:1247` EPERM захардкожен как `errno == Some(1)`. На Linux ветка вырезана; сигнатура/errno на macOS/BSD ни разу не собирались. |
| Windows — `pid_alive` через `OpenProcess` | code-only unverified | `lib.rs:1249` `#[cfg(windows)]`: `OpenProcess`/`CloseHandle`/`GetLastError`, `ERROR_INVALID_PARAMETER=87` ⇒ мёртв, прочие null ⇒ «консервативно жив» (`:1276-1278`). FFI не типизировался ни разу. |
| Платформы не-unix и не-windows — `pid_alive` | code-only unverified | `lib.rs:1280` `#[cfg(not(any(unix, windows)))]` → `return false`: любой существующий lock будет сочтён stale и перезахвачен. Семантика «всегда мёртв» никем не проверена. |
| **Linux — session state path** | CI-verified (компиляция) | `lib.rs:1011` `session_path`: `else`-ветка `:1024-1032` — `$XDG_STATE_HOME/rustanium/session.txt`, fallback `~/.local/state/rustanium/session.txt`. Lock-файл наследует тот же каталог: `:1144-1145` `single_instance_lock_path`. |
| Windows — session path | code-only unverified | `lib.rs:1012` `cfg!(target_os="windows")` → `%LOCALAPPDATA%\Rustanium\session.txt`. `cfg!` типизируется на Linux, но runtime-ветка не выполнялась; при пустом `LOCALAPPDATA` код проваливается в fallback `~/.local/state/…` через `USERPROFILE` (`home_dir_os`, `:1044`) — поведение не специфицировано и не тестировалось. |
| macOS — session path | code-only unverified | `lib.rs:1016` `cfg!(target_os="macos")` → `~/Library/Application Support/Rustanium/session.txt`. Если `HOME` пуст, `else if XDG_STATE_HOME` из-за цепочки `else if` пропускается и остаётся относительный `.local/state/…` (`:1034`) — не тестировалось. |
| **Linux — log path** | CI-verified (компиляция) | `crates/app/src/logging.rs:89` `resolve_log_path`, Linux/fallback `:111-125` (`$XDG_STATE_HOME/rustanium/rustanium.log`, `~/.local/state/rustanium/rustanium.log`); override `$RUSTANIUM_LOG` — `:90`, кросс-платформенный. |
| Windows / macOS — log path | code-only unverified | `logging.rs:93` `cfg!(windows)` → `%LOCALAPPDATA%\Rustanium\logs\rustanium.log` (нет env ⇒ `None`, лог молча отключён); `:102` `cfg!(macos)` → `~/Library/Logs/Rustanium/rustanium.log`. Типизируются на Linux, runtime — нет. |
| Settings-файл (персистентность настроек) | known limit | В HEAD отдельного settings-файла/ключа нет: только `lib.rs:446-447` `// TODO(settings): persist via the settings file once a font-size key exists`; `editor_font_size` (`:448`) — session-only. «Session/settings state paths» из задания в HEAD = только session + lock + log выше. |
| Vault — symlink-containment | CI-verified (Linux) / code-only unverified (Windows) | Prod-код платформенно нейтрален (`crates/vault-core/src/lib.rs:231,402,958,972-973` — `canonicalize`/`symlink_metadata` без cfg), но все symlink-тесты — `#[cfg(unix)]`: `crates/vault-core/tests/vault.rs:344,350,388,413`. На Windows junction/с privilege-семантика symlink не проверялась и тесты туда не попадают. |
| **Linux — clipboard, текст** | CI-verified (компиляция) | `lib.rs:5003,5022` `iced::clipboard::write`, `:5028` `iced::clipboard::read` — без единого cfg в нашем коде; бэкенд делегирован iced/winit. CI компилирует, но headless-раннер clipboard runtime не проверяет. |
| Clipboard, картинка (arboard) — компиляция на Linux | CI-verified | `crates/app/Cargo.toml:17` `arboard = { version="3", features=["image-data","wayland-data-control"] }` — безусловная зависимость, без `[target.'cfg(…)']`; `lib.rs:2000` `fetch_clipboard_image` (`arboard::Clipboard::new().ok()?`, `get_image().ok()?`). На ubuntu собирается (deps — `ci.yml:26`), graceful `None` при отсутствии бэкенда. |
| Clipboard, картинка — runtime Wayland/X11 | code-only unverified | Фича `wayland-data-control` (`crates/app/Cargo.toml:17`) — это Wayland data-control протокол arboard'а: чем ответит конкретный compositor (есть ли offer, права, X11-fallback), CI не знает и знать не может (нет desktop-сессии). На Windows/macOS эффект той же безусловной фичи upstream-зависим и здесь не верифицирован. |
| Окно: `app_id` только на Linux | CI-verified (Linux) / code-only unverified (остальные) | `crates/app/src/main.rs:58` `#[cfg(target_os="linux")] platform_specific { application_id: "rustanium", override_redirect: false }` в `window_settings` (`:52`) — Wayland `app_id` / X11 WM_CLASS под `packaging/rustanium.desktop`. На прочих ОС поле опускается через `..Default::default()` (`:56-63`); компиляция `window_settings` под чужим `PlatformSpecific` не проверялась. |
| **Drag-and-drop файлов в окно** | known limit | В HEAD обработчик отсутствует: `FileDropped|FileHovered|FilesHoveredLeft|window_drag_message|drop_action_for` → 0 совпадений в `crates/`. В QA-стеке (`notes-wave1/wave4-dragdrop-qa/DRAGDROP_QA.md:85` L-1, `:153` DD-01) зафиксировано: на Wayland события iced/winit помечены «Wayland: Not implemented» и бэкенд их не эмиттит ⇒ вердикт `BLOCKED-BY-PLATFORM`, перепроверка только на X11. Доставка на X11/Windows/macOS в исходном аудите помечена именно как inference (`notes-wave1/drag-drop-patch/DRAG_DROP.md:60-66`), не как факт. |
| Чисто платформенно-нейтральные крейты (`markdown-index`, `switcher`, `editor-preview`, `graph-view`, prod `vault-core`) | CI-verified (Linux) / code-only unverified (прочие ОС) | Платформенных cfg в них 0 (см. Приложение). Но они линкуются через iced/winit/arboard: «нейтральность» нашего кода не равна проверяемости на macOS/Windows. |
| **Packaging: Linux-тарбол** | code-only unverified | `ci/make-release-tarball.sh:2` «assemble the Linux release tarball», `:47-48` `rustanium-<VERSION>-linux-x64.tar.gz`, `:228` `STAGE_NAME=…-linux-x64`, `:243-267` `.desktop` → `usr/share/applications`, иконки → `usr/share/icons/hicolor`. В CI скрипт не вызывается: `ci.yml` грузит только голый бинарь (`:44-45`). Сниппет подключения (`packaging/README.md:75-120`) прямо назван «not applied». macOS-пакетов (.app/dmg) и Windows-установщиков (.msi/.exe) в репозитории нет. |
| Платформы вне unix/windows в целом | known limit | Существующие fallback'и (`pid_alive=false`, дата→UTC) — см. строки выше. Никакого целевого кода под них, кроме этих двух заглушек, нет. |

## Главные риски (сжато)

1. **Непроверенная компиляция FFI-веток**: все `#[cfg(windows)]` и
   `#[cfg(all(unix, not(linux)))]` (Windows `OpenProcess`/
   `FileTimeToSystemTime`, unix `kill`) CI даже не типизирует — первый
   настоящий Windows/macOS билд может упасть на сигнатурах/layout.
2. **Runtime-ветки путей и clipboard не выполнялись нигде, кроме Linux**:
   `cfg!`-ветки session/log типизируются, но fallback'и при пустых
   env/Wayland-offer ведут себя по-разному и не специфицированы.
3. **Layout-допущения local-date**: `TmLocal` (хвост 64 байта, `align(8)`,
   `time_t=i64`) обоснован только для glibc/Darwin 64-бит; musl/BSD/32-бит
   — вне модели, а 32-бит в комментарии (`lib.rs:2213`) даже не обещан.
4. **Drag-drop на Wayland мёртв по бэкенду** (`BLOCKED-BY-PLATFORM`), а в
   HEAD фичи нет вообще — любая документация «drag-and-drop работает»
   без оговорки про X11 будет ложью.
5. **Settings-персистентности нет** — есть только session/lock/log;
   обещать «настройки сохраняются» нельзя.

## Приложение. Полный инвентарь платформенных cfg (27)

| # | Место | Выражение | Символ / контекст | Статус ветки |
|---:|---|---|---|---|
| 1 | `crates/app/src/lib.rs:1012` | `cfg!(target_os="windows")` | `session_path` | code-only unverified (runtime) |
| 2 | `crates/app/src/lib.rs:1016` | `cfg!(target_os="macos")` | `session_path` | code-only unverified (runtime) |
| 3 | `crates/app/src/lib.rs:1231` | `#[cfg(target_os="linux")]` | `pid_alive` (`/proc`) | CI-verified |
| 4 | `crates/app/src/lib.rs:1235` | `#[cfg(all(unix, not(target_os="linux")))]` | `pid_alive` (`kill`) | code-only unverified |
| 5 | `crates/app/src/lib.rs:1249` | `#[cfg(windows)]` | `pid_alive` (`OpenProcess`) | code-only unverified |
| 6 | `crates/app/src/lib.rs:1280` | `#[cfg(not(any(unix, windows)))]` | `pid_alive` → `false` | code-only unverified |
| 7 | `crates/app/src/lib.rs:2175` | `#[cfg(any(unix, windows))]` | `valid_local_parts` | CI-verified на Linux / code-only на Windows |
| 8 | `crates/app/src/lib.rs:2192` | `#[cfg(unix)]` | `TmLocal` | CI-verified на Linux/glibc / code-only на прочих Unix |
| 9 | `crates/app/src/lib.rs:2211` | `#[cfg(unix)]` | `extern localtime_r` | CI-verified на Linux/glibc / code-only на прочих Unix |
| 10 | `crates/app/src/lib.rs:2218` | `#[cfg(unix)]` | `unix_local_parts` | CI-verified на Linux/glibc / code-only на прочих Unix |
| 11 | `crates/app/src/lib.rs:2258` | `#[cfg(windows)]` | `SystemTimeWin` | code-only unverified |
| 12 | `crates/app/src/lib.rs:2274` | `#[cfg(windows)]` | `FileTimeWin` | code-only unverified |
| 13 | `crates/app/src/lib.rs:2282` | `#[cfg(windows)]` | `extern FileTimeToSystemTime` | code-only unverified |
| 14 | `crates/app/src/lib.rs:2295` | `#[cfg(windows)]` | `windows_local_parts` | code-only unverified |
| 15 | `crates/app/src/lib.rs:2328` | `#[cfg(unix)]` | `local_parts_from_unix_secs` (unix) | CI-verified на Linux / code-only на прочих Unix |
| 16 | `crates/app/src/lib.rs:2333` | `#[cfg(windows)]` | `local_parts_from_unix_secs` (windows) | code-only unverified |
| 17 | `crates/app/src/lib.rs:2338` | `#[cfg(not(any(unix, windows)))]` | `local_parts_from_unix_secs` → `None` | code-only unverified |
| 18 | `crates/app/src/lib.rs:8004` | `#[cfg(unix)]` | `set_tz_for_test` (test) | CI-verified на Linux |
| 19 | `crates/app/src/lib.rs:8016` | `#[cfg(unix)]` | `today_local_unix_tz_env_serial` (test) | CI-verified на Linux |
| 20 | `crates/app/src/lib.rs:8443` | `cfg!(target_os="linux")` | тест `session_gate_same_vault_path_case_sensitive_on_linux` | CI-verified на Linux (на прочих ОС — no-op) |
| 21 | `crates/app/src/logging.rs:93` | `cfg!(target_os="windows")` | `resolve_log_path` | code-only unverified (runtime) |
| 22 | `crates/app/src/logging.rs:102` | `cfg!(target_os="macos")` | `resolve_log_path` | code-only unverified (runtime) |
| 23 | `crates/app/src/main.rs:58` | `#[cfg(target_os="linux")]` | `window_settings` (`application_id`) | CI-verified на Linux / code-only на прочих ОС |
| 24 | `crates/vault-core/tests/vault.rs:344` | `#[cfg(unix)]` | `assert_invalid_input` (helper) | CI-verified на Linux |
| 25 | `crates/vault-core/tests/vault.rs:350` | `#[cfg(unix)]` | `symlinked_dir_escape_is_rejected_and_external_file_untouched` | CI-verified на Linux |
| 26 | `crates/vault-core/tests/vault.rs:388` | `#[cfg(unix)]` | `symlinked_file_to_outside_is_rejected_on_load_save_and_delete` | CI-verified на Linux |
| 27 | `crates/vault-core/tests/vault.rs:413` | `#[cfg(unix)]` | `symlinked_file_to_inside_vault_still_loads` | CI-verified на Linux |

Дополнительно проверено и **не найдено** в `crates/`: `cfg(target_family=…)`
(0), `cfg_attr` (0), `target_arch`/`target_env` (0), платформенных
`[target.'cfg(…)'.dependencies]` в Cargo.toml (0), `std::os::windows`
(0; только `std::os::unix` в тестах vault-core).
