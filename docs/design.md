# Mostik design

Layout and behaviour follow Slack. The metrics were taken from a Slack 4.53 screenshot (Flatpak, KDE Wayland,
display scale 1.2; values converted to CSS pixels) in a test workspace without anyone else's data.
Reference screenshots are kept locally in `docs/design/reference/` and never go into the repository.

Slack's name, logo and icons are not used. The icons are our own in the Lucide style (ISC).
The app icon is `docs/design/app-icon.png` ("Truss · Console"): a white truss bridge whose chords draw the letter "М"
on a `#100F12` tile, 944 px with a 212 px corner radius on a 1024 px canvas. It was made from a Meshy AI render, and
this PNG is now its source. Tauri icons are generated with `cargo tauri icon docs/design/app-icon.png -o app/src-tauri/icons`;
keep only what `tauri.conf.json` lists (`32x32.png`, `128x128.png`, `128x128@2x.png`, `icon.png`, `icon.icns`,
`icon.ico`) and remove the rest: the `android` and `ios` directories, `64x64.png` and the Microsoft Store
logos (`Square*Logo.png`, `StoreLogo.png`). The login screen logo `app/ui/assets/app-icon.png` is a 192 px copy:
`magick docs/design/app-icon.png -resize 192x192 -strip app/ui/assets/app-icon.png`.
The tray icon `app/src-tauri/icons/tray.png` is the white truss alone on transparency, 120 px wide on a 128 px square:
`magick docs/design/app-icon.png -alpha off -colorspace Gray -level 6.3%,100% -alpha copy -fill white -colorize 100
-trim +repage -resize 120x -gravity center -background none -extent 128x128 -strip PNG32:app/src-tauri/icons/tray.png`.
"Preferences → Appearance → Tray icon" chooses between White (the default on Linux) and App icon (the default on
Windows); their previews are `app/ui/assets/tray/*.png`, 56 px. The names do not repeat the colour modes or the themes:
the tray icon follows neither. macOS has no choice: it shows the white icon as a template, which the menu bar colours.

## Layout

| Element | Size |
|---|---|
| Top bar (navigation, search, help) | 40px |
| Rail (workspace, Home, DMs, Activity; "+" and the avatar at the bottom) | 70px |
| Sidebar | 270px |
| Chat header: title row + tabs row | 49px + 37px |
| Sidebar row | 28px, 8px inset from the edges, 6px radius |
| Thread panel | 400px |
| Avatar in the feed | 36px, 8px radius |
| Workspace tile in the rail | 36px, 8px radius |
| Composer | 20px padding; toolbar, field, bottom bar |

The sidebar and the main column sit on a shared card with an 8px radius on top of the
gradient window background.

## Colours (measured from Slack, dark mode)

| Token | Value | Measured at |
|---|---|---|
| Rail, gradient | `#3F1745` → `#290C2A` | top and bottom of the rail |
| Sidebar, gradient | `#28192B` → `#1E1420` | top and bottom of the sidebar |
| Selected sidebar row | `#7C3C85` | the open chat |
| Main background | `#202326` | the feed |
| Chat header | `#25272B` | the title row |
| Composer field | `#272A2D`, border `#37393D` | the composer |
| Send button | `#007A5A` | active send |
| Top bar search | white 20% over the gradient | the search field |
| Workspace tile | `#A9A9AC` | the rail |

The other tokens (badge `#E01E5A`, online `#2BAC76`, mention highlight and so on) are
the `:root` variables in `app/ui/assets/css/base.css`.

The rail and sidebar rows above are Slack's Aubergine; Mostik no longer has that theme.

The colour mode (light, dark) paints the main column, dialogs and menus; a theme paints the frame, rail and sidebar
(`:root[data-theme]` blocks). Preferences → Appearance shows Mostik's own themes first, Dusk (the default) and Moss,
then the classic ones: Twilight (in place of Aubergine), Midnight, Forest, Ocean, Sunset. Dusk is a whole palette:
in dark mode it also sets the message column, links, inline code and accents; light mode keeps its own column.
Text on the chrome takes its colour from `--chrome-ink` (an RGB triple for `rgba()`) and `--chrome-strong` rather
than a fixed white. A theme's swatch in Preferences carries `data-theme` and paints the theme's own sidebar and
selected-row tokens, so it cannot drift from the theme.

## Typography

Lato (OFL), with Noto Sans as the fallback. Message text 15/22px; author name 15px, weight 900;
time 12px in the secondary colour; chat title 18px, 900; workspace name 18px, 900;
rail captions 11px, 700.

Lato is not bundled yet: the font can be placed in `app/ui/assets` (the OFL allows it);
until then Noto Sans is used.

## Behaviour

