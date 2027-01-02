# Сборка из исходников

Написан на Rust (Tauri 2 и Leptos). Понадобятся Rust 1.94+, цель `wasm32-unknown-unknown`,
`wasm-bindgen-cli` той же версии, что `wasm-bindgen` в `Cargo.lock`, и `tauri-cli` 2.
На Linux ещё WebKitGTK 4.1, библиотека значка в трее и ALSA для звуков:

```bash
sudo apt install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libasound2-dev   # Debian/Ubuntu
sudo pacman -S --needed base-devel webkit2gtk-4.1 libayatana-appindicator librsvg alsa-lib rustup   # Arch Linux
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version "$(cargo pkgid wasm-bindgen | cut -d@ -f2)" --locked   # в папке репозитория
cargo install tauri-cli --version 2.12.4 --locked
```

```bash
scripts/ui.sh serve                              # интерфейс в браузере на демо-данных: http://127.0.0.1:1420
cargo tauri dev --no-dev-server                  # приложение: сначала собирает интерфейс
cargo tauri build                                # AppImage на Linux, установщик на Windows
cargo tauri build --bundles deb,rpm              # пакеты deb и rpm на Linux
cargo tauri build --bundles app,dmg              # .app и DMG на macOS
cargo test --workspace                           # тесты
```

На Windows скрипты запускаются из Git Bash. Инструменты разработчика в отладочной сборке
включаются переменной `MOSTIK_DEVTOOLS=1`. Диагностика подключения (`probe*.json` в каталоге
данных приложения: структура ответов и шаблоны идентификаторов, без текстов, имён и значений
cookie) пишется в отладочной сборке, а в релизной только с переменной `MOSTIK_PROBE=1`.

| Путь | Что внутри |
|---|---|
| `crates/mostik-core` | Модель (чаты, сообщения, люди), живые события, разбор разметки, демо-данные |
| `crates/mostik-ipc` | Договор между бэкендом и интерфейсом: команды Tauri, их аргументы и результаты |
| `crates/mostik-yandex` | Протокол веб-клиента Телемоста: HTTP RPC и WebSocket Xiva |
| `crates/mostik-plugin-api` | Договор с плагинами: манифест, вызовы, эффекты, ограничения |
| `crates/mostik-plugin-host` | Песочница плагинов: проверка модуля и запуск в интерпретаторе WebAssembly |
| `examples/plugins/hello` | Пример плагина ([как писать плагины](plugins.md)) |
| `app/ui` | Интерфейс на Leptos (wasm) |
| `app/src-tauri` | Десктоп-оболочка на Tauri 2: вход, хранение сессии, уведомления, трей |
| `docs/design.md` | Размеры, цвета и поведение интерфейса |
