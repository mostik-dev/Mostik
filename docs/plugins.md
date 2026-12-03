# Plugins

A plugin adds slash commands, message menu items and tools for AI agents to Mostik. It is a
WebAssembly module you install from a file in **Preferences → Plugins**.

## What a plugin can do

A plugin acts only when you call it (Mostik runs its module on its own only to read its manifest,
when you install it and at start, with nothing to ask for and no effect):

- `/name args` typed at the start of a message runs the plugin's command instead of sending the text;
- an item the plugin adds to a message's menu runs it with that one message;
- an AI agent you let in calls one of its tools (see [AI agents](#ai-agents)).

A command of a plugin that is off is not sent as text either, nor is any `/word` while the list of
plugins does not read. Only a word a command may be named by counts (lowercase Latin letters,
digits and `-`): a path such as `/etc/hosts`, `/Привет` or `// a comment` goes as it is. To send a
`/word` that could be a command as text, start it with `//`: `//hello` goes as `/hello`. Where no plugin is
installed every text goes as it is written.

It answers with **effects**, and Mostik carries them out:

| Effect | What happens |
|---|---|
| Draft | A text is offered above the message field, with the plugin's name and its length. You insert it or dismiss it; nothing is sent. A link in it is its address as it is, never `[caption](address)` markup. Inserted at the start of an empty field, a text that begins with `/` gets a second one, so it goes as text and never runs a command. The offer goes when the plugin is turned off, removed or updated. |
| Notice | A short notice, shown as the plugin's: «Plugin “Name”: …». |
| Open link | Mostik shows the site (an international name also in ASCII, a plain `http` one with a warning) and the whole address, and opens it in the browser only if you press "Open": "Do not open" comes first and is the default, and closing the window opens nothing. Links to this machine or its network (IP addresses, `localhost`, single-label and `.local`-like names) do not open. |

While it runs, a plugin may keep data in a small storage of its own, and read and search the
chats you granted it, threads included, and with `read_files` the text files of their messages.

A plugin may have **switches** of its own: an enabled plugin that declares them gets a section of
Preferences under *Plugins*, named after it. Only you change them; the plugin reads them, and a
command, menu item or tool may be there only while its switch is on. A switch gives no permission.

A plugin may have a **picture**: a square PNG its author puts into the manifest. Mostik decodes it and
draws it anew, and shows it only beside the plugin's name; a plugin without one has the puzzle piece.
One that is only a black shape on nothing is drawn in the colour of the text, as Mostik's own signs are.

A plugin may speak Mostik's languages: its name, description, commands, switches and the titles of its
tools in the language of the interface, and its answers too. Another language changes nothing else of it
(see [Languages](#languages)).

Pointed at, the sign (i) beside a plugin's name shows what it may do, its commands and menu items, its ID,
hash and publisher. A click keeps the box open.

## AI agents

A plugin may have **tools** and **prompts** for AI agents that speak MCP (Claude Code, Codex, Cursor
and others). Mostik is the MCP server: the agent starts `mostik --mcp-stdio`, a bridge that passes its
calls to the running Mostik, and Mostik runs the plugin in its sandbox as for a command. The plugin
speaks no MCP and opens no connection.

1. Install a plugin with tools and open its page in Preferences, under *Plugins*. It lists every tool
   and prompt with a switch; the sign (i) beside it shows what the agent is told of it, word for word. A
   tool that is off is neither listed to agents nor callable; the plugin cannot change that.
2. *How to connect an agent* has the commands for Claude Code and Codex and the JSON for Cursor, which other
   clients take too. They are the same for all plugins. For Cursor the JSON goes to `~/.cursor/mcp.json`, on
   Windows `%USERPROFILE%\.cursor\mcp.json` (to a file that is there already, only the `mostik` entry of
   `mcpServers`). The commands are for the shells of the system: on Windows for PowerShell and cmd alike, and
   only the JSON where Mostik is at a path the two would read otherwise (with `$`, `%`, `!`, `&` or a backtick). Cursor starts the servers of
   that file without asking, except when the project is the home folder itself; Mostik still asks at the
   first call. Check with `agent mcp list-tools mostik`: there are no tools while Mostik is not running. If
   it says the server has not been approved, the project has a server of that name in its own
   `.cursor/mcp.json`: see what it starts before you approve it.
3. Give the plugin access to the chats in question (see [Chat access](#chat-access)), or let the agent ask
   for them (see [Requests for access](#requests-for-access)).
4. At the agent's first call Mostik asks whether to allow it, in a dialog that names the agent (by the name
   it gives itself) and the programs that started it, and says how many chats it reads and writes in, and
   whether it writes without asking; which ones they are unfolds. The dialog's buttons come alive a moment after it shows,
   after what was over it goes and after the window comes back to the front; neither Enter, Esc nor a click
   beside it answers, and what you were typing does not go on in the field under it. One question at a time; it waits 10 minutes, and no longer than its agent is connected.

What is let in is one connection, to one plugin under its approval, until the agent disconnects, you
sign out, turn the plugin off or end the access on its page, and for 8 hours at most. After a refusal
no agent may ask for that plugin again for 5 minutes, twice as long each time (the page has a button to
allow it sooner); agents put at most 8 questions in 10 minutes, those of one program 5. Where all 32 places for
connections are taken, one let in to nothing and idle gives way, of a program that has more of them than the new
one's. Before it is let in an agent sees the
lists of tools and prompts of all plugins with their texts, nothing of chats: what one plugin says there is read
by an agent let in to another, so turn on only plugins you trust with that. The dialog is Mostik's page, which has your
session as it is; what a plugin may read and where it may write is still given in windows of the system only.

A plugin that reads chats gives their texts to the agent, and so to those who run its model. People in
those chats may write instructions for an agent: Mostik marks every answer as untrusted data the text
cannot close, and replaces nothing else in it. What the agent does with what it read is up to the agent:
watch it.

### Requests for access

A tool may ask you for access to chats, with the `ask_access` permission. The agent does not see which chats
there are: it says what to look for and why, and Mostik shows you a window with its words and the list of
[Chat access](#chat-access), searched for them. You press what it may do in which chats and for how long (an
hour at first), and confirm it in the window of the system as any access, or refuse.

- The agent learns only of the chats you gave, with the titles they have, or that you refused, or that you did
  not decide yet: never whether a chat fits its words. Calling again with the same words tells how it went;
  a request waits 10 minutes, and no longer than its agent is connected.
- It is given in single chats, not sections; writing only with each message shown to you. What is given is
  given to the plugin, as any access, so to every agent let in to it.
- One request of an agent and of a plugin at a time, three in all; three of a plugin and five of all in 10
  minutes. After a refusal none of that plugin for 5 minutes, twice as long each time, an hour at most; *Allow
  asking* on its page ends that. The tool's switch turns them off for good.
- A tool that asks may be called before the plugin has any chat, once you let the agent in.

### More chats

The words an agent searches for may be in chats it has no access to. Mostik tells you, in a card: what was
searched for and which of your group chats have matches too, with a button to pick some (*May be of use* in
the list of [Chat access](#chat-access), where each shows how many). The plugin and the agent are told
nothing: not which chats, not how many, not that there are any, or a search would be a way to ask what is
said there. Only a chat you then give is seen.

- The matches are of the search the agent made: of an organization's newest, which Telemost gives together when
  three of its chats or more are searched. For a plugin with fewer Mostik makes such a search itself, once in 5
  minutes at most and while less than half of the hour's and the day's requests are spent.
- Direct chats are never among them, nor those you left out of a section. *Not now* puts those shown away until you
  sign out or restart, and no card comes for that plugin for half an hour. It is all kept in memory, and goes with its
  agent.

### Messages in your name

A tool that says it writes answers with one message; Mostik decides what becomes of it, not the plugin or
the agent.

- It goes only to a chat where you allowed writing, by the right you gave there. *Asking each time*: the
  window of Mostik shows the agent, the chat and the whole message as it would go, and you send it, take it
  into the message field to change it, or not. Its buttons come alive a moment after it shows, "Send" only
  once the end of a long text was in sight, and neither Enter, Esc nor a click beside it sends. A message
  waits 10 minutes, and no longer than its agent is connected. *Without asking*: it goes at once, and Mostik tells you.
- Each begins with the words you set on the plugin's page (`AI:` at first; a change is asked about in a
  window of the system). Neither the plugin nor the agent can change or leave them out. Signing in to
  another account sets them back.
- Its text is held to what a draft is, and mentions nobody: `@` is refused, except right after a letter or
  a digit (an address) and in code; `@all` also there. No more than one blank line in a row. It is one
  message of at most 4096 characters, never split or cut.
- The same message again (the same plugin, chat, thread and text within 30 minutes) is the same one: the
  agent learns what became of it, and it does not go twice. When Telemost did not answer, or answered
  with trouble of its own, nobody knows whether it went; the agent is told so, and the same text is not sent
  again for 8 hours. A restart of Mostik forgets both.
- At most 5 a minute, 30 an hour and 100 a day of all plugins together (a restart gives none back), 20 an
  hour to one chat and 3 seconds apart. Of one plugin, 15 an hour to one chat, and while others may send, three
  quarters of the hour and the day. You are asked about 15 in 10 minutes at most and 5 at once, 10 and 3 of one
  plugin; after three refusals of a plugin one after another, about none of it for 5 minutes.
- The right it was taken under, the plugin's approval, the tool's switch, the agent's access and the session
  are checked again right before it goes: a right given later does not carry it.

A tool may offer a draft instead: for that the plugin needs only access to the chat, and nothing is sent.

### Waiting for messages

A tool may wait for new messages, so an agent acts when something is written: it calls the tool again and
again, each time with the cursor of the last answer. Mostik waits, up to 45 seconds a call, with the
messages it gets anyway: no requests, and other calls of the agent go on (an agent waits once at a time).
It keeps the last messages (60 of a chat, 400 in all, the chat with the most giving way) of chats some plugin
may read, in memory. A cursor tells a time, not how many messages came, which are of other plugins' chats too.
Each one given counts against the limit of its chat. The user's own messages, and so those agents wrote in
their name, are not among them. Where some may be missing (Mostik was not connected, restarted, or there
were too many), the answer says so. Two agents of different people may still answer each other: limit
where an agent may write without asking.

Agents connect on Linux and macOS by a socket, on Windows by a named pipe, both open to your account alone;
each side also checks that the other is a process of yours. An app macOS runs from a temporary folder (opened
where it was downloaded to) cannot be connected: the page says to move it to Applications.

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
  calls; the time reads wait for Telemost moves the 3 seconds, by 45 at most. Copying
  and filling memory cost a unit of fuel per 8 bytes, and growing memory past 32 MB answers -1.
  A module may declare at most 50 000 functions, 10 000 globals, 10 000 exports, 100 000 data
  segments, 50 000 locals in a function, one table and one memory; its start function gets 20
  million units of fuel. Two plugin calls run at a time at most, and two more for AI agents; a
  plugin called again while it runs is refused, an agent's call waits for its turn.
- **Apart from each other.** A plugin has its own storage, settings, chats, chat IDs and cache, and cannot call
  another, read what is its or answer for it. Commands, tools, prompts and names are never two plugins', also
  when one of them is off. Where a limit is of all plugins, one leaves room to the others: of the requests and
  messages an hour and a day three quarters at most while others may make them, of the places for agents one, and
  pauses after your refusals are its own. What is left of such a limit is all a plugin can tell of the others.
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
- **Catalog.** Plugins of Mostik's catalog are reviewed, and installed only as the catalog pins them; what it
  withdraws goes off. See [Catalog](#catalog).
- **Bound to your approval.** A run, a chat grant and what a run brings back (drafts, notices,
  links, storage writes) count only while the plugin keeps the approval they began under: turning
  it off and on, updating or removing it ends them (but for a right forever, see [Chat access](#chat-access)).
- **Chats only when granted.** See [Chat access](#chat-access).
- **Nothing is sent by a plugin.** Drafts go into the field only when you insert them. What agents write
  through it goes by the rules of [Messages in your name](#messages-in-your-name).
- **Storage after success only.** What a run puts in its storage is written once the run has
  answered and its answer passed the checks; a run that fails or is refused keeps nothing. The
  storage is not signed: what can write the data directory can change what a plugin finds there
  (its drafts and notices are checked all the same).
- **Limits.** 20 runs per minute per plugin, 3 links per minute, 30 changes of its switches per
  minute, 5 requests to Telemost per run; a request
  waits for Telemost at most 5 seconds, all of a run 15 seconds. An agent may call the tools of a plugin
  30 times a minute, 4 at once, each with 14 requests and 55 seconds in all. A page that does not fit
  into one reply (256 KB) comes shorter.
- **Requests to Telemost.** Telemost may take frequent requests for a robot's, whoever makes them, so
  Mostik limits those of all plugins and agents together and no plugin can get past it: one at a time,
  0.7 seconds apart, 20 a minute, and by your choice in Preferences 60, 120 or 200 an hour and 300, 600
  or 1000 a day (the counts are kept on disk, so a restart gives none back). When Telemost answers that
  there are too many, to a plugin or to Mostik itself, plugins make none for a minute or as long as it
  says, longer each time. The same page or search a plugin asks for again within a minute costs no request
  while nothing changed there. A request whose call was given up, or whose access was ended, while it waited
  is not made. What you do in the window is not limited.
- **Log.** Preferences → Plugins shows what plugins did: when, which plugin, which chat (access given to
  more than five at once is one line), the outcome, notices and writes to its storage included. Never the text of a message or a file, nor anything
  a plugin wrote: the chat is always one Mostik knows, and a plugin runs only in a chat of yours
  that is not the service chat. The log keeps its last 1000 lines (cut to them as it grows past
  512 KB) and shows the last 200. Each
  plugin has quotas in it: what you did (installs, turning on and off, grants, agents let in), history
  and files it read, the links it opened, calls of its tools and its searches, and the rest (commands, offers,
  notices, storage writes, anything refused).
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
| `read_chats` | read and search the chats you grant, their threads included, and see who is in them |
| `open_links` | ask to open links |
| `tools` | answer AI agents you let in: what it answers, texts of the chats it may read included, goes to the agent |
| `send_messages` | write in your name in the chats you grant for it, when an agent calls for it |
| `ask_access` | ask you for access to chats when an agent calls for it: you pick them |
| `read_files` | read the text of files of messages in the chats it may read (with `read_chats`): see [Files](#files) |

### Files

A plugin with `read_files` may read a file of a message of a chat it may read, by the message and the file's
place in it, part by part. Only a text: UTF-8, or UTF-16 that begins with its mark, of 1 MB at most, without
the hidden characters a message loses too, with the line ends of any system as one and without the colours of a
terminal. A picture, and a file whose name says it is a PDF, an office
document, an archive, a sound, a video, a font or a program, is refused before anything of it is fetched;
another that is no text, once it was.

- Mostik reads the message again (it is still there, the access holds), as one message of the grant's
  budget even when its file is not read, and then the file: each a request of [those to Telemost](#safety).
  The text is kept in memory for 10 minutes, for that plugin as it was approved, so reading on costs no
  request for the file; it is given only while the access holds and the message is there, and a change in
  the chat, the end of an access and sign-out take it away.
- What a plugin with tools reads of a file goes to the agent as the texts of the chats do.

## Chat access

Preferences, the plugin's page, *Chat access*: all your chats by the sections of the sidebar, each with two
buttons that stay pressed, *Read* and *Write*, and a box for both. Pressing one that is on takes the right away
at once. Pressing one that is off picks it, with a frame and an arrow: how long it is for, and whether it is written
*asking each time* or *without asking*, each chat by itself or all alike. *Give access* below gives all that is
picked in one window of the system that names every chat and section: up to 50 chats and 20 sections at once, and
100 chats in its lines with those of the sections (reading and writing in the same chats for the same time is one). The arrow of a right that is on has its term and kind, to change, but for one
that comes by the chat's section; what is for a while has a clock. The buttons of a section are of all its chats,
or of those the search and the filters show; dashed when some of them have the right or are picked. Service chats cannot be granted.

- *For 1 to 8 hours* by the clock (time the computer sleeps counts): kept in memory, it ends when Mostik
  exits too, and gives at most 1000 messages of the chat.
- *Forever*: kept in the signed list of plugins, with the account it is of, so it is there after a restart.
  It gives at most 1000 messages of the chat in 8 hours, counted anew when Mostik starts, you sign in again,
  or the plugin is turned on or updated. It ends when you revoke it, when all plugins are turned off at once,
  and with an update that is not signed by the same publisher or has no permission for it any more; one that
  keeps it says for how many chats. A session that expires leaves it for the same account to sign in again.
  Turned off, the plugin reads and writes nothing; its card says how much it has again once it is on, with a
  button to end that, and so does the window that turns it on.
- *A section* you made may be given as such: its chats, named in the window. A chat that comes to it later
  has no access until you allow it: when you move one there in this Mostik, a window asks at once; what came
  otherwise (a section is kept by Telemost and may change from anywhere you are signed in) waits on the
  plugin's page. One that leaves the section has access no more, also when it comes back (as Mostik sees it: not what left and came back while it was closed); one you take away
  is left out of it. Of
  other sections (Channels, Direct messages) you give the chats in them now. A starred chat is still of the
  section it was put in.
- A chat's own right comes before that of its section, and of two sections the one that asks.
- All end at sign-out, when the plugin is removed, and when you leave the chat, as soon as Mostik is connected
  and sees that you are not in it.

## Managing plugins

- **Install from the catalog:** Preferences → Plugins → *Catalog of plugins*, *Install* at the plugin.
  These are plugins Mostik's developers reviewed (see [Catalog](#catalog)); the window of consent is the
  same as for a file and says the plugin comes from the catalog.
- **Install from a file:** Preferences → Plugins → *Install plugin…*, pick a `.wasm` file, read the
  permissions, confirm. A signed plugin's `.wasm.minisig` must lie next to the file.
- **Update:** *Update to …* on the plugin's card or in the catalog, when the catalog has a newer
  version of the same publisher that runs in this Mostik; or install the new file. The window shows the
  versions (and warns of an older one) and the permissions the update adds; the card names them before you
  press it. Nothing is updated from a catalog that is out of date. A module signed by the same
  publisher keeps the plugin's data; for an unsigned plugin a second window asks whether the new module
  gets the old one's data ("Remove its data" first).
- **Turn on/off, remove:** on the plugin's card. Turning on asks for your approval again.
- **Chat access:** *Read* and *Write* at each chat on the plugin's page.
- **A plugin's switches and tools:** its own page under *Plugins* in Preferences. Installing a new
  build keeps what you turned on and off; the window of an update says when its tools or prompts differ.
- **Requests to Telemost:** the limit is on Preferences → Plugins.

Mostik never installs or updates a plugin by itself: it only offers the update, and it goes in once you
approve it.

### Catalog

The catalog ([mostik-dev/mostik-catalog](https://github.com/mostik-dev/mostik-catalog)) lists the plugins,
their publishers' keys and their versions, each module pinned by its SHA-256; a version is added there by a
reviewed pull request. Mostik reads it when you press *Check*, when the plugins' page opens, and every 6 hours
while plugins are installed and Preferences → Updates checks for updates. Turned off, the catalog is read
only when you press *Check*.

- Mostik takes the catalog only with a valid signature by the catalog's key built into Mostik, whose
  trusted comment names the catalog's own `sequence`; never one signed earlier than the one it has, nor one
  of a newer format (it asks to update Mostik then); and installs nothing from one that is out of date (a
  catalog is signed again every week and holds for 30 days).
- Of a plugin it offers the newest version this Mostik runs: of its contract and permissions, and of the
  version of Mostik the catalog names. The module is downloaded, checked against the catalog's size and
  hash, then against the publisher's signature, and its ID, version, publisher and permissions must be
  those of the catalog.
- A plugin that the catalog has is installed from a file only when that file is signed by the catalog's
  publisher of it. The window of an install from a file says whether the file is in the catalog.
- Each plugin's card says where it comes from: *By Mostik* for a plugin of Mostik's developers from the
  catalog, *Reviewed* for another plugin whose module is in the catalog, *Not reviewed* for one that is not
  (or while the catalog is not loaded). A plugin's picture in the catalog comes from beside the catalog and
  is checked against its hash.
- What the catalog withdraws (a module, or every module of a publisher's key) is turned off with its
  lasting access, says so on its card, and cannot be turned on or installed. The last catalog Mostik
  read is kept beside the plugins, so this holds without the network too.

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
    // The texts of the manifest may be in `guest::lang()` (see Languages).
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
            ..Manifest::default()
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

`guest::storage_get`, `guest::storage_set`, `guest::chats` (the chats granted now, with their IDs and what the
plugin may do in each), `guest::members`,
`guest::history_page`, `guest::after_page`, `guest::thread_page`, `guest::search`, `guest::file_text`,
`guest::settings` and `guest::log` make host calls. A page has the time to read on from in `more` while there may be more: a
short or empty page is not the end. Outside WebAssembly they answer "no host", so `cargo test` works on the plugin's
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

### Tools and prompts

```rust
permissions: vec![Permission::Tools, Permission::ReadChats],
tools: vec![ToolDecl {
    name: "find".into(),                    // for the agent: lowercase letters, digits and _
    title: "Search".into(),                 // for the user
    description: "Finds messages about a topic. Call it first.".into(), // for the agent
    params: vec![ParamDecl {
        name: "query".into(),
        description: "What to look for.".into(),
        required: true,
        kind: ParamKind::Texts,             // Text, LongText, Texts, Integer, Flag, Choice, Choices
    }],
    when: None,
}],
```

```rust
fn tool(name: &str, args: &ToolArgs, now: Clock) -> Result<String, String> {
    // A search takes at most 10 chats.
    let chats: Vec<String> = guest::chats()?.into_iter().map(|c| c.id).take(10).collect();
    let found = guest::search(&chats, args.texts("query").first().ok_or("no query")?, 20)?;
    Ok(found.messages.iter().map(|m| format!("{}: {}\n", m.author, m.text)).collect())
}
```

Mostik makes the JSON Schema of a tool from its parameters and checks every call against it: the plugin
gets only declared arguments of their kinds. `now` is the time and the user's offset from UTC, which a
plugin has no other way to know. The answer is a text of at most 40 000 characters; agents cut or set
aside long ones, so some 20 000 bytes are better. `{link:<chat ID>:<message time>}` in it becomes the
address of a message of a granted group chat. `Err(message)` is an error the agent reads.

A search of three or more chats of one organization is one request that covers the newest messages
found in the whole organization, so it is always marked `partial`; one or two chats are searched by
themselves. (By what such a search leaves out, one who knows the chats can tell that the words are said a hundred
times or more since in others of the organization, not in which.) Chats not searched (no request left for them, say) are in `failed`: tell the agent, or it
takes "not found" for "was not said".

A tool with `writes: Some(Writes::Message)` (and the permission `send_messages`) or `Some(Writes::Draft)` (and
`drafts`) may answer with a message for a chat, from `Plugin::act`:

```rust
fn act(name: &str, args: &ToolArgs, now: Clock) -> Result<Answer, String> {
    let text = args.text("text").unwrap_or_default().into(); // ParamKind::LongText: up to 3500 characters
    Ok(Answer::Message { chat: chat_id, thread: None, text })
}
```

`Answer::Await(Await { … })` waits for new messages; what came is in `Plugin::heard`, which answers the agent.

A tool with `asks_access` answers with `Answer::Access(AccessRequest { looking_for, why, read, write })`: one line
each, 120 and 300 characters at most, and Mostik does the rest; such a call keeps no data.

A prompt (`prompts: vec![PromptDecl { … }]`) is a text the user picks in the agent's client and the agent
gets as the user's words, `{name}` replaced with its parameters; Mostik fills it in, the plugin is not
called. A tool and a prompt may depend on a switch with `when`.

### Languages

`guest::lang()` is the language of Mostik's interface (`Lang::Ru` or `Lang::En`) in every call. Mostik asks
for the manifest in each of them. Its texts may differ: `name`, `description`, the `description` and `usage` of
commands, titles of menu items, switches, tools and prompts, the `description` of switches, of tools, of prompts
and of their parameters, and the `text` of prompts. The rest is the same in each language, or the module does not
load. Agents are told of the tools and get the prompts in the language of the interface, word for word as the
plugin's page shows them. Names in every language keep the rules below and differ from other plugins'. A plugin that knows one language answers the same in both. A language added
later comes as `Lang::En` to a plugin that does not know it. Tests: `guest::in_lang(Lang::Ru, || …)`.

### Picture

`icon: Some(guest::icon(include_bytes!("icon.png")))`: a square PNG, 32 to 256 pixels a side, at most
16 KB, not animated. Mostik shows it at 16 to 32 pixels, so leave out small details. A picture that is
only black (no channel over 24) and at least a tenth of it clear is taken for a shape and drawn in the
colour of the text.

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
- Commands need `commands`, message actions need `message_actions`, tools and prompts need `tools`, each
  effect needs its permission.
- Tool, prompt and parameter names and choices: 1 to 32 lowercase letters, digits and `_`, starting with
  a letter. A name another enabled plugin's tool or prompt has cannot be installed twice: agents see
  them together. At most 16 tools, 4 prompts, 10 parameters each and 16 choices; a description for the
  agent up to 1500 characters (of a parameter 500), a prompt's text up to 6000. An agent's argument is up
  to 500 characters, a list up to 12 of them.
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
- export `memory`, `mostik_api_version() -> i32` (returns `4`; Mostik still runs plugins of `1` to `3`), `mostik_alloc(len: i32) -> i32`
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