- Consecutive messages of one author within 5 minutes are grouped without an avatar; the time shows on hover.
- Hovering a message shows the action bar: reaction, reply in thread, forward, "important", more.
- The message menu starts with "Reply" and, when text of the message is selected, "Quote selection"
  and "Copy selection"; a right click on selected text of a message opens this menu instead of the
  system one. A reply puts a bar over its chat's or thread's field (whom it answers, the quote or the
  start of the text, × and Escape cancel it); the sent reply shows the original above its text, and a
  click on it scrolls to the original.
- The day separator is a centred pill that sticks to the top of the feed. A click on it opens
  "Jump to…", as in Slack: today, yesterday, a week or a month back, the very beginning, or a date
  from a calendar (no days after today). The feed goes to the first message from that day on, the day
  at the top. A date before the loaded history opens that part of the history with one page (Telemost's
  `history` with `MaxTimestamp` and `Offset`, as the web client loads messages below a place), which
  loads older pages above and newer ones below as it is scrolled and joins the latest messages when
  it reaches them; until then "Jump to recent messages" floats over it, with the count of new messages,
  and sending a message goes back to the latest ones too.
- Read receipts: every own message carries a tick next to its time in the message itself, as in
  Telegram (one check while sent, two when read), in both message styles. The time also underlines
  on hover and a second later its tip gives the date and time, "Nov 10th at 10:26:52 PM", with
  "(read)" after it (when and by how many is left out). None in "Notes", channels and threads.
  Mostik sends no `ReadMarker`: Telemost counts reads from `SeenMarker`.
