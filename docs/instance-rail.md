# The instance rail: several crabs in one window

A 56 px column on the far left of the dashboard that says *which crab* this
window is looking at. Pick a crab and the rail lists **that crab's** sessions
instead of the local ones; pick a session and the panel reads its transcript,
read-only, with the remote's banner on top. The composer under that panel sends
the message to that crab as an A2A task.

Three nested scopes, one per column:

| Column | Shows | Source |
|---|---|---|
| strip (56 px) | the crabs, with a health dot | `state/remote/instances.json` |
| rail | that crab's sessions | `session/list` on the remote |
| panel | that session's messages | `session/transcript` on the remote |

The local crab is one of the entries. It is the first badge, it is selected by
default, and selecting it puts the rail and the panel back on the local ledger.

## Why it exists

One crab per machine is a lie the UI told for a long time: an owner with a
laptop, a server and a VPS had three windows and no way to tell which one a
session lived in. The rail answers that with the smallest surface that can: a
column that names the machine, and the two columns that already existed
following the pick.

## What it is not

- **Not a remote shell.** The panel reads and sends one message. It does not
  drive tools, approve plans, or change settings on the other crab.
- **Not a sync.** Nothing is copied between the two ledgers; the remote renders
  its own rows.
- **Not a new transport.** It speaks the A2A JSON-RPC that `opencrabs a2a`
  already speaks, over the routes `opencrabs routes` already keeps.

## Protocol

The read methods, all under `a2a:read`, plus the existing `message/send` for
the composer.

