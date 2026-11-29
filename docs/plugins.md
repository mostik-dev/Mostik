# Plugins

A plugin adds slash commands and message menu items to Mostik. It is a WebAssembly module you
install from a file in **Preferences → Plugins**.

## What a plugin can do

A plugin acts only when you call it (Mostik runs its module on its own only to read its manifest,
when you install it and at start, with nothing to ask for and no effect):

- `/name args` typed at the start of a message runs the plugin's command instead of sending the text;
- an item the plugin adds to a message's menu runs it with that one message.

A command of a plugin that is off is not sent as text either, nor is any `/word` while the list of
plugins does not read. Only a word a command may be named by counts (lowercase Latin letters,
digits and `-`): a path such as `/etc/hosts`, `/Привет` or `// a comment` goes as it is. To send a
`/word` that could be a command as text, start it with `//`: `//hello` goes as `/hello`.

It answers with **effects**, and Mostik carries them out:

| Effect | What happens |
|---|---|
| Draft | A text is offered above the message field, with the plugin's name and its length. You insert it or dismiss it; nothing is sent. A link in it is its address as it is, never `[caption](address)` markup. Inserted at the start of an empty field, a text that begins with `/` gets a second one, so it goes as text and never runs a command. The offer goes when the plugin is turned off, removed or updated. |
| Notice | A short notice, shown as the plugin's: «Plugin “Name”: …». |
| Open link | Mostik shows the site (an international name also in ASCII, a plain `http` one with a warning) and the whole address, and opens it in the browser only if you press "Open": "Do not open" comes first and is the default, and closing the window opens nothing. Links to this machine or its network (IP addresses, `localhost`, single-label and `.local`-like names) do not open. |

While it runs, a plugin may keep data in a small storage of its own and read the history of the
chats you granted it.

A plugin may have **switches** of its own: an enabled plugin that declares them gets a section of
Preferences under *Plugins*, named after it. Only you change them; the plugin reads them, and a
command or menu item may be there only while its switch is on. A switch gives no permission.

## Safety

- **Sandbox.** A plugin runs in a WebAssembly interpreter with no WASI: no files, network, clock,
  environment, session cookies or other chats. It can import only Mostik's two host functions.
- **Module checked before it is translated.** Its sections are counted; a function is 256 KB at
  most and nests blocks 10 000 deep at most, a type has at most 64 parameters and 16 results, the
  table elements of all segments are 200 000 at most, and the work its translation takes (each
  branch and call by the values it copies) is bounded per function and in all, so a module of a
  few hundred kilobytes cannot hold gigabytes before the window of consent shows.
- **Fresh instance per call.** Nothing survives a call except the plugin's storage. Each call has
  3 seconds of its own work (fuel is given in slices and the clock checked between them, so a
  looping plugin stops on time whatever its instructions), 32 MB of memory and at most 64 host
  calls; the time history reads wait for Telemost moves the 3 seconds, by 20 at most. Copying
  and filling memory cost a unit of fuel per 8 bytes, and growing memory past 32 MB answers -1.
  A module may declare at most 50 000 functions, 10 000 globals, 10 000 exports, 100 000 data
  segments, 50 000 locals in a function, one table and one memory; its start function gets 20
  million units of fuel. Two plugin calls run at a time at most, and a plugin called again while
  it runs is refused.
- **Permissions.** A plugin lists what it needs; you approve the list in a system dialog when
  installing or turning it on. The page cannot approve anything for you. In every such dialog
  (install, turn on, allow chats, remove) the answer that gives nothing comes first and is the
  default, and closing the dialog gives nothing: a key meant for the message field never approves.
- **Pinned module.** Mostik keeps the SHA-256 of the module you approved and checks it before any
  of the module's code runs. The list of what you approved is signed, record by record and as a
  whole, with a key kept in the system's password store, which also keeps the signature of the
  list Mostik wrote last: a record changed by anything but Mostik, an older copy of the list put
  back, or a list of another data directory leaves its plugins off until you turn them on and
  approve them again, and then they start as new (no data, settings or chat IDs of before). A
  list that is not the one Mostik wrote last (removed, emptied, put back) is named in Preferences:
  plugins stay off, nothing can be installed and no `/word` is sent as text until you accept the
  list as it is; plugins missing from it have to be installed again.
  Without the password store plugins are off. The key protects against what can write files but
  not read the password store as you (a sync folder, a restored backup, on macOS another app); a
  program that runs as you on Linux or Windows can read it too.
  Two plugins may not have names that read alike. A module changed on disk stays off and is not started; install the
  plugin again. One that asks for other permissions stays off until you approve it again.
