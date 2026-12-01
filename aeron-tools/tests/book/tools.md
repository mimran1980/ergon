| Command | Aeron 1.54.3 tool | Access | Needs `--confirm` | What it does |
|---|---|---|---|---|
| `log` | LogInspector | Read | no | one stream's log file as it lies (metadata, term tails, every frame header and its payload), read with no client; also a log file given by path |
| `driver terminate` | DriverTool terminate | Write | the driver PID@START_MS | asks the driver to stop, through its CnC file; the driver's termination validator decides, and Aeron's default denies |
