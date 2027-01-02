<div align="center">

<img src="app/ui/assets/app-icon.png" width="96" alt="">

# Мостик: чат Яндекс Телемост

**Для Linux, Windows и macOS. Бесплатно, с открытым кодом**

[![Последняя версия](https://img.shields.io/github/v/release/mostik-dev/Mostik?label=%D0%B2%D0%B5%D1%80%D1%81%D0%B8%D1%8F)](https://github.com/mostik-dev/Mostik/releases/latest)
[![Лицензия MIT](https://img.shields.io/github/license/mostik-dev/Mostik?label=%D0%BB%D0%B8%D1%86%D0%B5%D0%BD%D0%B7%D0%B8%D1%8F)](LICENSE)

</div>

Мостик открывает ваши каналы, личные сообщения, треды и чаты встреч в своём окне. Современный
продуманный дизайн, в котором приятно работать весь день: разделы слева, тред сбоку, горячие клавиши, темы и живые
фоны. Войдите своим Яндекс ID, и всё на месте. Коллегам ничего ставить не нужно. Это бесплатный неофициальный
клиент с открытым кодом.

![Два окна Мостика: тёмная тема «Сумерки» с открытым тредом и снегом за сообщениями, за ней светлая тема «Мох» на английском](docs/screenshots/hero.webp)

## Скачать

| Система | Последняя версия |
|---|---|
| **Windows** 10 и 11, x64 | [![Скачать установщик .exe](https://img.shields.io/badge/%D0%A1%D0%BA%D0%B0%D1%87%D0%B0%D1%82%D1%8C-.exe-3f6fd1?logo=data:image/svg%2bxml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCI+PHBhdGggZmlsbD0iI2ZmZiIgZD0iTTAgMGgxMXYxMUgwem0xMyAwaDExdjExSDEzek0wIDEzaDExdjExSDB6bTEzIDBoMTF2MTFIMTN6Ii8+PC9zdmc+&logoColor=white)](https://github.com/mostik-dev/Mostik/releases/latest/download/Mostik_windows_x64-setup.exe) |
| **macOS**, Apple Silicon (M1 и новее) | [![Скачать .dmg](https://img.shields.io/badge/%D0%A1%D0%BA%D0%B0%D1%87%D0%B0%D1%82%D1%8C-.dmg-3f6fd1?logo=apple&logoColor=white)](https://github.com/mostik-dev/Mostik/releases/latest/download/Mostik_macos_aarch64.dmg) |
| **Debian** 12+, **Ubuntu** 22.04+, **Linux Mint** 21+ | [![Скачать .deb](https://img.shields.io/badge/%D0%A1%D0%BA%D0%B0%D1%87%D0%B0%D1%82%D1%8C-.deb-3f6fd1?logo=debian&logoColor=white)](https://github.com/mostik-dev/Mostik/releases/latest/download/Mostik_linux_amd64.deb) |
| **Fedora**, **openSUSE** Tumbleweed | [![Скачать .rpm](https://img.shields.io/badge/%D0%A1%D0%BA%D0%B0%D1%87%D0%B0%D1%82%D1%8C-.rpm-3f6fd1?logo=fedora&logoColor=white)](https://github.com/mostik-dev/Mostik/releases/latest/download/Mostik_linux_x86_64.rpm) |
| **Arch** и другие Linux с glibc 2.39+ | [![Скачать AppImage](https://img.shields.io/badge/%D0%A1%D0%BA%D0%B0%D1%87%D0%B0%D1%82%D1%8C-AppImage-3f6fd1?logo=linux&logoColor=white)](https://github.com/mostik-dev/Mostik/releases/latest/download/Mostik_linux_amd64.AppImage) |
| Linux со старой glibc | [![Скачать AppImage legacy](https://img.shields.io/badge/%D0%A1%D0%BA%D0%B0%D1%87%D0%B0%D1%82%D1%8C-AppImage%20legacy-3f6fd1?logo=linux&logoColor=white)](https://github.com/mostik-dev/Mostik/releases/latest/download/Mostik_linux-legacy_amd64.AppImage) |

Как установить, подключить репозиторий `apt`, `dnf` или `zypper` и проверить файл: [установка](docs/install.md).
Дальше Мостик предложит обновиться сам. [Что нового](CHANGELOG.md) · [все версии](https://github.com/mostik-dev/Mostik/releases)

## Возможности

- **Все чаты Телемоста.** Каналы, группы, личные, рассылки и чаты встреч, а созвоны в отдельном окне.
- **Поиск, который находит.** `Ctrl+K` ищет чаты, людей и сообщения по всей организации, в том числе по формам слов.
- **Ничего не потеряется.** Черта «Новые», счётчики, уведомления и значок в трее. Чат открывается там, где вы его оставили.
- **Отложенная отправка.** Сообщение уйдёт завтра в 9:00 или в своё время, даже если Мостик закрыт.
- **Голосовые, видео и файлы.** Голосовые с расшифровкой, видео прямо в ленте, большие файлы через Яндекс Диск.
- **Статусы со сроком и свои emoji.** «Не беспокоить» общий с Телемостом.
- **Плагины и ИИ-агенты.** Claude Code, Codex и другие [читают и пишут](docs/plugins.md) только там, где вы разрешили.

[Все возможности и горячие клавиши](docs/features.md)

## Настройте под себя

Семь тем, каждая в светлом и тёмном режиме. А плагин [«Фоны чатов»](https://github.com/mostik-dev/mostik-plugin-chat-backgrounds)
нарисует за сообщениями горы, лес или космос в цветах вашей темы и пустит поверх снег или светлячков. Ставится
из каталога: «Настройки» → «Плагины».

![Мостик в темах «Вечер», «Океан», «Лес», «Сумерки», «Закат» и «Мох» с разными фонами чата](docs/screenshots/themes.webp)

| Поиск по всей организации | Статусы со сроком |
|---|---|
| ![Поиск: чаты и сообщения по слову «релиз»](docs/screenshots/search.webp) | ![Окно статуса с готовыми вариантами и сроками](docs/screenshots/status.webp) |

## Подробнее

- [Установка и обновления](docs/install.md): репозитории для Linux, первый запуск на Windows и macOS, проверка файла.
- [Возможности](docs/features.md): полный список и горячие клавиши.
- [Вход и данные](docs/privacy.md): что хранит Мостик и куда обращается.
- [Плагины](docs/plugins.md): как они устроены и как написать свой. Готовые лежат в [каталоге](https://github.com/mostik-dev/mostik-catalog).
- [Сборка из исходников](docs/build.md): что понадобится, команды и устройство репозитория.

## Ошибки и участие

Нашли ошибку или есть идея? Нажмите «Сообщить об ошибке» в меню профиля или напишите в
[Issues](https://github.com/mostik-dev/Mostik/issues). Об уязвимости сообщайте [закрыто](SECURITY.md).
Pull request'ы открывайте в ветку `dev`, перед этим прочитайте [требования](CONTRIBUTING.md).

## О проекте

Мостик не связан с ООО «Яндекс» и не поддерживается им. Он работает через недокументированный протокол
веб-клиента Телемоста, который может измениться в любой момент. «Яндекс» и «Телемост» являются товарными знаками
их правообладателя.

Лицензия [MIT](LICENSE). Словари проверки орфографии распространяются под [своими лицензиями](app/src-tauri/dictionaries/README.md).

---

**In English:** Mostik is an unofficial desktop client for Yandex Telemost chats on Linux, Windows and macOS,
written in Rust with Tauri 2 and Leptos. It is not affiliated with Yandex LLC.
Pull requests are welcome: see [Contributing to Mostik](CONTRIBUTING.md#contributing-to-mostik).