- **Publisher.** A plugin may be signed with its publisher's [minisign](https://jedisct1.github.io/minisign/)
  key. The approval window says whether it is and shows the key's fingerprint (a hash of the key
  itself, not minisign's key ID, which any key may carry). Once a signed plugin is installed,
  only a module signed by the same key replaces it; another one has to wait until you remove the
  installed plugin (with its data). A `.minisig` next to a module that names no key does not
  install: it is not the plugin that was signed.
- **Bound to your approval.** A run, a chat grant and what a run brings back (drafts, notices,
  links, storage writes) count only while the plugin keeps the approval they began under: turning
  it off and on, updating or removing it ends them.
- **Chats only when granted.** Reading history needs a grant you give per chat, for 1 to 8 hours
  by the clock (time the computer sleeps counts);
  grants live in memory and end at sign-out, when Mostik exits, or when you leave the chat. Each
  grant gives at most 1000 messages; service chats cannot be granted.
- **Nothing is sent by a plugin.** Drafts go into the field only when you insert them.
- **Storage after success only.** What a run puts in its storage is written once the run has
  answered and its answer passed the checks; a run that fails or is refused keeps nothing. The
  storage is not signed: what can write the data directory can change what a plugin finds there
  (its drafts and notices are checked all the same).
- **Limits.** 20 runs per minute per plugin, 3 links per minute, 30 changes of its switches per
  minute, 5 history reads per run; a read
  waits for Telemost at most 5 seconds, all reads of a run 15 seconds. A page that does not fit
  into one reply (256 KB) comes shorter.
- **Log.** Preferences → Plugins shows what plugins did: when, which plugin, which chat, the
  outcome, notices and writes to its storage included. Never the text of a message, nor anything
  a plugin wrote: the chat is always one Mostik knows, and a plugin runs only in a chat of yours
  that is not the service chat. The log keeps its last 1000 lines (cut to them as it grows past
  512 KB) and shows the last 200. Each
  plugin has quotas in it: what you did (installs, turning on and off, grants), history it read,
  the links it opened, and the rest (commands, offers, notices, storage writes, anything refused).
  Of each, at most 100 lines are kept and 20 shown, and of the reads at most 20 and 5 of one chat,
  so a plugin that calls on and on, or reads one chat over and over, pushes out only its own lines
  of that kind. It is shown only while the account it is of is signed in.
- **Chat IDs of its own.** A plugin sees a chat by an ID made for it (a keyed hash of Telemost's),
  so it never learns Telemost's IDs, which name the people of a direct chat. (Titles and the time of
  messages are the same for every plugin: two plugins that read the same chat can still tell so.) The IDs stay while the plugin keeps its data and change at sign-out.
- **Off switch.** "Turn off all plugins" in Preferences, or start Mostik with `--safe-mode` (or
  `MOSTIK_NO_PLUGINS=1`): no plugin loads. Turning off holds after a restart even when the list of
  plugins cannot be written (the password store refuses): it is noted beside the list, and only
  if that fails too does Mostik say the plugins are off until it is closed. That note is a file
  of its own until the list is written again (at the next start with the password store): what
  removes it, or puts back a copy of the data directory without it, turns them on again.

Sign-out removes the plugins' storage and log; the plugins stay installed. A second Mostik started
with the same data (macOS lets one start from a terminal) keeps its plugins off. So does signing in with
another account than the one they are of (after a session expired, say). Plugins do not run, and
no chat can be granted to them, until Mostik knows which account it is connected as. A list of
installed plugins that does not read (written by a newer Mostik, say) stays as it is: plugins are
off and nothing can be installed until it reads again or is removed by hand.

A plugin that is off is not loaded: Mostik only checks its module's hash at start, and loads it
when you turn it on.

## Permissions

| Permission | Lets the plugin |
|---|---|
| `commands` | run its slash commands, with their arguments and the chat's title |
| `message_actions` | add items to a message's menu and get the message picked |
| `drafts` | offer text above the message field |
| `notices` | show short notices |
| `storage` | keep up to 256 KB of its own data as JSON (256 keys, 16 KB per value), written once a call has succeeded |
| `read_chats` | read the history of chats you grant |
| `open_links` | ask to open links |

## Managing plugins

