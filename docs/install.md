# Установка и обновления

Файлы для всех систем в [таблице README](../README.md#скачать).

## Windows

Запустите `Mostik_windows_x64-setup.exe`. Мостик ставится для текущего пользователя, права администратора не нужны.
Если SmartScreen предупредит о неизвестном издателе, нажмите «Подробнее», затем «Выполнить в любом случае».

## macOS

Откройте `Mostik_macos_aarch64.dmg` и перетащите Мостик в «Программы». Сборка не заверена Apple, поэтому при первом
запуске разрешите открыть Мостик в системных настройках, раздел «Конфиденциальность и безопасность».

## Linux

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

AppImage перед запуском сделайте исполняемым; на Arch Linux ему нужен пакет `fuse3`:

```bash
chmod +x Mostik_linux_amd64.AppImage
./Mostik_linux_amd64.AppImage
```

Созвоны открываются в отдельном окне, если установлен Chromium, Chrome или другой браузер на его основе.

## Обновления

Мостик проверяет релизы на GitHub при запуске и раз в 4 часа. Когда выходит новая версия, в верхней
панели появляется кнопка «Обновить»; без вашего клика ничего не устанавливается. Обновления подписаны,
и Мостик проверяет подпись перед установкой. Пакеты deb и rpm обновляются и вместе с системой
(`apt upgrade`, `dnf upgrade`, `zypper update`), а по кнопке спрашивают пароль администратора.
Автоматическую проверку можно выключить в настройках.
Проверить и установить обновление можно и с экрана входа, если вход перестал работать.

## Проверить скачанный файл

`SHA256SUMS` в каждом релизе содержит контрольные суммы всех его файлов, `SHA256SUMS.asc`
подписывает этот список ключом репозиториев. Команды для папки с файлом (на macOS `shasum -a 256` вместо `sha256sum`,
на Windows сумму показывает `Get-FileHash`):

```bash
curl -fL --remote-name-all https://github.com/mostik-dev/Mostik/releases/latest/download/SHA256SUMS{,.asc}
curl -fL https://github.com/mostik-dev/packages/releases/download/repodata/mostik.asc | gpg --import
gpg --verify SHA256SUMS.asc && sha256sum --check --ignore-missing SHA256SUMS
```
