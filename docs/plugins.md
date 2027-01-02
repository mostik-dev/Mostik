# Plugins

A plugin adds slash commands, message menu items, looks of messages, chat backdrops and tools for AI agents to Mostik. It is a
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

It runs when you call it: `/name args` at the start of a message, an item of a message's menu, a button of its message
in its own chat (or a message you write there), or a tool an AI agent you let in calls. To send a `/word` that is a
plugin's command as text, start it with `//`; any other `//text` goes as written. One with `wake` also runs at times it
picks, while Mostik is open; one whose look or backdrop you turned on is also asked for that as its settings, the theme
or the language change, and for a backdrop when it said to. It answers with effects that Mostik carries out: a draft
above the message field (you insert it or not), a short notice, a link that opens only after you press *Open*, a message
in its own chat, the next time to run.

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
| `looks` | draw the messages of chats: you turn it on, and the plugin gets only the colours of the theme, the language of Mostik and its own settings for it |
| `backdrop` | draw a backdrop behind the messages: you turn it on, and the plugin gets only the time, the colours of the theme, the language of Mostik, whether the system asks for less motion and its own settings for it |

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

## Looks of messages

A plugin with `looks` draws the messages of chats and threads: where each part of a message is, the sizes, the colours,
the grounds under them. Turn it on in the plugin's own section of Preferences, *Look of messages*. One look is on at a time:
turned on in the section of another plugin it takes the place of the one on, and the section says whose look is on now.
With the plugin off, removed or withdrawn, or in safe mode, Mostik's own look is back.

The plugin computes the look, Mostik draws the messages by it. Mostik asks for it as you turn the look on and as you change
one of the plugin's settings, the theme or the language. It does not tell of any message: it names every kind of message there can be,
and the plugin answers how each is drawn. So nothing of the plugin runs as messages come or are scrolled:

```rust
use mostik_plugin_api::look::{At, Cell, Column, Ink, Item, Kind, Line, Look, Message, Panel, Part, Row};
use mostik_plugin_api::scene::Theme;

fn look(theme: &Theme, kinds: &[Kind]) -> Result<Look, String> {
    let small = Ink::Of(theme.inks.muted);
    let mut look = Look::new(kinds, |kind| {
        // Room at the sides, the ground's own room, and between them what is written.
        let mut m = Message::new([Column::Px(16), Column::Px(12), Column::Rest(0), Column::Px(12), Column::Px(16)]);
        m.space = [3, 3];
        m.row(Row::Px(6));
        let head = m.row(Row::Fit);
        m.lines.push(Line {
            items: vec![Item::Name { ink: Ink::Author }, Item::Time { ink: small, hover: false }],
            at: At::Cell(Cell::at(2, head)),
            gap: 8,
            ..Line::default()
        });
        m.stack(&Part::ALL, [2, 3], 2);
        let end = m.row(Row::Px(6)) + 1;
        m.panels.push(Panel {
            cell: Cell::of([1, 4], [0, end]),
            fill: Some(if kind.own { theme.accent } else { theme.surface }.into()),
            round: [10; 4],
            ..Panel::default()
        });
        m
    });
    look.group = 0;
    look.names = vec![theme.inks.link];
    Ok(look)
}
```

