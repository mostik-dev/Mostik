# Plugins

A plugin adds slash commands, message menu items and tools for AI agents to Mostik. It is a
WebAssembly module that runs in a sandbox and gets only what you allow.

Examples: [`examples/plugins/hello`](../examples/plugins/hello) (a command, a menu item, switches) and
[MCP for agents](https://github.com/mostik-dev/mostik-plugin-mcp) (tools for AI agents).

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

It runs when you call it: `/name args` at the start of a message, an item of a message's menu, a button of its
message in its own chat (or a message you write there), or a tool an AI agent you let in calls. To send a `/word` that is a plugin's command as text, start it with `//`; any other `//text` goes as written. One with `wake`
also runs at times it picks, while Mostik is open. It answers with effects that Mostik carries out: a draft above
the message field (you insert it or not), a short notice, a link that opens only after you press *Open*, a
message in its own chat, the next time to run.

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
| `tools` | answer AI agents you let in |
| `send_messages` | write in your name where you allow it, when an agent asks |
| `ask_access` | ask you for access to chats, when an agent asks |
| `chat` | keep a chat of its own in Mostik, with buttons in its messages (and, if it says so, get what you write there) |
| `wake` | run by itself at times it picks, while Mostik is open |
| `agents` | ask AI agents on this computer through the runner; answers come to its chat |
| `here` | read, while its command runs, the chat or thread it was typed in and the message quoted there |

## Its own chat and its times

A plugin with `chat` has a chat of its own under *Drafts & sent* in the sidebar, with its name and picture. It
is Mostik's, not Telemost's: nothing of it leaves the computer, only you see it, and its page says so. The
plugin writes there from any of its runs, and may change or remove what it wrote. Its messages may have buttons:
each press runs it once, with what the button is for, and only while that message is as you saw it; a press
that fails says so under the message. There is a field to write in only when the plugin asks for one in its
manifest (`chatInput`): each message you write there runs it once. Once it is turned on or updated, and at the
start of each session, it may put its welcome there, which says what it can do: that run only writes in its chat
and keeps its data, and raises no notification. Who wrote each message (the plugin, you, Mostik about a run that
failed) the page says itself, never the plugin. A link in a plugin's message leads to a message of a chat it may
read. The last 500 messages are kept (of each conversation with an agent too, 8 MB in all); the chat goes with
the plugin's data (sign-out, removal, an update that does not keep them).

A plugin with `wake` asks Mostik to run it at a time, at least 5 minutes ahead, at most 32 times waiting, and
runs by itself at most 12 times an hour (one due past that waits its turn). Mostik
also runs it once it is turned on or updated, when you change one of its settings, and at the start of each
session, so it can pick its first time.
Times wait while Mostik is closed and come once at the next start; turning the plugin off or updating it ends
them. Such a run is nobody's: it may write in its chat and pick its next time, not offer drafts, show notices or
open links. What it writes in its chat raises a notification, once a run, unless the chat is muted (the bell
in its header).

`chat` and `wake` let nothing leave Mostik: a plugin that otherwise sends nothing anywhere still reads all
chats.

## Asking AI agents

A plugin with `agents` asks AI agents installed on your computer (Claude Code for now). Mostik does not start
them: the runner `mostik-agents` does, a program of yours that connects to Mostik's socket. The first time it
connects, a window of the system asks whether to let it in, with its path; once let in, its program needs no
window again until you *Forget* it on the plugin's page. A runner that is a script is asked about each time it
connects: Mostik sees only the interpreter (Python, Node), which may run another one next. While it is not
running, that page shows the command
that starts it, and the one that starts it when you log in (`--autostart on`): by its name when `PATH` finds that
program, else by its path.

- **Conversations.** The plugin's chat has a tab per conversation, `+` for a new one, at most 8 (a ninth closes
  the one left longest ago). An answer grows as the agent writes it; *Stop* ends it and keeps what came. *Reply in
  thread* on an answer opens its thread beside the conversation, as in Telemost's chats: the agent goes on from
  that answer there, while the conversation stays as it was. One level: a thread's answers have no threads. A
  thread is no tab and is not in Mostik's *Threads*; it closes with its conversation. The model is picked in the
  conversation's head. A conversation nobody wrote in for 7 days closes (1 or 3 days: *Keep conversations* on the
  plugin's page); one with an answer coming, or a thread written in, stays.
- **Profile and model.** The plugin's page picks those of new conversations: a profile is a folder of the agent's
  settings and sign-in in your home folder (`~/.claude`, `~/.claude-team`). The lists are the runner's; while it
  is not running, those it told when it was last connected, so they are picked then too (and a conversation's
  model in its head). A turn of a profile signs in as that
  profile, not with a key or token the runner was started with. The agent's answers have its picture.
- **Answers for a chat.** A command such as `/agent` may ask for an answer for the message field: it grows in a
  card above the field, *Insert* puts it there, nothing is sent by itself.
- **Only talk.** The agent has no tools, files, commands, network or MCP: text in the chats it reads can only
  spoil an answer you see before it goes. The runner can give it the MCP servers of its profile
  (`mostik-agents --mcp on`), and their tools only: then that text may make it call them, without asking you.
