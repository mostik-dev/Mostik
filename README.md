# Мостик: неофициальный клиент Телемост

[![Последняя версия](https://img.shields.io/github/v/release/mostik-dev/Mostik?label=%D0%B2%D0%B5%D1%80%D1%81%D0%B8%D1%8F)](https://github.com/mostik-dev/Mostik/releases/latest)
[![Лицензия MIT](https://img.shields.io/github/license/mostik-dev/Mostik?label=%D0%BB%D0%B8%D1%86%D0%B5%D0%BD%D0%B7%D0%B8%D1%8F)](LICENSE)
[![]()]()
[![Скачать для Linux (AppImage)](https://img.shields.io/badge/Linux-AppImage-2ea44f?logo=linux&logoColor=white)](https://github.com/mostik-dev/Mostik/releases/latest/download/Mostik_linux_amd64.AppImage)
[![Скачать для Windows (x64)](https://img.shields.io/badge/Windows-x64-2ea44f?logo=data:image/svg%2bxml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCI+PHBhdGggZmlsbD0iI2ZmZiIgZD0iTTAgMGgxMXYxMUgwem0xMyAwaDExdjExSDEzek0wIDEzaDExdjExSDB6bTEzIDBoMTF2MTFIMTN6Ii8+PC9zdmc+)](https://github.com/mostik-dev/Mostik/releases/latest/download/Mostik_windows_x64-setup.exe)
[![Скачать для macOS (Apple Silicon)](https://img.shields.io/badge/macOS-Apple%20Silicon-2ea44f?logo=apple&logoColor=white)](https://github.com/mostik-dev/Mostik/releases/latest/download/Mostik_macos_aarch64.dmg)

> [!WARNING]
> Мостик не связан с ООО «Яндекс» и не поддерживается им. Он работает через недокументированный
> протокол веб-клиента Телемоста, который может измениться в любой момент.
> «Яндекс» и «Телемост» являются товарными знаками их правообладателя.

![Мостик: канал #dev в тёмной теме «Сумерки», в сайдбаре разделы и «Чаты встреч», справа открыт тред](docs/screenshots/dark-thread.png)

## Возможности

- Каналы, группы, личные сообщения, треды, чаты встреч и каналы-рассылки.
- Правка, удаление, реакции, упоминания, отметка «важное», разметка и блоки кода.
- Отправка без звука и сразу важным; длинное сообщение уходит частями, как в официальном клиенте.
- Голосовые сообщения: прослушивание и текст расшифровки; стикеры картинками.
- Ответ на сообщение и цитирование выделенного фрагмента, совместимые с официальным клиентом.
- Свои emoji в тексте и в реакциях, общие для всех в организации, кто пользуется Мостиком.
- Файлы и картинки в чате и в треде: через «+», перетаскиванием или вставкой из буфера обмена, с прогрессом загрузки и отменой каждого файла; файлы больше 50 МБ уходят через Яндекс Диск, как в официальном клиенте.
- Вкладка «Файлы» в шапке чата: все файлы и картинки чата с поиском по имени.
- Отметки о прочтении, при наведении на время своего сообщения; в группах видно, сколько участников прочитали, а «Кто прочитал» в меню сообщения показывает всех прочитавших и отреагировавших.
- Проверка орфографии в сообщениях на русском и английском, с вариантами и своим словарём.
- Обновления в реальном времени, уведомления, счётчики непрочитанных у чатов, значок в трее (белый или как у приложения), статусы и присутствие, «Не беспокоить» вместе с Телемостом.
- Поиск (Ctrl+K, на macOS ⌘K) по сообщениям всех чатов организации на сервере, с фильтрами «Важные», «Мои» и по отправителю; «Найти беседу…» в сайдбаре находит и публичные каналы, где вас нет, и людей без переписки.
- Горячие клавиши как в Slack, на macOS с ⌘; в настройках их можно переназначить.
- Светлая и тёмная темы, интерфейс на русском и английском.
- Созвоны в отдельном окне.
- «Сообщить об ошибке» в меню профиля: форма issue на GitHub, где уже указаны версия Мостика и система.
- Плагины: слэш-команды, пункты меню сообщения и инструменты для ИИ-агентов (MCP) из модулей WebAssembly, которые работают в песочнице и получают только то, что вы разрешили ([документация](docs/plugins.md)). Проверенные плагины ставятся из [каталога](https://github.com/mostik-dev/mostik-catalog), например [MCP для агентов](https://github.com/mostik-dev/mostik-plugin-mcp).

| Светлая тема | Настройки |
|---|---|
| ![Мостик: светлая тема «Мох», панель действий над сообщением](docs/screenshots/light.png) | ![Мостик: настройки оформления, темы Мостика и классические](docs/screenshots/preferences.png) |

## Установка на Linux

**Debian 12+, Ubuntu 22.04+, Linux Mint 21+:**

```bash
sudo wget -O /usr/share/keyrings/mostik.asc https://github.com/mostik-dev/packages/releases/download/repodata/mostik.asc
sudo wget -O /etc/apt/sources.list.d/mostik.sources https://github.com/mostik-dev/packages/releases/download/repodata/mostik.sources
sudo apt update && sudo apt install mostik
```

**Fedora:**

```bash
sudo curl -fLo /etc/yum.repos.d/mostik.repo https://github.com/mostik-dev/packages/releases/download/repodata/mostik.repo
sudo dnf install mostik
```

**openSUSE Tumbleweed:**

```bash
sudo zypper addrepo https://github.com/mostik-dev/packages/releases/download/repodata/mostik.repo
sudo zypper install mostik
```

**Файлом:** [deb](https://github.com/mostik-dev/Mostik/releases/latest/download/Mostik_linux_amd64.deb) или [rpm](https://github.com/mostik-dev/Mostik/releases/latest/download/Mostik_linux_x86_64.rpm), репозиторий они подключат сами;
[AppImage](https://github.com/mostik-dev/Mostik/releases/latest/download/Mostik_linux_amd64.AppImage) для остальных систем, а если glibc старше 2.39, [AppImage legacy](https://github.com/mostik-dev/Mostik/releases/latest/download/Mostik_linux-legacy_amd64.AppImage).

**Проверить скачанный файл:** `SHA256SUMS` в каждом релизе содержит контрольные суммы всех его файлов, `SHA256SUMS.asc`
подписывает этот список ключом репозиториев. Команды для папки с файлом (на macOS `shasum -a 256` вместо `sha256sum`,
на Windows сумму показывает `Get-FileHash`):

```bash
curl -fL --remote-name-all https://github.com/mostik-dev/Mostik/releases/latest/download/SHA256SUMS{,.asc}
curl -fL https://github.com/mostik-dev/packages/releases/download/repodata/mostik.asc | gpg --import
gpg --verify SHA256SUMS.asc && sha256sum --check --ignore-missing SHA256SUMS
```

Созвоны открываются в отдельном окне, если установлен Chromium, Chrome или другой браузер на его основе.

## Обновления

Мостик проверяет релизы на GitHub при запуске и раз в 4 часа. Когда выходит новая версия, в верхней
панели появляется кнопка «Обновить»; без вашего клика ничего не устанавливается. Обновления подписаны,
и Мостик проверяет подпись перед установкой. Пакеты deb и rpm обновляются и вместе с системой
(`apt upgrade`, `dnf upgrade`, `zypper update`), а по кнопке спрашивают пароль администратора.
Автоматическую проверку можно выключить в настройках.
Проверить и установить обновление можно и с экрана входа, если вход перестал работать.


## Вход и данные

Вход через Яндекс ID, в том числе корпоративный SSO, на странице Яндекса в окне приложения.
Мостик хранит cookie сессии в системном хранилище паролей. На время созвона они попадают ещё
в профиль окна созвона: на Linux он лежит в памяти (`$XDG_RUNTIME_DIR`) и удаляется вместе
с созвоном, на Windows и macOS окно созвона приватное и ничего не пишет на диск. «Выйти» выходит
из Яндекс ID, как веб-версия Телемоста, и удаляет данные аккаунта с компьютера. Мостик обращается
к серверам Яндекса, где представляется в `User-Agent` как `Mostik/<версия>`, и к релизам
на GitHub, чтобы проверить обновления.

## Сборка из исходников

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
| `examples/plugins/hello` | Пример плагина ([как писать плагины](docs/plugins.md)) |
| `app/ui` | Интерфейс на Leptos (wasm) |
| `app/src-tauri` | Десктоп-оболочка на Tauri 2: вход, хранение сессии, уведомления, трей |
| `docs/design.md` | Размеры, цвета и поведение интерфейса |

## Ошибки и предложения

Пишите в [Issues](https://github.com/mostik-dev/Mostik/issues). Проще всего через «Сообщить об ошибке» в
меню профиля (аватарка внизу левой панели): Мостик откроет на GitHub новый issue, в который уже вписаны
версия Мостика и система, останется описать ошибку и шаги, после которых она появляется. Если пишете сами, приложите
версию («О программе» в верхней панели) и систему.
Об уязвимости сообщайте закрыто: [как это сделать](SECURITY.md).

## Как помочь

Pull request'ы открывайте в ветку `dev`. Перед этим прочитайте [требования к ним](CONTRIBUTING.md): где какой код,
что проверить и как оформить. Описание заполняется по [шаблону](.github/pull_request_template.md), GitHub подставит его сам.

## Лицензия

[MIT](LICENSE). Словари проверки орфографии (`app/src-tauri/dictionaries/`) распространяются
под своими лицензиями, MIT и BSD; подробности в [их README](app/src-tauri/dictionaries/README.md).

---

**In English:** Mostik is an unofficial desktop client for Yandex Telemost chats on Linux, Windows and macOS,
written in Rust with Tauri 2 and Leptos. It is not affiliated with Yandex LLC.
Pull requests are welcome: see [Contributing to Mostik](CONTRIBUTING.md#contributing-to-mostik).
