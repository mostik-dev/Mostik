# Plugins

A plugin adds slash commands and message menu items to Mostik. It is a WebAssembly module that runs in a
sandbox and gets only what you allow.

Example: [`examples/plugins/hello`](../examples/plugins/hello) (a command, a menu item, switches).

## Installing and managing

Everything is in Preferences, under *Plugins*.

- **From a file:** *Install plugin…* and pick the `.wasm`. A signed plugin needs its `.wasm.minisig` beside it.
- **Update:** install the new file. Mostik never installs or updates anything by itself.
- **Turn on or off, remove:** on the card. *Turn off all plugins*, or starting with `--safe-mode`
  (`MOSTIK_NO_PLUGINS=1`), loads none.

Before anything is installed or turned on, a window of the system shows what the plugin may do. The answer that
gives nothing comes first and is the default. On Linux Mostik draws this window itself, in its own colours: the
plugin's picture, name and version at the top, warnings that always show, and what goes together (what it will be
able to do, its commands and menu items, its ID and hash) folded under a title with a short list beside it. Like
the system's own, the page cannot answer it.

A plugin may have a picture and settings of its own (a section under *Plugins*): switches, and choices of
one of a few values (a period, say). The sign (i) beside its name shows its permissions, commands, ID, hash
and publisher.

## What a plugin can do

It runs when you call it: `/name args` at the start of a message, or an item of a message's menu. To send a
`/word` as text, start it with `//`. It answers with effects that Mostik carries out: a draft above the message
field (you insert it or not), a short notice, a link that opens only after you press *Open*.

| Permission | Lets the plugin |
|---|---|
| `commands` | run its slash commands |
| `message_actions` | add items to a message's menu |
| `drafts` | offer text above the message field |
| `notices` | show short notices |
| `storage` | keep up to 1 MB of its own data |
| `open_links` | ask to open links |

The contract has more permissions (reading chats, tools for AI agents, a chat of the plugin's own): this version
of Mostik does not give them yet, and does not install a plugin that asks for them.

## Safety

- **Sandbox.** No files, network, clock or environment; only Mostik's two host functions. A fresh instance per
  call, with 3 seconds of work and 64 MB of memory; at most 64 host calls a call, storage and logging
  included; the module's start and its runtime's setup may take at most 20 million instructions.
- **Pinned and signed.** Mostik keeps the hash of the module you approved and checks it before it runs. The list
  of approvals is signed with a key in the system's password store; a list changed by something else leaves its
  plugins off until you approve them again. Without the password store plugins are off.
- **Publisher.** A plugin may be signed with its publisher's [minisign](https://jedisct1.github.io/minisign/) key.
  Once installed, only a module signed by the same key replaces it.
- **Apart.** Each plugin has its own storage, settings and chat IDs, and cannot call or read another.
- **Limits.** Runs and links of each plugin are limited, and two plugins run at a time at most.
- **Cut.** A plugin gets at most 20 000 characters of a message's text; a message cut so has `cut` set.
- **Log.** The *Plugins* page shows what plugins did: when, which plugin, which chat, the outcome. Never the text
  of a message.

Sign-out removes the plugins' storage and log; the plugins stay installed.

## Writing a plugin

Start from [`examples/plugins/hello`](../examples/plugins/hello).

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
mostik-plugin-api = { git = "https://github.com/mostik-dev/Mostik", features = ["guest"] }
```

```bash
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown
# target/wasm32-unknown-unknown/release/<crate>.wasm: install it from Preferences, Plugins
```

The contract, the manifest's rules and the limits are documented in
[`crates/mostik-plugin-api`](../crates/mostik-plugin-api/src/lib.rs) (`cargo doc --open`); Mostik says which
rule a module breaks when it refuses it. Outside WebAssembly the host calls answer "no host", so `cargo test`
works on the plugin's own logic.

To give a plugin to others, sign it, so their Mostik takes updates only from you:

```bash
minisign -G     # once; the second line of minisign.pub goes into the manifest: publisher: Some("RW…".into())
minisign -Sm target/wasm32-unknown-unknown/release/<crate>.wasm   # writes <crate>.wasm.minisig
```

Ship the `.wasm` with its `.wasm.minisig`.

A module written without the `guest` helpers must import only `mostik.host_call` and `mostik.host_take`, export
`memory`, `mostik_api_version`, `mostik_alloc` and `mostik_call`, and be at most 16 MB; see [`abi`](../crates/mostik-plugin-api/src/lib.rs).
