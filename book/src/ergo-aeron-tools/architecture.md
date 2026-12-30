# One core, two front ends

`ergo-aeron-tools` is a library with the behaviour in it, and two thin front
ends over it behind features: the command line (`cli`) and the terminal
(`tui`, which needs `cli`). A desktop front end can be added the same way,
with no behaviour of its own.

{{#include architecture-layers.html}}

Start with the core for a library, `cli` for command-line output or `tui` for an
interactive screen. The middle column locates each operation. The last shows
what belongs elsewhere. A tap reads log bytes without subscribing.

| Layer | Holds | Never holds |
|---|---|---|
| Core (no features) | reading the driver (`read`, `Snapshot`); the passive tap (`tap::Tap`) and its reader thread (`tap::Feed`); embedded mode's own driver and guarded viewer (`embedded`); the history file (`history`); decoding messages (`messages`) and what their values mean (`interpret`); the log inspector (`log`), which `Monitor` itself calls to read the open Streams detail's log metadata and last message; each stream's publisher and subscriber clients (for that detail, the stream picker and the Messages tab's clients line); the action table, its write gate and the one run of a write (`actions`), the action log whose intent line the write requires (`action_log`), the terminal UI's writer flow of menu, preview, typed token and result (`writer`), and a heartbeat-only read (`snapshot::pulse`) for waiting on a driver; the archive readers: an archive directory's files (`archive_dir`) and a read-only control session (feature `archive`, on by default), a recording's replay back to the tool (`archive::replay`) plus recording lag and the archive seen in the counters (`archive`), with the archive tabs' reader threads (`archive::ArchiveFeed`); the counter catalogue (`counter_docs`), what a counter links to (`links`) and both as text and JSON (`explain`); every tab as a table and as JSON; health and the version guard; the key table; the list filter and the preview's regex search; the view state of every tab (selection, sort, filter and its matches, detail, preview with its matches, pause, mark, help), changed only by `Monitor::apply` | any terminal, window or command-line type |
| Presentation (`style`, with `cli`) | the colour role of each meaning, the four icon sets and their detection, and what a row of each tab looks like (healthy, lagging, dead), read from the table's cells: one definition for both front ends ([Colour and icons](cli.md#colour-and-icons)) | behaviour of the view: it never changes the core's rows, text or JSON |
| Command line | turning flags into reads (one, two for `health`, or one per `--watch` period), tap polls (`messages`), a log walk (`log`), archive reads (`recordings`, `recording`, `recording-lag`, `archive-dir`) or a gated action (`driver terminate`, which the core runs and waits on), and printing the core's tables with optional colour and icons, JSON, counter explanations or messages | formatting of its own |
| Terminal | turning keys and mouse events into the core's `Key` and `Action`, opening the tap, viewer, replay or schemas the core asks for (the Streams and Recordings tabs, the history picker), starting the archive readers (the control one also when `Monitor::take_connect_request` asks for it) and handing their rows to `Monitor::take_archive`, running a confirmed write off the draw thread (`writer::InFlight`), and drawing `Monitor::screen()` | selection, filter, search, sort or health logic |

The command line takes its reads from a function (`cli::run_with`), so the
command outputs in this book are what the real command prints for a hand-built
driver read, and a test fails when they drift.

The core never owns the event loop. A front end calls `Monitor::poll` on its
own tick and `Monitor::apply` (or `Monitor::key`) for input, then draws
`Monitor::screen()`. So behaviour is tested once, on the core alone, with
scripted actions and no terminal; the terminal's tests cover drawing, mouse
hit-testing and key mapping only.

`just policy` keeps it that way: it runs `cargo tree -p ergo-aeron-tools
--no-default-features` and fails if a terminal, command-line or window crate
appears.
