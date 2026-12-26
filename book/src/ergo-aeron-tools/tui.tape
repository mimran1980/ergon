# Re-record tui.gif (needs vhs; ttyd and ffmpeg come with it). From the repository root:
#
#   cargo build -p ergo-aeron-tools --bin ergo-aeron-tools --example fixture_driver
#   vhs book/src/ergo-aeron-tools/tui.tape
#
# The recording runs in a new directory under /tmp with copies of the binaries
# and the schema, so no path of this machine is on screen.

Output book/src/ergo-aeron-tools/tui.gif

Set Shell bash
Set FontSize 18
Set Width 1200
Set Height 720
Set Padding 12
Set Framerate 10
Set TypingSpeed 40ms

Hide
Type `repo=$PWD; d=$(mktemp -d /tmp/ergo-demo.XXXXXX)`
Enter
Type `cp "$repo/target/debug/ergo-aeron-tools" "$repo/target/debug/examples/fixture_driver" "$repo/sbe/tests/fixtures/schemas/car.xml" "$d" && cd "$d"`
Enter
Type `export HOME="$d" PATH="$d:$PATH" PS1='$ '; ./fixture_driver aeron >driver.log 2>&1 &`
Enter
Sleep 8s
Type "clear"
Enter
Show

Type "ergo-aeron-tools --aeron-dir aeron --schema car.xml --no-history --tab streams"
Sleep 500ms
Enter
# Streams: stream 1001 is held back by its subscriber; 1002 moves.
Sleep 4s
Enter
Sleep 4s
Type "q"

# Counters, with what each one means.
Type "gT"
Sleep 2s
Type "/sub-pos"
Enter
Sleep 2s
Enter
Sleep 5s
Type "q"
Sleep 500ms

# Errors: the refused endpoint.
Tab
Sleep 500ms
Tab
Sleep 2s
Enter
Sleep 4s
Type "q"

# Messages of stream 1002, decoded with the schema.
Tab
Tab
Tab
Sleep 1s
Type "w"
Sleep 2s
Down
Sleep 1s
Enter
Sleep 3s
Enter
Sleep 4s
Type "q"
Sleep 500ms

# Help.
Type "?"
Sleep 4s
Type "q"
Sleep 500ms
Type "q"
Sleep 1s

Hide
Type "kill -INT %1; wait"
Enter
Sleep 2s
