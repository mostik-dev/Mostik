# Как помочь Мостику

[In English](#contributing-to-mostik)

Спасибо, что помогаете! Issue и pull request можно писать на русском или английском.

**Нашли уязвимость?** Сообщите [закрыто](SECURITY.md), не в issue и не в pull request.

## С чего начать

- Исправление ошибки или небольшую правку присылайте сразу, pull request'ом.
- Для новой функции, нового внешнего вида, новой зависимости или правки в нескольких частях сначала откройте
  [issue](https://github.com/mostik-dev/Mostik/issues). О подходе проще договориться до того, как написан код.
- Как собрать и запустить Мостик, написано в [docs/build.md](docs/build.md).

## Где какой код

Мостик большой, поэтому у каждой части одна задача:

| Часть | За что отвечает | Чего там быть не должно |
|---|---|---|
| `crates/mostik-core` | модель данных и чистые правила над ней | сеть, файлы, часы, `async`, Tauri |
| `crates/mostik-yandex` | всё о протоколе Телемоста: адреса, запросы, разбор ответов | состояние приложения, окна |
| `crates/mostik-ipc` | договор между бэкендом и интерфейсом | логика |
| `crates/mostik-plugin-api` | договор с плагинами: вызовы, разрешения, ограничения | состояние приложения, окна |
| `crates/mostik-plugin-host` | песочница: проверка и запуск плагинов | сеть, состояние приложения, окна |
| `app/src-tauri` | процесс приложения: состояние, работа с системой, что разрешено интерфейсу | JSON Телемоста, правила, которые могут быть чистыми |
| `app/ui` | то, что видит пользователь; сообщения хранятся здесь | запросы к Телемосту, копии правил из `core` |

Важнее всего три правила:

1. **Одно правило живёт в одном месте.** Прежде чем писать вспомогательную функцию, поищите готовую.
2. **У каждого куска данных один владелец.** Другая сторона может его показывать, но не вычисляет заново.
3. **Не верьте тому, что пришло извне.** Проверяйте ID, адреса и имена файлов от сервера и от интерфейса,
   ограничивайте размер того, что скачиваете и храните.

Данные аккаунта, которые вы сохраняете на диск, должны удаляться при выходе из него.

## Все платформы

Мостик работает на Linux, Windows и macOS. **Новую функцию пишите сразу для всех трёх**, в одном pull request.

- Сначала поищите общий способ: в Tauri или в зависимостях, которые уже есть. Код для одной системы нужен, только если
  общего способа нет.
- Если пишете код под `#[cfg(...)]`, не забудьте остальные системы: Мостик должен собираться и работать и там. CI
  проверяет pull request на Linux и Windows, а ошибку на macOS не заметит.
- На Linux есть GNOME и KDE, Wayland и X11. Не рассчитывайте на что-то одно.
- Если на какой-то системе функцию сделать нельзя, договоритесь об этом в issue и не показывайте там её настройки.
- Проверять на всех системах не обязательно: напишите в pull request, на каких не проверили.

## Тесты

**Новое поведение приходит с тестами**, исправление ошибки с тестом, который без него падает. Проверьте обычный случай,
границы и отказы. Если что-то трудно проверить тестом (системный вызов, окно), вынесите решение в обычную функцию и
проверьте её.

Перед отправкой запустите то же, что и CI. Он собирает на Rust из `rust-version` в `Cargo.toml`, и более новый Rust
может пропустить то, на чём CI упадёт:

```bash
cargo fmt --all --check
scripts/ui.sh build
cargo clippy --locked -p mostik-ui --target wasm32-unknown-unknown --all-targets -- -D warnings
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace --all-features
```

Если добавили зависимость, запустите и `cargo deny --locked check bans licenses sources`.

Если меняется интерфейс, посмотрите на него в светлой и тёмной теме и в узком окне.

Для проверки на настоящем аккаунте возьмите чат, где кроме вас никого нет.

## Комментарии и документация

- Комментарии в коде пишите на английском. Объясняйте, почему так, а не что делает код: ограничение системы,
  странность Телемоста, откуда взялось число.
- Новый модуль начинайте с комментария `//!`: для чего он. У каждого `unsafe` должен быть комментарий `// SAFETY:`.
- Не оставляйте `TODO`, закомментированный код и отладочный вывод. На то, что осталось сделать, откройте issue.
- Если меняется то, что описано в `README.md` или `docs/`, поправьте и описание в том же pull request.
- Тексты интерфейса пишите на русском и английском (`app/ui/src/i18n.rs`).
- Если изменение заметят пользователи, добавьте строку в `CHANGELOG.md`, на русском, в раздел ещё не вышедшей версии.
  Если не уверены в формулировке или разделе, спросите в pull request.
- Для чужого кода, картинок и звуков нужны источник и лицензия, которая разрешает их в проекте под MIT.

## Pull request

- Открывайте в `dev`, не в `main`: слияние в `main` выпускает новую версию.
- Одна тема, один pull request. Если изменено больше примерно 1000 строк, разбейте его на части, которые можно
  проверить по отдельности.
- Коммиты и заголовок пишите по [Conventional Commits](https://www.conventionalcommits.org/ru/v1.0.0/), на английском:
  `fix(feed): keep the place after a reload`.
- GitHub подставит в описание [наш шаблон](.github/pull_request_template.md). Напишите, какую проблему вы решаете, как и
  что проверили. Если меняется интерфейс, приложите снимки экрана.
- Не добавляйте файлы своих инструментов: настройки IDE и ИИ-агентов, планы, `openspec/`.
- Если код меняется во время ревью, обновляйте и описание.

**Всё здесь видно всем.** Не публикуйте сообщения, имена коллег, ID чатов, cookie и токены: ни в тексте, ни на снимках
экрана, ни в журналах, ни в тестах. Если токен или cookie всё-таки попали сюда, удалить их мало: выйдите из аккаунта
в Мостике, чтобы завершить этот сеанс.

Присылая изменения, вы соглашаетесь, что они выходят под [лицензией MIT](LICENSE).

---

# Contributing to Mostik

[На русском](#как-помочь-мостику)

Thanks for helping! Issues and pull requests are welcome in English or Russian.

**Found a vulnerability?** Report it [privately](SECURITY.md), not in an issue or a pull request.

## Before you start

- For a bug fix or a small change, just open a pull request.
- For a new feature, a new look, a new dependency or a change across several parts, open an
  [issue](https://github.com/mostik-dev/Mostik/issues) first. It is easier to agree on the approach before the code
  is written.
- How to build and run Mostik is in [docs/build.md](docs/build.md) (in Russian).

## Where code goes

Mostik is a large project, so every part has one job:

| Part | Its job | Keep out |
|---|---|---|
| `crates/mostik-core` | the data model and pure rules over it | network, files, clock, `async`, Tauri |
| `crates/mostik-yandex` | everything about the Telemost protocol: hosts, requests, parsing | application state, windows |
| `crates/mostik-ipc` | the contract between the backend and the UI | logic |
| `crates/mostik-plugin-api` | the contract with plugins: calls, permissions, limits | application state, windows |
| `crates/mostik-plugin-host` | the sandbox: checks and runs plugins | network, application state, windows |
| `app/src-tauri` | the application process: state, the system, what the UI may ask for | Telemost JSON, rules that could be pure |
| `app/ui` | what the user sees; it holds the messages | requests to Telemost, copies of rules from `core` |

Three rules matter most:

1. **One rule, one place.** Before writing a helper, look for one that already does it.
2. **One owner for each piece of data.** The other side may show it, but does not work it out again.
3. **Do not trust what comes from outside.** Check IDs, addresses and file names from the server and from the UI, and
   limit the size of what you download or keep.

Account data that you save to disk must be deleted when the user signs out.

## All platforms

Mostik works on Linux, Windows and macOS. **Write a new feature for all three at once**, in one pull request.

- Look for a shared way first: in Tauri or in the dependencies we already have. Code for one system is only for when
  there is no shared way.
- If you write code under `#[cfg(...)]`, remember the other systems: Mostik must build and work there too. CI checks a
  pull request on Linux and Windows, but will not notice an error on macOS.
- Linux means GNOME and KDE, Wayland and X11. Do not count on just one of them.
- If a feature cannot be made on some system, agree on that in the issue, and do not show its settings there.
- You do not have to test on every system: say in the pull request which ones you did not test on.

## Tests

**New behaviour comes with tests**, and a bug fix comes with a test that fails without it. Cover the usual case, the
edges and the failures. If something is hard to test (a system call, a window), move the decision into a plain function
and test that.

Before you push, run what CI runs. It builds with the Rust from `rust-version` in `Cargo.toml`, and a newer one may let
through what fails there:

```bash
cargo fmt --all --check
scripts/ui.sh build
cargo clippy --locked -p mostik-ui --target wasm32-unknown-unknown --all-targets -- -D warnings
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace --all-features
```

If you added a dependency, also run `cargo deny --locked check bans licenses sources`.

If the interface changes, look at it in the light and the dark theme and in a narrow window.

When you test with a real account, use a chat with nobody else in it.

## Comments and docs

- Write comments in English. Explain why, not what: a system limit, an oddity of Telemost, the reason for a number.
- Start a new module with a `//!` comment that says what it is for. Give every `unsafe` a `// SAFETY:` comment.
- Leave out `TODO`, commented-out code and debug output. Open an issue for what is left to do.
- If you change something described in `README.md` or `docs/`, update it in the same pull request.
- Interface texts are in both Russian and English (`app/ui/src/i18n.rs`).
- If users will notice the change, add a line to `CHANGELOG.md`, in Russian, under the version that is not released yet.
  If you are not sure about the wording or the section, ask in the pull request.
- Code, pictures and sounds made by others need a source and a licence that allows them in an MIT project.

## Pull requests

- Open them into `dev`, not `main`: a merge into `main` releases a new version.
- One topic per pull request. Over about 1,000 changed lines, please split it into parts that can be reviewed one by one.
- Use [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/) for commits and the title:
  `fix(feed): keep the place after a reload`.
- GitHub fills the description with [our template](.github/pull_request_template.md). Say what problem it solves, how,
  and what you tested. Add screenshots if the interface changes.
- Leave out the files of your own tools: settings of IDEs and AI agents, plans, `openspec/`.
- Keep the description up to date when the code changes during the review.

**Everything here is public.** Leave out messages, names of colleagues, chat IDs, cookies and tokens: in the text, in
screenshots, in logs and in tests. If a token or a cookie did get in, deleting it is not enough: sign out in Mostik to
end that session.

By contributing, you agree that your work is released under the [MIT licence](LICENSE).
