# One core, two front ends

`ergo-aeron-tools` is a library with the behaviour in it, and two thin front
ends over it behind features: the command line (`cli`) and the terminal
(`tui`, which needs `cli`). A desktop front end can be added the same way,
with no behaviour of its own.

{{#include architecture-layers.html}}

| Layer | Holds | Never holds |
|---|---|---|
| Core (no features) | reading the driver (`read`, `Snapshot`); the passive tap (`tap::Tap`) and its reader thread (`tap::Feed`); embedded mode's own driver and guarded viewer (`embedded`); the history file (`history`); decoding messages (`messages`); the log inspector (`log`), which `Monitor` itself calls to read the open Streams detail's log metadata; the action table and its write gate (`actions`), whose approval token the write requires, and a heartbeat-only read (`snapshot::pulse`) for waiting on a driver; every tab as a table and as JSON; health and the version guard; the key table; the list filter and the preview's regex search; the view state of every tab (selection, sort, filter and its matches, detail, preview with its matches, pause, mark, help), changed only by `Monitor::apply` | any terminal, window or command-line type |
| Command line | turning flags into reads (one, two for `health`, or one per `--watch` period), tap polls (`messages`), a log walk (`log`) or a gated action (`driver terminate`, waiting for the driver to stop), and printing the core's tables, JSON or messages | formatting of its own |
| Terminal | turning keys and mouse events into the core's `Key` and `Action`, opening the tap, viewer or schemas the core asks for (the Streams tab, the history picker), and drawing `Monitor::screen()` | selection, filter, search, sort or health logic |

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