A kind ([`look.rs`](../crates/mostik-plugin-api/src/look.rs)) says whose the message is (`own`, a `bot`'s), whether the chat
is with one person (`direct`), whether it is the `first` or the `last` of its group, whether there are words in it, pictures
alone or neither (`content`), and, of your own, whether somebody has `read` it: not known for some of them, and one check
says no more than that it was sent. The theme is the one a backdrop gets, below.
A look has:

- **`group`**: messages of one author in a row are a group while less than so many minutes are between two of them, up to a
  day; 0 for each on its own.
- **`messages`** and **`of`**: the ways a message is drawn, and which of them each kind is drawn by. `Look::new` makes both.
  A message is a grid as wide as the chat:
    - `columns`, 1 to 12: so many pixels (`Px`), as wide as what is in it up to so many (`UpTo`), or what the others leave
      (`Rest`) but so many pixels at the least, which in a narrow chat give way to a tenth of it; `rows`, up to 24: pixels or
      as high as what is in it (`Fit`). The place of a part a message has not takes no room;
    - `parts`: every part of what was written, once, each in a cell of its own: the marks (important, pinned), the quote,
      the text, a voice message, messages sent on, files, reactions, the line of the thread;
    - `lines`, up to 4: the name, the time and the mark by your own message, in a cell, before the text on its first line
      (`Lead`, as in a log) or at the end of its last one (`Tail`), with letters of 10 to 18 pixels. A time may be seen only
      under the pointer (`hover`): in a cell beside what was written or below it, where the buttons of the message do not
      come (they are over its top at the right, and at the left over one on the right side);
    - `face`: the author's picture, 24 to 40 pixels, with any corners;
    - `panels`, up to 4, under the parts: a `fill`, a `line` around it, corners, or one of the `shapes`, which lies on
      the chat and not over another panel; one of them may have a `shadow`, and a look has up to 4 different ones. The
      fill is one colour, or a gradient of two to four over all of the panel: `Ground::new([theme.accent, deeper], 180)`
      goes from the top down.
- **`shapes`**, up to 8, for tails and clouds: SVG path data in a picture of `size` (16 to 256 pixels), the commands
  `M L H V C S Q T A Z` and numbers, at most 4 KiB. Under a panel the picture is cut in nine by `slice`, as CSS
  `border-image` does: the corners keep their size, the sides and the middle take the panel's, stretched or repeated.
- **`names`**, up to 16: the colours of names, of which each author has one, the same in every chat.
- **`albums`**: how two to ten pictures of a message stand: a grid, and the cell of each in it. `Album::flow` puts them one
  after another by how many columns and rows each takes. None of them is under 48 pixels, or 24 in the narrowest chat with
  what the look has beside it, nor longer than two and a half times its other side, and all of them are up to twice as high as wide.
- **`text`**: what is written in letters all as wide, or 90 to 120 percent of Mostik's size.

`Look::problem()` is Mostik's own check: call it in the tests of your plugin. Bubbles with tails and a log, whole:
[`samples.rs`](../crates/mostik-plugin-api/src/look/samples.rs).

What is drawn is the plugin's. Mostik keeps what it must not lose, and refuses a look by which that would be so:

- **Nothing is hidden.** Every part and the time have a place, no two of them in one, with room for what is written: a
  column of up to 320 pixels or more, or the rest of the chat, and as much for a name. What is beside it, its own `pad`
  at the sides included, takes 128 pixels at the most: a chat may be 240 wide. That a message was edited, failed or is
  on its way Mostik shows itself.
- **You see who wrote it.** In chats of several people each group of others' messages begins with the name, and a bot's
  in any chat, with its mark. The name comes before what was written, and it and the mark are nearer to that than to the
  next message, whatever is between: else they would be taken for its. One with no name that goes on a group is on the
  side the group begins on, or in the same columns. Your own and others' may go without names only where all yours are
  on the right and all others' on the left, with some room on the other side, and a long one of yours begins farther
  from the left edge than theirs or their pictures do, by 32 pixels, or 8 in the narrowest chat (their pictures count
  where yours have none): a colour or a picture does not tell them apart.
- **A mark tells the truth.** Two checks can only be by a message that Telemost says somebody has read. The chat does not
  move as others read it: by that a look may change colours and the mark only. With *Show read receipts* off there is no
  mark at all.
- **Text reads on it.** A colour on which something written does not read at 4.5:1, or as well as on the theme's own ground
  where that is less, is moved toward that ground, and it stands out of the ground by 2:1 at the most; a name, a time or a
  mark that does not read is moved toward the strong text of the theme. The same goes for all there is between the colours of
  a gradient: where it does not read there, only the first is drawn. A shape stands out of the chat or its backdrop by 1.4:1
  at the most, too faint to be read as a mark or a word, and so does a box of the same colour: a block that is a box in the
  middle of a group and a shape at its end is of one. A shadow is as deep as all reads in it, for it falls on the message
  above too. `Theme::nearest`, `Theme::nearest_ground`, `Theme::nearest_shape`, `Theme::shade` and `Theme::ink` give what
  Mostik would draw.
- **No styles.** A look is numbers, colours and outlines: no CSS, fonts, pictures, texts, addresses or animations. Mostik
  makes each style of what it has checked.
- **It gets nothing else.** For this call the plugin has the kinds, the language (for the text of an error), the colours of
  the theme and its own settings, whatever else it may do in others: it reads no chats and no storage, and learns nothing
  of the messages you have.

A message you edit takes Mostik's own row while you do; a plugin's own chat, calls and notes about a chat always look as
Mostik has them. When a plugin fails to answer, Mostik says why in its section, keeps the look before and asks it three
times more, in 2, 10 and 60 seconds; when it fails then too, Mostik's own look is back till a setting or the theme changes.

## Chat backdrops

A plugin with `backdrop` draws what is behind the messages of chats and threads: a ground, figures over it, and how each
of them moves. Turn it on in the plugin's own section of Preferences, *Chat backdrop*. One backdrop is on at a time, and it
goes with any look of messages.

The plugin computes the backdrop, Mostik plays it. Mostik asks the plugin for a scene as you turn the backdrop on, as you
change one of the plugin's settings, the theme or the language, and when the plugin said to ask again; nothing of the plugin
runs as the scene moves:

```rust
use mostik_plugin_api::Clock;
use mostik_plugin_api::look::paint::{Color, Ground};
use mostik_plugin_api::scene::{Backdrop, Scene, Theme};

fn backdrop(now: Clock, theme: &Theme, _calm: bool) -> Result<Backdrop, String> {
    let now = now.local();
    let night = !(6..22).contains(&now.hour);
    let tint = if night { Color::rgb(0x05070f) } else { Color::rgb(0x8ea3ba) };
    let sky = theme.nearest(theme.main.mix(tint, 0.8));
    let scene = Scene {
        ground: Ground::new([theme.ground, sky], 180),
        ..Scene::default()
    };
    Ok(Backdrop::new(Some(scene)).again(60 - u16::from(now.minute)))
}
```

No scene is the theme's own ground. `again` is in how many minutes to ask again, up to a day. The colours are the plugin's
own: `theme` has the ground of the chat, a block of it, the accent, the colour of the theme itself, the sidebar, all that
is written over the backdrop (`inks`: the `text`, the `strong`, the `muted`, a `link`, `code` and what did not go, `fail`)
and whether it is the dark mode, and `nearest` and `faint` give what Mostik would draw of a colour.
A scene ([`scene.rs`](../crates/mostik-plugin-api/src/scene.rs)) has:

- **`ground`**: one to four colours from one side to the other, at an `angle`.
- **`shapes`**, up to 8: SVG path data of so many pixels, as a look has them.
- **`figures`**, up to 64 in 16 colours, each over those before it: a `picture` in a `color`, with its middle `at` a place
  in percent of the chat:
    - `glow`: a soft light, up to 8 of them in two colours; they come first;
    - `dot`: an oval of up to 8 pixels. While it goes over the chat all the time (by 48 pixels or 20 percent of the chat
      before it turns back, at 6 pixels or 2.5 percent a second or more on the average, and by one of its moves only) it is
      as bright as its colour; one that stays is as faint as a shape, for it may stay under a letter. Those that go are not
      many: one after another they would make a row no longer than they go;
    - `shape`: a shape of the scene in its own size;
    - `tile`: a shape repeated all over the chat, which goes by up to 256 pixels in all.
- **`motions`**, up to 16: 2 to 12 `frames` from 0 to 100, each with how far the figure is from its place (`x`, `y` in
  pixels, `right`, `down` in percent of the chat), its `opacity`, `scale` and `turn`. A figure goes by up to 3 of them at
  once, each in its own time: `secs`, `from` which part of it, there and `back`, `soft`ly. Only the last of them may turn it
  or change its size.
- **`still`**: it stands where it is, the dots faint: for a switch of your plugin's. The same scene with it off goes on from
  there, and so does one in which only the colours are others.

What is drawn is the plugin's. Mostik only sees to it that the messages over it stay to be read and no part of it flashes:

- **Text reads on it.** A ground or a light on which something written does not read at 4.5:1, or as well as on the theme's
  own ground where that is less, is moved toward that ground, and a shape or a tile stands out of what is under it by 1.4:1
  at the most. What cannot be made so is left out. Dots that go are not held to it: many of them may be seen as a figure.
- **What is large changes slowly.** A scene is refused if a light, a shape or a tile gains or loses more than 1.2 of its
  light and size in a second (three times a fifth of it, there and back; on the average between two frames), if a light
  or a shape goes by more than 120 pixels or 12 percent of the chat in a second or turns by more than 90 degrees, or if
  more than three pieces of a tile go past a point. Where all the lights together may change one place by more than 1.2
  in a second, as they come and go, go past it or turn, they are drawn in colours that make no flash: pale ones in the
  light mode, no strong red in the dark one. A large light that takes seconds to come, or to go by its own size, is as
  it asks. What begins again elsewhere has an opacity of 0 there, unless it goes on where it was: a tile one piece
  further, a figure turned round. A dot may go out and come back three times a second. The pattern of a tile is not
  measured: keep it sparse.
- **It is not too much to draw.** Lights, shapes and tiles together cover a chat of 900 by 600 pixels up to three times: a
  tile is one, a light half as wide as the chat and 60 pixels high a twentieth.
- **It gets nothing else.** For this call the plugin has the time, the language (for the text of an error), the colours
  of the theme, whether the system asks for less motion and its own settings, whatever else it may do in others: it
  reads no chats and no storage, and learns nothing of the window.
- **It stops by itself** while the window is minimized or hidden and where the system asks for less motion. A plugin that
  said to be asked again meanwhile is asked as the window is back.

How it looks and what it does while it is seen is the plugin's:

- **Less motion.** Where the system asks for it, `calm` is true: give a scene that is fine standing still, such as a night
  sky without the sparks that would hang in the air. It is asked for anew as that changes.
- **Another window in use.** `Backdrop::new(scene).unfocused(Rest::Still)` makes it stand where it is, its dots faint, while
  the window is seen but not in use, and go on from there; without it, it goes on all the time. The plugin says so once,
  with the scene, and is not told when that happens.

A backdrop that moves keeps the window drawing all the time: on a computer that draws without a graphics card it costs
much of a processor core, so give it a switch. When a plugin fails to answer, Mostik says why in its section, keeps the
scene before and asks it three times more, as with a look; then the ground is the theme's own.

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