- **Install:** Preferences → Plugins → *Install plugin…*, pick a `.wasm` file, read the permissions,
  confirm. A signed plugin's `.wasm.minisig` must lie next to the file.
- **Update:** install the new file. The window shows the versions (and warns of an older one) and
  the permissions the update adds. A module signed by the same publisher keeps the plugin's
  data; for an unsigned plugin a second window asks whether the new module gets the old one's
  data ("Remove its data" first).
- **Turn on/off, remove:** on the plugin's card. Turning on asks for your approval again.
- **Grant chats:** *Allow reading chats…* on the card of a plugin with `read_chats`.
- **A plugin's switches:** its own section under *Plugins* in Preferences. Installing a new build
  keeps them.

Mostik does not update plugins. To update one, install the new file.

## Writing a plugin

The example in [`examples/plugins/hello`](../examples/plugins/hello) is a complete plugin: a
`/hello [name]` command that drafts a greeting and counts greetings in storage, a *Count words*
item in the message menu, and two switches in its section of Preferences.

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
                when: None,
            }],
            message_actions: vec![],
            settings: vec![],
            publisher: None,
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

### Signing

A plugin you give to other people should be signed, so their Mostik takes updates only from you:

```bash
minisign -G                                   # once: minisign.pub and your secret key
# The second line of minisign.pub goes into the manifest: publisher: Some("RWQ…".into())
cargo build --release --target wasm32-unknown-unknown
minisign -Sm target/wasm32-unknown-unknown/release/<crate>.wasm   # writes <crate>.wasm.minisig
```

Ship the `.wasm` and its `.wasm.minisig` together. A module that names a publisher does not install
without a valid signature by that key. Keep the secret key: an update signed by another key does
not replace the installed plugin.

`guest::storage_get`, `guest::storage_set`, `guest::chats` (the chats granted now, with their IDs),
`guest::read_history`, `guest::settings` and `guest::log` make host calls. Outside WebAssembly they answer "no host", so `cargo test` works on the plugin's
own logic. Return `Err(message)` from a handler to show the user an error.

### Switches

```rust
settings: vec![SettingDecl {
    id: "formal".into(),
    title: "Formal greeting".into(),
    description: String::new(),
    default: false,
}],
```

Read one with `guest::setting_on("formal")` (or all with `guest::settings()`). A command or action
with `when: Some("formal".into())` is there only while that switch is on: hidden from the menu and
the suggestions, and refused if called anyway.

### Rules the manifest must follow

- `id`: 3 to 64 characters in reverse domain form, at least two parts separated by dots, each of
  lowercase letters, digits and `-`, starting with a letter and not ending with `-`
  (`org.example.hello`).
- `name` is letters, digits and the signs `` -_.,'&()+!?:#/`` (no other symbols or emoji). It,
  `version` and `id` do not read as Mostik's, Telemost's, Yandex's or the system's, in any case,
  spacing, marks, style, ligatures or look-alike letters and signs (`Mostik`, `M0stik`, `Мостик`,
  `Móstik`, `Ｍｏｓｔｉｋ`, `Mos†ik`, `System`, `dev.mostik.tools`).
- Command names, action IDs and switch IDs: 1 to 32 lowercase letters, digits and `-`, starting
  with a letter. A `when` names a switch of the same manifest.
  A command name an enabled plugin already uses cannot be installed twice. Names kept for
  Mostik's own commands (`call`, `invite`, `help`, `settings`, `status` and others, see
  `RESERVED_COMMANDS`) cannot be taken.
- Commands need `commands`, message actions need `message_actions`, each effect needs its permission.
- Every text of a plugin (names, titles, descriptions, notices, drafts, links) shows all it has: no
  control, format or invisible characters (zero-width characters, variation selectors, soft
  hyphens, fillers, line and paragraph separators, spaces other than the plain one, private use),
  except a zero-width joiner between two emoji and `U+FE0F` right after an emoji, at most 32 of
  them in a text. A combining mark sits on a letter, at most three on one; none on a Latin letter,
  and on a Cyrillic one only the stress mark (`U+0301`), once: those letters are written without
  them. No word mixes Latin, Cyrillic, Greek,
  Armenian, Georgian, Cherokee, Coptic, fullwidth or mathematical letters. Names, titles, descriptions and notices are one line; a
  draft may have line breaks, and loses the spaces at the ends of its lines. A draft has no tab
  (indent with spaces), and outside code no two spaces in a row and no space at the start of a
  line: they show next to nothing (indent in a code block). No text of a manifest has two spaces
  in a row. A link a draft shows has no site name written to pass for another (`аррӏе.com`,
  also without `https://`), no `@`, `\` or `%` in its host, and reads as an address; outside code
  no `://` stands where the message would not show a link. No mention by ID (`@<id>`): the field
  shows it as hex, the feed as a person's name.