- **What leaves.** What the plugin passes the agent goes to its provider (Anthropic for Claude). A plugin with
  `agents` never reads all chats; with `here` it reads only the chat where you typed its command, that once.
- At most 3 answers come at once, the rest wait. The log has a line for each question and answer, never their
  text.

## Chat access

On the plugin's page, *Chat access* lists your chats by the sections of the sidebar, each with *Read* and
*Write*. You pick a term (an hour at first, up to 8 hours, or forever) and, for writing, whether each message
is shown to you first (*asking each time*) or goes at once (*without asking*). *Give access* confirms all of
it in one window of the system. A section you made may be given as a whole; a chat that joins it later waits
for your approval.

A plugin with `read_chats` and none of `tools`, `send_messages`, `open_links`, `ask_access` and `agents` reads all your
chats while it is on, those you join later too: nothing it reads can leave Mostik, and what it shows you see.
The window that installs or turns it on says so, and its page has no *Chat access*: there is nothing to pick.
To make it stop reading, turn it off or remove it. It is turned off when you sign out, or when another account
signs in: whoever signs in next turns it on again, in the same window (not while nobody is signed in). An update that adds any of those permissions ends this, and
its window says so: such a version gets chats as any other plugin.

Access ends when its term runs out, when you take it away, sign out, leave the chat, or remove the plugin.
Access for a while also ends when the plugin is turned off or updated, and when Mostik closes; access forever,
when all plugins are turned off at once, when the catalog withdraws the plugin, or with an update of a plugin
that is not signed (an update of a signed one comes only from its publisher).

## AI agents

Mostik is an MCP server for agents such as Claude Code, Codex and Cursor. The plugin's page has the commands
that connect them (*How to connect an agent*); they start `mostik --mcp-stdio`, which talks to the running
Mostik over a socket (a named pipe on Windows) open to your account alone.

- At an agent's first call Mostik asks whether to let it in, with the name the agent gives itself and the
  program that started it (neither can be checked). An approval is one connection to one plugin, for 8 hours
  at most. Before that the agent sees only the tools and prompts of the plugins that are on, nothing of chats.
- Each tool has a switch on the plugin's page; a tool that is off is not shown to agents.
- What a plugin reads goes to the agent, and so to whoever runs its model. People in those chats may write
  instructions meant for agents: Mostik marks every answer of a plugin that can get such texts as untrusted
  data, but watch what the agent does.
- **Messages in your name** go only where you allowed writing, begin with the words you set on the plugin's
  page (`AI:` at first), mention nobody, and are limited in number (5 a minute, 30 an hour, 100 a day for all
  plugins). With *asking each time* you see each one before it goes; one that goes *without asking* has no link
  or site name, which a client could fetch with what the agent put in it.
- **Requests for access:** an agent says what it looks for and why; you pick the chats, or refuse. It learns
  only of what you gave.
- **Waiting:** an agent may wait up to 45 seconds a call for new messages in the chats it may read.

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
- **Limits.** Requests to Telemost of all plugins and agents together are limited (the limit is on the
  *Plugins* page), as are runs, links and messages. One run of a command or a menu item makes at most 5 of
  them (reads of files included), one of a message or a button in the plugin's own chat or of a wake-up at most
  12, one call of an agent's tool at most 14. One search covers at most 10 chats and makes at most 6 requests:
  chats past them come back in `failed`. A grant gives at most 1000 different messages (one read again is not
  counted again); one given for good gets them anew every 8 hours. A plugin runs by itself at most 12 times an hour. A plugin learns when each chat it reads had
  its newest message, so it reads again only those that changed.
- **Cut.** A plugin gets at most 20 000 characters of a message's text, 2000 of a quote or a forwarded message,
  and 10 forwarded messages; a message cut so has `cut` set.
- **Log.** The *Plugins* page shows what plugins did: when, which plugin, which chat, the outcome. Never the text
  of a message or a file.

Sign-out removes the plugins' storage, own chats, times, log and access; the plugins stay installed.

## Writing a plugin

Start from [`examples/plugins/hello`](../examples/plugins/hello); for tools, prompts, chat access and
messages see [mostik-plugin-mcp](https://github.com/mostik-dev/mostik-plugin-mcp).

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
# Once; the second line of minisign.pub goes into the manifest: publisher: Some("RW…".into()).
# With a minisign that writes minisign2.pub instead: `minisign -G -E`, for a key of the kind Mostik reads.
minisign -G
minisign -Sm target/wasm32-unknown-unknown/release/<crate>.wasm   # writes <crate>.wasm.minisig
```

Ship the `.wasm` with its `.wasm.minisig`. To get into the catalog, see
[mostik-catalog](https://github.com/mostik-dev/mostik-catalog#readme).

A module written without the `guest` helpers must import only `mostik.host_call` and `mostik.host_take`, export
`memory`, `mostik_api_version`, `mostik_alloc` and `mostik_call`, and be at most 16 MB; see [`abi`](../crates/mostik-plugin-api/src/lib.rs).