| Method | Params | Answer |
|---|---|---|
| `session/list` | `limit` | `{ sessions: [{ id, title, updatedAt, createdAt, model, cost, preview }] }` |
| `session/transcript` | `sessionId`, `limit` | `{ sessionId, title, messages: [{ id, role, content, createdAt }] }` |
| `session/facts` | `sessionId` | `{ sessionId, workingDirectory, branch, contextWindow, provider, model, tokenCount }` |
| `session/topics` | none | `{ topics: [id], parents: [{ topic, parent }], closed: [id], icons: [{ sessionId, icon }], images: [{ stored, dataBase64 }] }` |
| `session/previews` | `ids` | `{ previews: [{ sessionId, preview }] }`, one finished line per id the host can answer, capped at 200 |
| `config/get` | none | `{ config: { section: { key: value } } }`, the settings table's keys only |
| `channel/status` | none | `{ channels: ["Telegram"], ownership: "running" }`, the host's own chip |
| `blob/upload` | `name`, `contentBase64` | `{ path }`, where THIS host wrote the file (`channel_attachments/a2a/`), behind `a2a:send` (#3476) |
| `blob/fetch` | `session`, `path` | `{ name, size, contentBase64 }` for a file THAT session's rows named, `a2a:manage` |
| `session/plan` | `session` | `{ plan }`, the host's own document for that session (already normalized by its loader), `null` when there is none |
| `models/list` | optional `sessionId` | `{ provider, model, rows: [{ provider, providerName, model, current }] }` |
| `models/discover` | optional `sessionId` | the same rows after refreshing from the host's own providers, plus `discovered: [{ provider, providerName, models, error }]` |
| `cwd/list` | optional `dir`, `sessionId`, `showHidden` | `{ dir, parent, entries: [{ name, path }] }`, the host's directories |
| `tasks/list` | `limit`, optional `contextId` | `{ tasks: [...] }`, newest first |
| `tasks/running` | optional `session` | `{ tasks: [{ id, session, label, command, tag, elapsedSecs, output, cancellable }] }`: the detached commands THIS host is running, the command redacted here |
| `tasks/output` | `session`, `task` | `{ path, text }`: the last 200 lines of one task's output, read and scrubbed on this host |
| `message/send` | A2A message | the task id, as before |

`session/list`, `session/transcript` and `session/topics` read the same
repositories the local window reads (`SessionRepository::list`,
`MessageRepository::find_by_session`, `SessionRepository::topic_enabled_ids` and
`topic_parents`), so a remote crab lists exactly what it would list on its own
screen.

`session/topics` answers the rail's tree in one call: which sessions have topics
switched on, and which parent each topic belongs to. The window reads it back
from the crab after `session/topics-set`, never from its own database: a local
read there reports the wrong host's flags, and a prompt that waits on the flag
never sees it (#3317).

Session writes sit behind `a2a:manage`, an elevated scope a pairing code
carries only when the operator asked for it (`opencrabs connect --scopes
read,send,manage`). `session/create` is the exception: it rides `a2a:send`
(#3396), because a `message/send` without a context already makes the host
open a session, so naming it first grants a sender nothing new. The window's
New opens the session this way, then opens it on screen. Each one calls the `SessionService` method the terminal
calls for the same action, so the ledger ends up the same either way.

| Method | Params | Answer |
|---|---|---|
| `session/create` | optional `title` | `{ sessionId, title }`, on the crab's running provider and model |
| `session/rename` | `sessionId`, `title` | `{ sessionId, title }` |
| `session/delete` | `sessionId` | `{ sessionId, deleted }`; the row is archived, its messages go |
| `session/topic-create` | `parentId`, `title` | `{ sessionId, parentId, title }` |
| `session/topic-attach` | `sessionId`, `parentId` | `{ sessionId, parentId }` |
| `session/topics-set` | `sessionId`, `enabled` | `{ sessionId, enabled }` |
| `session/topics-merge` | `sessionId` | `{ sessionId, merged }` |
| `cwd/set` | `sessionId`, `path` | `{ workingDirectory }`, the path the host settled on |
| `voice/transcribe` | `name`, `contentBase64` | `{ path, text }`: the take this host stored under `channel_attachments/a2a/` and the words it heard |
| `voice/speak` | `session` | `{ path, name, bytes, contentBase64 }`: this host's last answer spoken, the clip appended to that row |

A missing session answers `-32001`, a blank title or a refused attach
`-32602`, and a credential without the method's scope (`a2a:send` for
`session/create`, `a2a:manage` for the rest) `-32004`.

### Tool approval on a remote turn

A turn started by `message/send` that reaches a tool needing approval, under
an `agent.approval_policy` that does not grant it, publishes
`approval_requested` on the session's event stream (`GET /gui/events`, or
`/gui/events/ws`) and waits for an answer:

| Field | Meaning |
|---|---|
| `session_id`, `request_id` | what the answer must name |
| `tool_name`, `tool_description`, `tool_input`, `capabilities` | what the card shows |
| `expires_in_ms` | how long the crab still waits, counted when the event left it |

| Method | Params | Answer |
|---|---|---|
| `session/approval-answer` | `sessionId`, `requestId`, `decision` (`approve`, `allow_turn`, `deny`) | `{ sessionId, requestId, decision }` |

`allow_turn` runs this tool and every later tool of the same turn without
asking again. The method is `a2a:manage`. A request that is unknown, already
answered, expired or another session's answers `-32005` and changes nothing.

The request is held for the whole wait: a surface that opens the session's
stream while it waits receives it first, with the wait that is left, so its
countdown ends with the crab's. A surface that already saw it is not asked
twice, and nothing is replayed once it is answered or expired, or on another
session.

The tool is denied when nobody is watching the session as the request goes
out (at once, the denial an A2A turn always got), when nobody answers within
300 s, or when the turn is stopped. The window's own turn and the channels
keep their own approval and never ask a remote surface. `message/stream`
turns are not covered yet.

### Models over the wire

The `/models` picker shows the crab on screen (#3311), not the machine running
the window. `models/list` (`a2a:read`) answers the host's own catalogue, built
by the same `catalogue_rows` function the host's picker paints, so a peer's
list and the host's list cannot drift: a pair the host cannot answer never
shows up, and one it can is never missing. `models/switch` (`a2a:manage`)
applies a pair through the host's own switch path, the one `/models` calls
locally, so the declared-provider check and the catalogue-spelling repair
(#2289) hold on both sides, and the host answers with the pair IT now
reports.

`models/discover` is the picker's automatic refresh, run where the keys live:
the host calls its providers' model listings, bills nothing from them, and
answers what each one said. A peer cannot make the host spend generation
quota, because there is no prompt on this path.

The all-sessions switch stays off for a paired crab: it asks how many
sessions it changes before it changes them (#3035), and that count is the
local agent's business. The window says so instead of applying a bulk write
it cannot describe.

### Settings over the wire

The settings modal (`ctrl+,`) shows the crab on screen (#3310), not the machine
running the window. `config/get` answers the same keys the desktop table paints,
and `config/set` / `config/remove` (`a2a:manage`) write one of them and answer
the read-back, so a row shows what the host's file holds instead of what the
window guessed.

That key list is `Config::REMOTE_VISIBLE_KEYS`, and a test pins it to the GUI's
own `SPECS` table: a row added to the table without its wire entry fails CI
rather than painting a local value beside a remote crab. Provider credentials
never cross the wire; the modal says so instead of pretending to offer them.

### Folders over the wire

The `/cd` picker browses the crab on screen (#3312), not the machine running
the window. `cwd/list` (`a2a:read`) answers the host's directories, built by
the same `ui_core::directory_list::list_directories` the host's own picker
uses, so a peer's tree and the host's tree cannot drift. `cwd/set`
(`a2a:manage`) moves one session into a directory through the host's own
`apply_operator_cd`, the applier the terminal's `/cd` and the window's text
command already share, so the per-session isolation ruling from #2007 survives
the trip and the host answers with the path it settled on.

A path is resolved on the host, not by the caller: `~` is the host's home, and
a peer has no way to know it. The listing names directories and never files,
so a peer can walk a tree without reading what is inside it, and it never
follows a path out of the directory it was asked about.

A crab whose build predates these methods answers `-32601`. The rail then falls
back to `tasks/list` and says so; it does not paint an empty list and pretend
the crab has no sessions.

### Topics over the wire

The rail's grouping follows the crab on screen (#3315). `session/topics`
(`a2a:read`) answers the four stores the local window fills (topics, their
parents, the closed set and every icon) from the same repository calls the
host's own rail reads, so a remote crab's rows group exactly like they would on
its own screen instead of painting flat (#3250). Custom image icons ride the
same answer as base64: a stored `img:` value names a file under the host's
icon store, the host resolves it with the same rules the GUI picker writes
(a bare filename only, never a path, never `..`, capped at 5MB), and the
window decodes the bytes into its picture cache. A stored value that leaves
the store is refused on the host, never shipped, and the image set as a whole
is capped, so a rail with hundreds of custom icons answers a bounded payload
instead of one the window's frame has to hold.

### The preview line over the wire

The rail draws one finished line under every session title, and that line is
the host's to write (#3335). Before the method existed the window ran its own
query against the host's row ids, which answered nothing at all: the cards came
out blank on a paired crab and full on the local one. `session/previews`
(`a2a:read`) takes the ids the rail is holding and answers one line per id the
host can resolve, built by the same shared preview builder the local read uses,
so reasoning tags, tool ledgers and fenced blocks are flattened identically on
both sides rather than reaching the card as raw markup. Rows are capped at 200
ids per call, one call per refresh instead of one per card, and an id the host
has no line for is simply left out of the answer.

### An attachment travels as bytes

A composer appends its attachments to the message as `<<IMG:/path>>` markers, and
the marker is what the agent reads. When the session lives on another box, that
path was this machine's: the host's agent resolved a file it never had, so a
screenshot arrived as a line of text and a voice note as a dead string. The
window had the bytes all along; it drew the thumbnail from them (#3319).

So the bytes travel first. Each marker's file is read, refused above
`ui_core::attachments::MAX_UPLOAD_BYTES` (20 MiB), posted to `blob/upload`
(`a2a:manage`), and the answer, the path the HOST wrote, replaces the marker
before `message/send` goes out. The host keeps the file under
`channel_attachments/a2a/<millis>-<name>`, through the same writer the chat
channels use: one store the agent already looks in, the same collision-free
prefix, and the same name sanitiser, so a peer cannot steer a write out of its
subdir. Nothing is overwritten and nothing is echoed back.

A file that cannot travel (over the ceiling, unreadable, refused by the host)
has its marker DROPPED and is named to the human in the panel's notice: a
marker left naming this machine's disk burns the host's turn on a file it can
never open. On the wire, an upload needs more than axum's 2 MB default body
limit, which is why `/a2a/v1` raises it to
`ui_core::attachments::MAX_UPLOAD_BODY_BYTES` and no other route moves.

### Voice over the wire

The microphone is here and the chains are there (#3322). `providers.stt` and
`providers.tts` and the keys behind them belong to the machine that owns them,
so a take transcribed in the window was heard by whichever engine this box
happened to have (none, on a laptop with no key), and a voice turn run by the
host was never spoken back at all.

Input: the finished take travels to `voice/transcribe` as bytes, is stored
through the same writer an upload uses, and is heard by the host's own chain.
The switch is read before the take is written, so a crab with speech
recognition off never buffers 20 MiB to then say it has nothing to hear with.
The answer carries the words and the path the HOST wrote; the marker in the
message names that copy, because a marker naming this machine's `voice/` folder
is a file the crab can never open. The local copy is still kept as the preview
under the composer, drawn from the same peaks as the take itself.

Output: a message that carried a take marks the answer as owed a voice. When
the turn ends, the window asks `voice/speak`, the host speaks its own last
answer with its own voices, appends one clip to its row (one per row, so a
replay stacks no players) and hands the bytes back. Those land under
`remote_cache/<host>/` and play from the copy, since the player needs a path
this machine can open. Both sides refuse with a sentence rather than silence:
speech recognition off, speech output off, no answer yet, synthesis failed.
The local window treats a spoken reply as optional and stays quiet; a peer
asked for one, so a take that got no voice back is something the reader is
told.

### A preview is a copy, and a plan is the host's document

Reading a row was not enough to make a document open (#3321). A tile is a
string; the image decoder, the video poster probe and the document parser all
take a path, and none of them can be handed a socket. Under a paired crab the
window therefore pulls the bytes: `blob/fetch` answers `{ name, size,
contentBase64 }` for a file the session's OWN rows named as a marker, with the
same 20 MiB ceiling as an upload and a different sentence for each refusal
("never named", "over the ceiling", "not there"), because those are three
different fixes.

Where the copy lands matters more than what it is. `ui_core::remote_cache`
writes it under `remote_cache/<host key>/`, and the host key carries a hash of
the base URL: two paired crabs both holding `/home/x/contrato.pdf` are two
different contracts, and one preview showing the other's file is the sort of
bug that gets read as a rendering glitch. The source path is hashed into the
file name too, so `a/photo.png` and `b/photo.png` never overwrite each other and
a re-fetch replaces its own entry. Every write is tmp-plus-rename, because the
reader is a background parse: a half-written file is a broken preview with no
error attached.

The plan strip cannot work that way. A plan file's location depends on whether
the session is bound to a project, which is a row in the HOST's database, so a
path is not something the client can derive. `session/plan` answers the document
instead, parsed on the host by `plan_files::load_plan_from_path`: the loader that
applies the legacy-status normalization and the #20 approval demotion. Answering
raw JSON would have grown a second copy of those rules in the window, and the two
would drift apart exactly where the rules are subtle. So the strip takes a
document, not a path: `PlanStripState::set_remote_document` installs it, the
value itself is the cache key, and `refresh` returns before it ever calls
`metadata` on a file that is not here.

The marker scan itself moved out of the window's editor into
`ui_core::attachments`, because the sender, the transcript and the transfer all
have to agree on which markers are attachments; the editor re-exports it.

### The chip and the panel across a swap

The chip at the foot of the window explains silence: which channels are
configured on the machine that carries their credentials, and who is serving
them (#3316). Both facts belong to the host, so they travel: `channel/status`
(`a2a:read`) answers the host's channel names and one ownership word
(`running`, `stale`, `unowned`), classified by the same
`ui_core::channel_status` model the host's own window uses. The window asks
the crab on screen, not the machine it happens to run on, and drops an answer
that arrives for a crab it has since left.

A swap drops everything that described the crab left behind: the chip, the
mission-control snapshot and the preview map. The panels are read again for
the crab now on screen when the mission-control screen is the one on show,
and a read that lands after the swap paints nothing.

The preview map is the honest exception: a paired crab's rows draw without
their line, because the ids belong to the host's sessions and this machine's
ledger cannot answer them. That method is tracked in #3335.

### A row from another machine reads nothing here

The panel draws its rows through the same `transcript::view` the window's own
conversation uses, and that renderer used to decide everything from the path
alone (#3320). Two of those decisions read the disk of whichever machine the
window ran on:

- an image attachment was decoded with `thumbs::picture`, and every other kind
  was `stat`-ed for its size and day, so a tile of a file the crab holds drew
  this machine's file at the same path, or an empty box when nothing was
  there;
- a click resolved the same path here and opened it in the preview overlay,
  and any url scheme went to the system opener, including the ones that name
  an application installed on one machine.

`ViewHooks::remote` now says whose rows these are, and the flag follows the
rows rather than the window: the panel sets it, a split pane does not, because
a pane holds a session of this machine even while a paired crab owns the
conversation column. A remote tile states the kind with a glyph (clapper board
for video, microphone for audio, framed picture for an image, page for
anything else) and the file name, and a remote clip is not handed to a player
that would have to decode it.

Links keep one rule, `ui_core::links::ClickTarget::opens_anywhere`: a page
(`http`, `https`) and a mail address travel, and nothing else does. A refused
target is never resolved here, and the refusal is written on the panel,
because a click that does nothing is indistinguishable from a window that has
stopped working.

### The commands of another machine

Four surfaces show what is running: the strip above a composer, the card it
opens into, the detail modal and the rail badge. All four read
`BackgroundTaskManager`, which is the manager of the process the window is,
and while a paired crab held the window that manager knew nothing: the strip
was empty beside a machine in the middle of a build, and the rail said "no
work here" about a crab that was busy (#3323).

`tasks/running` is the roster the far side answers with, and the window keeps
it in one cache that every surface reads. Two details are not negotiable:

- the command travels **redacted**, by `redact_command_always` and not by
  `redact_command`: the latter asks this machine's config whether its owner
  wants to see raw commands, and that preference is not consent for a
  different machine's reader. It also loads the config, which no worker
  thread may do (SIGILL, 2026-11-03);
- the output path is the **host's**. `tasks/output` sends the path so the
  detail can print `host:<path>` and a human can go and look at the file on
  that machine. The window never opens it: the tail is read where the file
  lives, and a path from another machine is a name here, not a file.

The roster is one fetch per second, and only while a crab holds the window
(this machine's own manager is read directly, with no cache in between). Each
answer is dropped when the epoch moved, so a roster read from the crab that
just left cannot paint under the name of the one that arrived, and a swap
clears the cache and the cached tails with it.

A failed read keeps the last roster and records the reason. Blanking the
strip on one dropped call would claim "nothing is running", which is a
different fact from "no answer": the card says which one it is, where the
work would have been.

## Client

`src/remote/instance_client.rs` is the wire: `Target` (url + optional token),
`probe`, `call`, `list_sessions`, `transcript`, `list_tasks`, `send`, `task`,
`facts`, `config_get`, `config_set`, `config_remove`, `cwd_list`, `cwd_set`,
`topic_state`, `channel_status`, `upload_blob`, `fetch_blob`, `session_plan`,
`voice_transcribe`, `voice_speak`, `running_tasks`, `task_output`.
Every parser is pure and tested against a fixture, so a wire change fails a
test instead of a window.

`src/remote/instance_store.rs` is the disk: `state/remote/instances.json`, mode
`0600` from the first byte, written atomically. Pairing is `POST /a2a/pair`
with a one-time code; what comes back is a `ocpair_` session token scoped to
`a2a:read` (plus `message/send` where the owner granted it).

The token is plaintext at rest, and that is deliberate: a client must present
it, so hashing it would only make the file unreadable to its owner. The file is
`0600` and lives beside `routes.json`, which holds the same class of secret.

## GUI

| File | Job |
|---|---|
| `src/gui/instances.rs` | the model: entries, health, order, selection, labels. Pure. |
| `src/gui/instance_strip.rs` | the 56 px view, cached: a `StripFrame` that compares equal replays its prepaint |
| `src/gui/dashboard_instances.rs` | the wiring: load the store, the probe loop, the pick, the pairing form, the mark's menu, the sharing card, the remote panel frame |
| `src/gui/remote_panel.rs` | the panel column: banner, read-only transcript, composer |
| `src/gui/dashboard_rail.rs` | the rail's frame: this machine's rows, the grouped per-crab cards (#3411), and the pick/menu routing by the row's own crab |
| `src/gui/remote_tasks.rs` | what a PAIRED crab is running: the roster cache, the per-task tail and the rail's badge |
| `src/a2a/handler/{sessions,config,models,cwd}.rs` | the session, config, model and directory server methods (topics live in `sessions.rs`) |

Two rules the paint follows:

1. **The accent belongs to the selection alone.** Ring, number and the edge bar
   are the only orange in the column. A crab that is merely online gets a green
   dot, not a glow.
2. **Health never moves a crab.** Order is the store's, so a badge cannot slide
   away between the press and the release.

### The grouped rail: one card per crab (#3411)

With the gate on, every crab is a collapsible session card in the rail itself:
this machine's card first, then one card per paired crab in the store's order.
The logo's dropdown holds only "pair a crab", so no crab is drawn twice.

A card's header carries the chevron, the crab's square, its name and how many
sessions it holds. A left click folds or unfolds the card; it never switches
the window. A right click is the crab's own menu, the same one the flat rows
offered. The accent belongs to the card of the crab the window holds.

- **Defaults.** This machine's card starts unfolded; a paired crab starts
  folded. Only a fold that differs from the default is written to
  `gui_layout.json` (`crab_folds`, keyed by host id, the empty key for this
  machine), so a folded card survives a restart.
- **Lazy fetch.** Unfolding a paired crab asks it for its sessions
  (`session/list`, `REMOTE_RAIL_ROWS`), off the UI thread. A folded card costs
  no calls, a fetch in flight is never doubled, and a crab that refused is
  asked again only when its card is reopened. Expanded cards of crabs the
  window is not holding refresh on the existing five-second probe cadence; a
  failed background refresh keeps the last good list.
- **The switch seeds the cards.** A departing remote's freshly fetched list
  becomes its card's cache, and the crab the window holds always has its card
  unfolded.
- **The home card is a still while away.** The local stores park with the
  switch, so while a remote is open this machine's card paints a sanitized
  snapshot taken on the way out: titles, topics, pins, stamps and costs stay;
  selection, spinners, plan progress and running badges are stripped. Only the
  held crab paints live signals, on either kind of card. Picking a local row
  switches home first and then opens the conversation, which makes the card
  live again.
- **Remote rows carry what the wire carries.** Title, model, timestamp, and
  the running badge for the held crab alone. No pins, no topic chips, no plan
  bars are invented for another machine.
- **Routing follows the row.** `RailRow::host` records which crab a row
  belongs to, so a pick or a right-click acts on that crab even when both
  kinds of rows are on screen. A remote row's menu offers only what the host
  answers (open, copy id), its "open" takes the row's crab first, and a
  pending split never swallows a remote session id.

## Health

There is no heartbeat in A2A, so none is invented. The probe is a `GET` to the
remote's agent card, every five seconds, on the background executor, with a
timeout. A remote that accepts the connection and never answers must not be
able to freeze a window, so a probe that times out is `Down`, not a hang.

## Tests

The three layers are testable without a window and without a network. Note
which crate each filter belongs to: `src/gui/` is a **binary** (`path =
"src/gui/main.rs"`), not part of the library, so its tests need `--bin`, and
the module path starts at the crate root (`tests::…`, not `gui::tests::…`).

```
# library
cargo test --locked --profile ci --lib remote::instance_store
cargo test --locked --profile ci --lib remote::instance_client
cargo test --locked --profile ci --lib a2a::handler::sessions

# window binary
cargo test --locked --profile ci --features gui --bin opencrabs-gui tests::instances
```

These are the exact filters the fork's GUI workflow runs before it links a
binary, so a red test names its module instead of the window. A `--lib` filter
that matches nothing exits 0 and proves nothing, which is why the window tests
are pinned to the binary.

## Handing a crab to another crab

The head of the column is the mark: the `C` that says which crab the window is
about. Right-click it and it opens three rows, because the head of the column
can do three things.

| Row | What it does |
|---|---|
| generate remote access code | mints a single-use code and opens the sharing card |
| pair a crab | the existing pairing form, for a code *this* crab was given |
| settings for this machine | this crab's own settings |

### The code is minted here, not by the CLI

`instance_share_begin` builds a `PairingStore` on `PairingStore::default_path()`
(`state/remote/pairing.json`) and calls `mint_code` with `a2a:read` and
`a2a:send`. That is the same file the A2A gateway reads, so a code minted by the
window is a code the gateway honours, with no round trip through a terminal.
The code expires after `CODE_TTL_SECS` (300 s, `src/remote/pairing.rs`).

Closing the card is **not** a revoke. The store has no revoke path a card could
call, so the card says the code lives until it expires and stops there.

### The card

Top to bottom: the QR, this crab's address, the code, any warning, three
buttons (copy all, copy code, new code), and the instructions.

The instructions are the point of the card. A code with no "what do I do with
this" is a number the owner has to reverse-engineer, and the far side's flow is
three steps that are not guessable from here. `share_steps()` returns them,
fixed and pure so a test can pin them:

1. on the other crab: right-click the C, at the top of the strip, and choose "pair a crab"
2. paste the copied link: it fills in the address, the code and the name in one go
3. press "pair": the new crab shows up in the strip and its sessions open

Each step names the control the owner must press on the other machine, and the
test asserts those names, because a menu row renamed on one side and not on the
other turns the card into a wrong instruction: the owner follows it and fails.

`SHARE_FOOTNOTE` closes the card with the two things it cannot do, both of which
surprise people on first use:

- **Between two PCs the path is the pasted link.** The QR is there for a client
  that can read codes (a phone); a desktop has no reader, so the QR is decoration
  until one exists. Saying this costs a line; leaving it out costs an hour.
- **Automatic discovery on the network does not exist yet.** A crab on the same LAN
  does not appear on its own: without a code, nothing shows up in the strip.

The QR is painted **white on black whatever the theme is**, at 4 px per module.
A scanner needs contrast, and a dark card with dark modules is a pretty square
that no camera reads. A link too long for the largest QR version comes back
empty (`qr_modules` returns `(vec![], 0)`), and the card says so and points at
the copy button instead of drawing half a square.

### The link

```
opencrabs://pair?url=<percent-encoded>&code=<code>&label=<hostname>
```

`parse_pair_link` reads it back into `(url, code, Option<label>)`, and the
pairing form's `absorb_link` fills all three fields from one paste: pasting the
link beats typing an IP and a code by hand. The round trip is pinned by a test,
so a change to either encoder fails in the binary rather than in a window.

### The address, and when it is useless

`share_target` decides what to hand out, and refuses to be optimistic:

1. `[a2a] advertise_url`, if set, wins. It is the owner's explicit answer to
   "how do I reach this box".
2. `[a2a] enabled = false` → the card says the gateway is off and how to turn it
   on. A code for a listener that is not running is a dead code.
3. bind is loopback (`127.0.0.1`, `localhost`, `::1`) → the card says plainly
   that **no other crab can reach this machine**, and names the two keys that
   fix it (`bind = "0.0.0.0"`, `advertise_url`). Saying "here is a code" while
   the listener is loopback is how an hour disappears into a pairing that could
   never have worked.
4. Otherwise the LAN address, found by binding a UDP socket and asking the
   kernel which interface it would route through: no crate, no DNS, no packet
   sent.
5. With no `[a2a] api_key` the card warns that anything on the network can call
   `/a2a/v1`.

### The config snippet

A warning that names two keys still leaves the owner to assemble them in the
right section with the right quotes, and a typo there is a window that will not
start. `share_config_snippet` does the assembly: it prints the `[a2a]` block to
paste, filled in with this machine's real LAN address, and **only the lines that
are missing**. A machine that is already open and keyed gets `None`, so a
working card never shows a config block it does not need; a machine that is
enabled but has no key gets one line, not a rewritten section. Pasting a
snippet that restated `advertise_url` would silently reset an address the owner
had already set, which is why the "already right" case is a test.

The card draws it in a monospaced-looking block with its own copy button, right
under the warning it fixes.

### The public tunnel

The snippet answers "how do I make this address reachable", and it is the wrong
answer for the common case: most people are not on the same network as the crab
they want to reach, and editing TOML plus restarting the window to pair once is
a tax on every user. The binary already ships the answer as `opencrabs connect`
(a cloudflared quick tunnel plus a single-use code), so the card exposes the
same path behind its own button:

| State | What the card shows |
|---|---|
| `Idle` | the bind address, and **open public tunnel** |
| `Starting` | "opening the public tunnel…", because the first run downloads cloudflared |
| `Up(url)` | the public `https://….trycloudflare.com` address, in green, and where to stop it |
| `Failed(why)` | the reason, plus **try again**; the bind address stays on screen |

`apply_tunnel` is the whole transition, and it is a plain function so a test can
drive it: the new address rewrites the link and the QR, and **clears the warning
and the snippet**, because both described an address that is no longer the one
being handed out. A card showing "public tunnel active" and "this machine only accepts
local connections" at the same time would be two lies in one place.

It is a separate click on purpose. A quick tunnel publishes a URL on the
internet, and doing that under a button labelled "generate code" would be a
surprise of the same class as minting a code nobody asked for. The code is not
touched by this: only the address changes, so a code already read out loud stays
valid.

The tunnel outlives the card. Closing it does not stop cloudflared, and the card
says so with the command that does (`opencrabs connect --stop`) instead of
implying a cleanup it never performs.

### The badge's colour

Each badge tints itself from its own `host_id` (`badge_tint`), stable across
restarts and bounded so a column of crabs never collapses into five identical
grey squares. Two tests hold it: one pins stability and the bound, one pins
that a realistic column of hosts stays distinguishable.

### The badge's mark

A badge wears a mark, and the mark is one of three things: the label's first
letter, up to two characters the owner typed, or one picture from the same pack
the topic tabs use (`topic_icons`). The badge is a rounded square for the same
reason the rail's session marks and the topic tabs are: it is the same chrome in
the same column, and a circle among squares read as a different widget.

**Change icon** opens the badge's editor, and it is the topic prompt with a
different subject: a field for the two characters, the pack below it as a grid
of pictures, and a pick that applies at once instead of arming a second click.
The two shapes share the storage (`topic:` and `img:` prefixes pass through
`normalise_glyph` whole), so a mark picked here is a mark the topic code can
already read. The write goes to `instances.json` before the strip is told,
because a mark that only lives in this window is a mark the next launch loses.

### The C, and the way home

The first card is this window's own crab, labelled "this crab". With the
grouped rail (#3411) its header folds like every other card, and the way back
from a remote is one of its session rows: the pick switches home first
(`crab_switch(None)`, which keeps the pairing) and then opens the
conversation. Esc answers the same way while a remote is on screen. The accent
border belongs to whichever card names the crab the window holds, so the C
wears it only while this machine's ledger is the one on screen.

## Known limits

- The home card is a still while a remote is open (#3411): a local turn that
  finishes does not move its rows until the window comes home. Live local
  updates from inside another crab's view need the per-crab store split, which
  is not done.
- The panel follows nothing: a `message/send` returns a task id and the panel
  says so. Streaming a remote task's progress needs `message/stream` wired into
  the same frame, which is not done.
- A remote with no `session/list` shows tasks, not sessions. That is a smaller
  view of the same crab, and the banner says which one is on screen.
- Pairing needs a URL the client can reach: a quick tunnel changes its hostname
  on every restart, so LAN, tailnet or a named tunnel is what keeps an entry
  alive.
- The QR carries whatever `share_target` decided. On a machine reachable only
  through a tailnet or a VPN, the LAN guess is the wrong address: set
  `advertise_url` and the card hands that out instead.
- A code minted while `[a2a] enabled = false` is dead on arrival. The card says
  so before the other crab tries it, but it cannot fix the config for you.
- **No discovery on the network.** Nothing listens for other crabs on the LAN
  and nothing advertises this one, so a crab only ever appears in the strip
  after a code has been pasted. It is the obvious next step and the one with the
  most ways to go wrong (who answers, what a hostile answer can do, what happens
  on a shared coffee-shop network), so it stays out until it can be built with a
  trusted-network gate rather than as a convenience.
- **No QR reader.** The QR is drawn but nothing in this binary reads one: the
  other side of a pairing is a desktop, and the desktop path is the pasted link.
  The square earns its place the day a client that scans exists.