- At most 16 commands, 8 actions, 8 switches and 4 effects per reply, of them one link to open; a
  draft up to 4000 characters, a notice up to 300 on one line, a link up to 2048.
- A draft has no link markup at all, `](` anywhere, in code too: a caption hides where a link leads
  and a title in quotes hides a text. Write the address itself. Markers are hidden in the field
  and the feed, so markup is held to one way of writing what it shows: no bold, italic, struck or
  underlined text that is only spaces or has a space at its edge (`** **`, `**word **`), no two
  such pieces of one kind next to each other (`**a****b**`), no two bold or italic ones apart by
  spaces only (`**a** **b**`: write `**a b**`), and a code block as ```` ``` ````, a line break,
  the code, a line break, ```` ``` ```` at the start of a line, with no blank line just before or
  after it (the feed drops them).
- A link to open is `http` or `https` with a named host outside the user's machine and network:
  no IP address in any notation, `localhost`, single-label name or suffix such as `.local`,
  `.internal`, `.lan`, no name of a service that leads back to an address it spells (`nip.io`,
  `sslip.io`, `localtest.me`, `lvh.me`…); no user name or password; no host label mixing Latin,
  Cyrillic and Greek, nor one written wholly in letters that read as Latin ones (`аррӏе.com`). A name its owner points at a private address cannot be told before it is
  opened: Mostik does not look names up before you agree, the lookup itself would carry them out.
- A draft is what you may send to other people, so it is held to more: no sign drawn like an
  ASCII one (`U+037E` for `;`, `U+2024` for `.`, `U+2011` for `-`, `ː` for `:`, fullwidth
  punctuation, ornament brackets and bars), and in every text of a plugin no IPA or other Latin
  letter drawn like a plain one (`ɡ`, `ɑ`, `ǀ`, small capitals, superscript and subscript letters,
  ligatures such as `ﬁ`, historic Cyrillic variants; letters of living alphabets such as `ə` or `ɛ`
  are fine). What no check can see stays possible: a plugin with `read_chats` and
  `drafts` can still choose words, their order, write a word in look-alike letters of another
  script, or pick among the organization's own emoji codes (`:name:`, shown as pictures; the offer
  bar shows the codes). Read a draft before you send it.

### The contract underneath

If you build a plugin without the `guest` helpers, the module must be a freestanding WebAssembly
module (no WASI, no JavaScript glue) of at most 8 MB. Tried and working as they are: Rust, C and
C++ (clang, `--target=wasm32` without libc), Zig, AssemblyScript and TinyGo
(`-target=wasm-unknown`). Standard Go (`GOOS=wasip1`) and C# (NativeAOT-LLVM for
`wasm32-unknown-wasip1`) import WASI, which Mostik refuses; they work only after their WASI
imports are rewritten into stubs inside the module at build time, and each call then starts
their runtime anew (a few milliseconds and millions of instructions of the time limit). The
module must:

- import only `mostik.host_call(ptr: i32, len: i32) -> i32` and `mostik.host_take(ptr: i32)`;
- export `memory`, `mostik_api_version() -> i32` (returns `1`), `mostik_alloc(len: i32) -> i32`
  and `mostik_call(ptr: i32, len: i32) -> i64` (the reply's pointer in the high 32 bits, its
  length in the low ones).

The contract version must be one Mostik runs (`MIN_API_VERSION` to `API_VERSION`): a plugin built
for a newer contract asks for a newer Mostik, one built for a contract older than Mostik still runs
needs a rebuild against the current `mostik-plugin-api`.

Calls, replies, host calls and their answers are JSON of at most 256 KB, defined in
[`crates/mostik-plugin-api`](../crates/mostik-plugin-api/src/lib.rs). A host call writes its
request, gets the reply's length from `host_call`, then `host_take` copies the reply to room the
plugin made for it. What a plugin reads (calls, chats, messages, host replies) may gain fields in
later versions of Mostik: ignore the ones you do not know. What it sends is read strictly: an
unknown field there is an error.
