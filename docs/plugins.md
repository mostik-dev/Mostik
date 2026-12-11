# Plugins

A plugin adds slash commands and message menu items to Mostik, and may read the chats you allow. It is a
WebAssembly module that runs in a sandbox and gets only what you allow.

Example: [`examples/plugins/hello`](../examples/plugins/hello) (a command, a menu item, switches).

## Installing and managing

Everything is in Preferences, under *Plugins*.

- **From the catalog:** *Catalog of plugins*, *Install*. The [catalog](https://github.com/mostik-dev/mostik-catalog)
  lists plugins reviewed by Mostik's developers, each version pinned by its hash.
- **From a file:** *Install plugin…* and pick the `.wasm`. A signed plugin needs its `.wasm.minisig` beside it.
- **Update:** *Update to …* on the card when the catalog has a newer version from the same publisher, or install
  the new file. Mostik never installs or updates anything by itself.
- **Turn on or off, remove:** on the card. *Turn off all plugins*, or starting with `--safe-mode`
  (`MOSTIK_NO_PLUGINS=1`), loads none.

Before anything is installed or turned on, a window of the system shows what the plugin may do. The answer that
gives nothing comes first and is the default. On Linux Mostik draws this window itself, in its own colours: the
plugin's picture, name and version at the top, warnings that always show, and what goes together (what it will be
able to do, its commands and menu items, its ID and hash) folded under a title with a short list beside it. Like
the system's own, the page cannot answer it. The card says where the plugin comes from: *By Mostik*,
*Reviewed* (its module is in the catalog) or *Not reviewed*.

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
| `read_chats` | read and search the chats you grant, and see who is in them |
| `read_files` | read text files of messages in those chats |
| `open_links` | ask to open links |
| `here` | read, while its command runs, the chat or thread it was typed in and the message quoted there |

The contract has more permissions (tools for AI agents, messages in your name, a chat of the plugin's own): this
version of Mostik does not give them yet, and does not install a plugin that asks for them.

## Chat access

On the plugin's page, *Chat access* lists your chats by the sections of the sidebar, each with *Read*. You pick
a term (an hour at first, up to 8 hours, or forever); *Give access* confirms all of it in one window of the
system. A section you made may be given as a whole; a chat that joins it later waits for your approval.

A plugin with `read_chats` and without `open_links` reads all your chats while it is on, those you join later
too: nothing it reads can leave Mostik, and what it shows you see. The window that installs or turns it on says
so, and its page has no *Chat access*: there is nothing to pick. To make it stop reading, turn it off or remove
it. An update that adds `open_links` ends this, and its window says so: such a version gets chats as any other
plugin.

Access ends when its term runs out, when you take it away, sign out, leave the chat, or remove the plugin.
Access for a while also ends when the plugin is turned off or updated, and when Mostik closes; access forever,
when all plugins are turned off at once, when the catalog withdraws the plugin, or with an update of a plugin
that is not signed (an update of a signed one comes only from its publisher).

## Safety

- **Sandbox.** No files, network, clock or environment; only Mostik's two host functions. A fresh instance per
  call, with 3 seconds of work and 64 MB of memory; at most 64 host calls a call, storage and logging
  included; the module's start and its runtime's setup may take at most 20 million instructions.
- **Pinned and signed.** Mostik keeps the hash of the module you approved and checks it before it runs. The list
  of approvals is signed with a key in the system's password store; a list changed by something else leaves its
  plugins off until you approve them again. Without the password store plugins are off.
- **Publisher.** A plugin may be signed with its publisher's [minisign](https://jedisct1.github.io/minisign/) key.
  Once installed, only a module signed by the same key replaces it.
- **Catalog.** Mostik takes the catalog only signed by the key built into it, never an older one than it has,
  and installs nothing from an expired one. What the catalog withdraws is turned off and cannot be turned on;
  the last catalog is kept, so this holds offline too.
- **Apart.** Each plugin has its own storage, settings and chat IDs, and cannot call or read another.
- **Limits.** Requests to Telemost of all plugins together are limited (the limit is on the *Plugins* page), as
  are runs and links, and two plugins run at a time at most. One run of a command or a menu item makes at most 5
  requests (reads of files included). One search covers at most 10 chats and makes at most 6 requests: chats past
  them come back in `failed`. A grant gives at most 1000 messages; one given for good gets them anew every 8
  hours. A plugin learns when each chat it reads had its newest message, so it reads again only those that
  changed.
- **Cut.** A plugin gets at most 20 000 characters of a message's text, 2000 of a quote or a forwarded message,
  and 10 forwarded messages; a message cut so has `cut` set.
- **Log.** The *Plugins* page shows what plugins did: when, which plugin, which chat, the outcome. Never the text
  of a message or a file.

Sign-out removes the plugins' storage, log and access; the plugins stay installed.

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

Ship the `.wasm` with its `.wasm.minisig`. To get into the catalog, see
[mostik-catalog](https://github.com/mostik-dev/mostik-catalog#readme).

A module written without the `guest` helpers must import only `mostik.host_call` and `mostik.host_take`, export
`memory`, `mostik_api_version`, `mostik_alloc` and `mostik_call`, and be at most 16 MB; see [`abi`](../crates/mostik-plugin-api/src/lib.rs).
