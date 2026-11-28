# Plugins

A plugin adds slash commands and message menu items to Mostik. It is a WebAssembly module you
install from a file in **Preferences → Plugins**.

## What a plugin can do

A plugin runs only when you call it:

- `/name args` typed at the start of a message runs the plugin's command instead of sending the text;
- an item the plugin adds to a message's menu runs it with that one message.

A command of a plugin that is off is not sent as text either. To send a text that starts with `/`,
start it with `//`: `//hello` goes as `/hello`.

It answers with **effects**, and Mostik carries them out:

| Effect | What happens |
|---|---|
| Draft | A text is offered above the message field. You insert it or dismiss it; nothing is sent. A link in it must show its address. |
| Notice | A short notice with the plugin's name. |
| Open link | Mostik shows the whole `http`/`https` address and opens it in the browser only if you agree. |

While it runs, a plugin may keep data in a small storage of its own and read the history of the
chats you granted it.

## Safety

- **Sandbox.** A plugin runs in a WebAssembly interpreter with no WASI: no files, network, clock,
  environment, session cookies or other chats. It can import only Mostik's two host functions.
- **Fresh instance per call.** Nothing survives a call except the plugin's storage. Each call has
  a fuel limit (a looping plugin stops within a fraction of a second), 32 MB of memory and at
  most 64 host calls.
- **Permissions.** A plugin lists what it needs; you approve the list in a system dialog when
  installing or turning it on. The page cannot approve anything for you.
- **Pinned module.** Mostik keeps the SHA-256 of the module you approved. A module changed on
  disk, or one that asks for other permissions, stays off until you approve it again.
- **Chats only when granted.** Reading history needs a grant you give per chat, for 1 to 8 hours;
  grants live in memory and end at sign-out or when Mostik exits. Each grant gives at most 1000
  messages; service chats cannot be granted.
- **Nothing is sent by a plugin.** Drafts go into the field only when you insert them.
- **Limits.** 20 runs per minute per plugin, 3 links per minute, 5 history reads per run.
- **Log.** Preferences → Plugins shows what plugins did: when, which plugin, which chat, the
  outcome. Never the text of a message.
- **Off switch.** "Turn off all plugins" in Preferences, or start Mostik with `--safe-mode` (or
  `MOSTIK_NO_PLUGINS=1`): no plugin loads.

Sign-out removes the plugins' storage and log; the plugins stay installed.

## Permissions

| Permission | Lets the plugin |
|---|---|
| `commands` | run its slash commands, with their arguments and the chat's title |
| `message_actions` | add items to a message's menu and get the message picked |
| `drafts` | offer text above the message field |
| `notices` | show short notices |
| `storage` | keep up to 256 KB of its own data (256 keys, 16 KB per value) |
| `read_chats` | read the history of chats you grant |
| `open_links` | ask to open links |

## Managing plugins

- **Install:** Preferences → Plugins → *Install plugin…*, pick a `.wasm` file, read the permissions,
  confirm. Installing a module with the same ID replaces the old one and keeps its storage.
- **Turn on/off, remove:** on the plugin's card. Turning on asks for your approval again.
- **Grant chats:** *Allow reading chats…* on the card of a plugin with `read_chats`.

Mostik does not update plugins. To update one, install the new file.

## Writing a plugin

The example in [`examples/plugins/hello`](../examples/plugins/hello) is a complete plugin: a
`/hello [name]` command that drafts a greeting and counts greetings in storage, and a
*Count words* item in the message menu.

```toml
# Cargo.toml
[lib]
crate-type = ["cdylib"]

[dependencies]
mostik-plugin-api = { git = "https://github.com/tsarev-i/Mostik", features = ["guest"] }
```

```rust
use mostik_plugin_api::guest::{Plugin, export_plugin};
use mostik_plugin_api::{ChatView, CommandDecl, Effect, Manifest, Permission};

struct Hello;

impl Plugin for Hello {
    fn manifest() -> Manifest {
        Manifest {
            id: "org.example.hello".into(),
            name: "Hello".into(),
            version: "1.0.0".into(),
            description: "Drafts a greeting.".into(),
            permissions: vec![Permission::Commands, Permission::Drafts],
            commands: vec![CommandDecl {
                name: "hello".into(),
                description: "Drafts a greeting".into(),
                usage: "[name]".into(),
            }],
            message_actions: vec![],
        }
    }

    fn command(_name: &str, args: &str, chat: &ChatView) -> Result<Vec<Effect>, String> {
        let who = if args.is_empty() { chat.title.as_str() } else { args };
        Ok(vec![Effect::Draft { text: format!("Hello, {who}!") }])
    }
}

export_plugin!(Hello);
```

Build and install:

```bash
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown
# target/wasm32-unknown-unknown/release/<crate>.wasm → Preferences → Plugins → Install plugin…
```

`guest::storage_get`, `guest::storage_set`, `guest::read_history` and `guest::log` make host calls.
Outside WebAssembly they answer "no host", so `cargo test` works on the plugin's own logic.
Return `Err(message)` from a handler to show the user an error.

### Rules the manifest must follow

- `id`: 3 to 64 lowercase letters, digits, `.` and `-`, starting with a letter (`org.example.hello`).
- Command names and action IDs: 1 to 32 lowercase letters, digits and `-`, starting with a letter.
  A command name an enabled plugin already uses cannot be installed twice.
- Commands need `commands`, message actions need `message_actions`, each effect needs its permission.
- Names, titles and descriptions have no control or invisible characters.
- At most 16 commands, 8 actions and 4 effects per reply; a draft up to 4000 characters, a notice
  up to 300 on one line, a link up to 2048.
- A draft has no link with a caption (`[text](url)`): a reader would not see where it leads. Write
  the address itself.

### The contract underneath

If you build a plugin without the `guest` helpers (any language that targets WebAssembly), the
module must:

- import only `mostik.host_call(ptr: i32, len: i32) -> i32` and `mostik.host_take(ptr: i32)`;
- export `memory`, `mostik_api_version() -> i32` (returns `1`), `mostik_alloc(len: i32) -> i32`
  and `mostik_call(ptr: i32, len: i32) -> i64` (the reply's pointer in the high 32 bits, its
  length in the low ones).

Calls, replies, host calls and their answers are JSON of at most 256 KB, defined in
[`crates/mostik-plugin-api`](../crates/mostik-plugin-api/src/lib.rs). A host call writes its
request, gets the reply's length from `host_call`, then `host_take` copies the reply to room the
plugin made for it.