- Preferences → Appearance → "Message style" chooses the classic Slack-like rows or the separated
  Telegram-like bubbles. In the separated style a narrow chat (under 900px of the chat column)
  hides avatars in a personal chat and puts own messages on the right; a wide chat shows a
  rounded-square avatar and puts all messages on the left. The time and read tick sit at the
  bottom right of the bubble, the day separator is a filled pill, and the bubble colours follow
  the chosen theme
  (the own bubble takes the theme's accent, darkened for contrast). Consecutive messages by one
  author on the same day form a chain (no time gap limit, unlike Slack's groups), as in Telegram:
  only its first message names the sender, and only its last message carries the sender's avatar
  at the bottom and the bubble's tail; in personal chats the name is left out and the avatar
  follows the width rule above. In non-personal chats the avatar column stays reserved in a
  narrow chat too. Pictures shown inline (not files) have no bubble around them; several
  pictures make a neat filled grid of equal rows (2 columns for 2 or 4, otherwise 3 with the
  last row stretched), with the sender's name above and the time below. A picture message with a
  caption gets a bubble around the caption and its time under the grid, as albums do in Telegram.
  Bubbles have a short 6×10 tail that hugs the side and flicks out at the bottom corner (left for
  incoming and in a wide chat, right for own messages in a narrow chat), leaving that corner
  square; the bubbles above the last one of a chain are evenly rounded without a tail, and a
  chain's messages sit closer together than separate messages.
- Changes of a chat are muted lines in its feed, like a call line: who created it, added or removed
  people, joined or left (Telemost's `ChatCreatedInfo`, `ParticipantsChangedDiff`, `UserAction`).
- A collapsed sidebar section still shows chats with unread messages; the open chat hides with the rest.
- Sidebar section headers have no caret, as in Slack: on hover it shows in place of the section icon
  (the star of "Starred", the hash of "Channels", the speech bubbles of "Direct messages", a folder's
  emoji) or left of an icon-less title, and turns down over an expanded section. A section with an
  icon reads like a chat row; icon-less ones ("Meeting chats", folders without an emoji) are smaller
  muted headers. Chats sit a little to the right of their header, as in Slack.
- A section header shows "+" and "⋮" on hover: "+" creates a channel in "Channels" and in one's own
  sections (the channel goes into that section), a message in "Direct messages"; "⋮" (or a right
  click) opens the section menu as in Slack: what the section makes, managing it, filter and sort
  (common to all sections in Mostik), deleting it.
- "Find a conversation" above the sections, as in Slack: while it has text, the sidebar shows only
  the conversations whose name has it (people's names for direct chats), collapsed sections and
  the "Active only" filter aside. Enter opens the first one, Escape clears the field.
- A picture opens in the image viewer, as in Slack: a blurred panel over the dimmed window, the sender's
  avatar, name, time and the file name at the top left, × at the top right. Round arrows at the sides
  (and ← →) page through the pictures of the message and stop at its first and last; rotation, zoom out,
  a zoom slider and zoom in sit at the bottom left, "Download" at the bottom right. A click on the
  picture zooms it in, a zoomed picture moves with the pointer, Ctrl and the wheel zoom, + − and 0 zoom
  from the keyboard. A click outside the picture and Escape close it.
- Downloads, as in Slack: "Download" puts a card at the bottom right (above the image viewer's bottom bar
  when it is open) with a progress bar; once saved, a check on the file's tile, its kind ("PNG") and "Show in
  folder". Nothing opens by itself; a file already downloading is not downloaded twice, and one saved before
  and still there is not downloaded again.
- Attachment tiles take the kind of file from its extension: a PDF, a document, a spreadsheet, slides,
  an archive, audio, video, a picture, code and text each have their own icon and colour.
- A mention of yourself is highlighted with a background and a bar on the left; "important" gets a green label
  (the counterpart of "Saved" in Slack).
- Enter sends, Shift+Enter inserts a line break.
- The message field is a plain-text `contenteditable` block rather than a textarea, so custom emoji show
  as images while its text keeps them as `:name:`, and markup shows as it will look (bold as bold) with
  its markers hidden, as in Slack; the formatting buttons toggle it. Editing a message, as in Slack,
  hides the author line and shows the field with the formatting bar at its bottom and "Cancel" /
  "Save changes" under it. Custom emoji are added with "Add emoji" at the bottom
  of the emoji picker, as in Slack, or in Preferences → Custom emoji, which also lists them and renames or
  deletes your own; in the picker an own one is deleted with a right click.

## Differences from Slack dictated by Telemost

- Telemost has no custom emoji, so Mostik clients share them through the service chat `mostik-service` of
  an organization: a public group with the alias `mostiksvc-<organization>`, marked `mostik:shared:v2` in its
  description, which Mostik hides, mutes and keeps read; it joins the chat by its invite. One emoji is one
  image message there with the caption `:name:`; only its author can rename or delete it, and anything else
  in the chat is ignored. Texts carry them as `:name:`; a custom reaction is a Telemost reaction of Mostik's own type (`0x4D000000` + the message number), since Telemost stores any
  32-bit type. The official client shows the text and an empty reaction.
- Telemost keeps one reaction per person on a message: a new one replaces the previous one.
- Markup: bold, italic, strikethrough, underline, code, links and code blocks. Lists and `>` quotes are
  not markup in Telemost; a quote is a reply carrying a fragment of the original
  (`ForwardedMessageRefs` with `ForwardedMessageStyles[].Quote`), as the official client sends it.
- A call opens in its own window, like a huddle: the Telemost meeting page, titled "Call · #channel", with
  the current call shown at the bottom of the sidebar (where, and "Leave") and the header call button
  turned green. The window shows only the meeting page (`/private-join/<id>`, the iframe of the messenger's
  `/j/<id>`), without the messenger and the Yandex 360 bar. Leaving the meeting closes the window, and a
  leftover "In meeting" status is cleared. WebKitGTK has no WebRTC, so on Linux the window is an
  installed Chromium-based browser in app mode driven over a DevTools pipe (`call.rs`, `cdp.rs`); on Windows
  it is a WebView2 window, on macOS a WKWebView one. On macOS the call counts as open, and a ringing one as
  answered, once the meeting page itself is there; windows that page opens (a sign-in, the account
  settings) close with the call. On Linux without such a browser, and on macOS before 12, the
  call opens in the default browser instead, with no call window or sidebar call line.
- A call is one line in its chat, as a huddle is in Slack: who started it, how many are in it now
  (`StateSync` `meeting_updated`) and "Join"; once over, how long it lasted (`DurationSeconds` of a direct
  call, the time since the start for a group one). A group call started outside a chat gets a temporary
  chat of its own (`0/58/…`, "Групповой звонок 01.02 в 10:00") whose creation starts its first call; these
  chats are meeting chats.

## Connection

- HTTP requests and the Xiva socket share one rustls setup with the platform verifier, so both trust
  what the system trusts (a corporate root included), and both take the system proxy (`HTTPS_PROXY`,
  `ALL_PROXY`, `NO_PROXY`, else the OS settings). The socket goes through an HTTP proxy with `CONNECT`;
  a SOCKS or HTTPS proxy gets an error that names it.
- Every network step has a time limit: an API call 20 s, a step of loading the page 30 s, opening the
  socket 20 s, an update check a minute, a file transfer a minute plus its size at 32 KB/s; 30 s without
  data fails a transfer.
- Files are read piece by piece and dropped once over their limit: an image for the UI 50 MB, a custom
  emoji 512 KB. A saved attachment goes to disk as it arrives. A service chat gives at most 1000 custom
  emoji (the earliest), and their images keep at most 64 MB on disk; images of deleted emoji are removed.
- Some `delivery` pushes come in protobuf (metadata version 4). Each is a twin of a JSON push of the same
  event (same server timestamp and author, checked on an hour of live traffic), so they are skipped unread.
- A panic in the push handler closes the connection like a network error, and the reconnection starts
  afresh. Reconnection pauses are 2, 4 … 60 s, each stretched by up to a half at random; a connection
  that closed while it was being set up is not kept.
