# RASH Shell

RASH is a Rust command shell with Lua 5.4 scripting.
It is built with Cargo and provides native cross-platform binaries.

> **Current scope:** This is a functional first release focused on the CLI,
> Lua scripting, built-ins, native processes,
> text pipelines, persistent history, configuration, and Unix shebang
> launching. It is not a full Bash/PowerShell replacement. Debugger stepping,
> full structured pipelines, complete Windows
> job control, fuzzy interactive history UI, syntax coloring, shell functions,
> and a full standard library are not implemented. See
> [docs/limitations.md](docs/limitations.md) for verified boundaries.

## Install and launch

From a checkout:

```text
cargo build --release
target\release\rash.exe --version
target\release\rash.exe
```

For a portable, non-installed invocation from the source directory:

```text
cargo run -- --help
cargo run -- examples/hello.lua
```

Supported CLI forms:

```text
rash
rash script.lua arg1 arg2
rash -c "echo hello"
rash -l 'print("hello")'
rash -i
rash --lua-repl
rash --check script.lua
rash --version
```

`-l` executes Lua source; `-c` executes a shell command. Explicit script paths
are interpreted as Lua regardless of extension, except `.bas` files, which
are rejected. Each script or `-l` invocation has a fresh Lua state.
`-i` or `--lua-repl` starts a separate interactive process that retains Lua globals
until it exits. `--check` compiles a Lua script without running it.

## Shebang scripts

On Unix-like systems, install the package into the environment used by
`/usr/bin/env`, then:

```lua
#!/usr/bin/env rash
print("Hello, World!")
```

Save as `hello.lua`, run `chmod +x hello.lua`, and launch `./hello.lua`.
Explicit interpreter paths work by placing the path after `#!`. The interpreter
ignores the first-line shebang, reads UTF-8 (including a BOM), and accepts LF or
CRLF. Lua arguments are available as `arg[1]`, `arg[2]`, etc.; `arg[0]`
contains the script path.

Windows does not natively execute Unix shebang lines. Run scripts with
`rash script.lua`. A Windows file
association can be configured by the user, but is not installed automatically.

## Lua quick start

```lua
local name = arg[1] or "world"
print("Hello, " .. name)

for i = 1, 3 do
    print(i)
end

local status = rash.run("@pwd")
if status ~= 0 then os.exit(status) end
```

`rash.run(command)` executes a RASH command in the current shell and returns
its status. `rash.exec(program, arguments)` runs an external program directly
with a Lua array of arguments, inherits the standard streams, and returns its
status. See [docs/lua.md](docs/lua.md) for the Lua API and examples.

Run `rash -i` or `rash --lua-repl` for an interactive Lua prompt. Expressions print their
results, and incomplete input continues on the next line. Ctrl+C cancels input
or interrupts Lua; Ctrl+D exits. Changes made through `rash.run()` stay in the
REPL process and do not change the parent shell.

## Shell basics

The interactive shell and `-c` share command parsing and dispatch:

```text
@pwd
@cd "some folder"
echo "hello" | findstr hello
@pwd && @status
@pwd || @status
@pwd; @status
@history search echo
@history prefix @cd
@history fuzzy p w d
```

Press **Ctrl+C** to interrupt the current command or cancel the current input;
the interactive shell returns to its prompt instead of exiting. Ctrl+D exits the REPL.

Press **Tab** to cycle through matching built-ins, aliases, BusyBox applets,
executables on `PATH`, local and `lua_dir` `.lua` scripts, and filesystem paths. `$NAME`
completes environment variables. Lua-directory matches are offered before PATH
commands. On Windows, completed ordinary paths
use `/` separators to avoid escaped backslashes. Use the **Up** and **Down**
arrow keys to browse persisted command history and
press Enter to run the recalled command. `@history` displays entries oldest
first with numeric IDs;
`!ID` replays that entry, `!!` repeats the latest command, and `!PREFIX`
repeats the latest command starting with that prefix. **Left** and **Right**
move the edit cursor; **Home** and **End** jump to the command's beginning and
end.

Aliases resolve first, followed by built-ins, Lua scripts, BusyBox applets,
and external commands. Lua scripts can be invoked with or without `.lua` from
the current directory, the configured Lua directory, or `PATH`, in that order.
All built-ins require a leading `@`.
This is a breaking change:
update existing scripts, startup files, aliases, and recalled history commands
that invoke built-ins. Built-ins: `@CD`, `@PWD`,
`@SET`, `@UNSET`,
`@ENV`, `@CONFIG`, `@STATUS`, `@HISTORY`, `@ALIAS`, `@HELP`, `@JOBS`, `@WAIT`, `@KILL`, `@WATCH`,
`@RUN`, and `@EXIT`. `@RUN FILE.lua [ARGS...]` runs a Lua script from the
current shell. Lua scripts can use `print(...)` or `io.write(...)` for output.
The former `@print` and `@println` built-ins have been removed.
`@CONFIG` shows the shell version, working directory, prompt
template, Lua directory, configuration and startup paths and their status, history settings,
and BusyBox availability. Use `@CONFIG SHELL`, `@CONFIG CONFIGURATION`,
`@CONFIG HISTORY`, or `@CONFIG BUSYBOX` to display one section. The BusyBox
executable is shown as configured (a command name is looked up on `PATH`).
`@ALIAS` lists current aliases in name order; `@ALIAS name=` removes an alias.
`@STATUS` reports the process, RASH version, Lua runtime and scripting details,
and sampled resident code and data memory on Windows and Linux.

External command arguments follow `shlex` quoting rules. Use `|` to connect
external commands, including BusyBox applets, with streaming operating-system
pipes. `@PWD`, `@ENV`, `@SET` (listing), `@CONFIG`, `@STATUS`, `@HISTORY` (listing and
searches), `@ALIAS` (listing), `@HELP`, and `@JOBS` can also be pipeline stages;
their output is streamed. Lua scripts may also be stages, entered as `file`,
`file.lua`, or `@run file.lua`. Lua stages run in separate RASH processes: they inherit the
current environment, working directory and aliases, but their shell-state
changes do not affect the parent. Other built-ins cannot currently be pipeline
stages. The pipeline status is the last stage's status; a command
that cannot be started reports an error. A single external command may run in
the background with `&`. Use `> file` to write standard output to a file, or
`>> file` to append, including on individual pipeline stages. Output
redirection supports external commands and the output built-ins listed above.
Input and standard-error redirection,
descriptor duplication, and background jobs with redirection are not yet
supported.

Use `@JOBS -l` to list tracked background process IDs, `@WAIT [PID...]` to
collect selected jobs (or all jobs with no IDs), and `@KILL PID` to terminate a
tracked job. `@WAIT` reports failed jobs and `@KILL` reports termination errors.
Use `@watch -n 1 @status` to repeat a command every second; omit `-n` for
the default two-second interval. Press Ctrl+C to stop.

## Configuration

RASH reads optional TOML from:

* Windows: `%APPDATA%\\rash\\config.toml`
* macOS: `~/Library/Application Support/rash/config.toml`
* Linux: `$XDG_CONFIG_HOME/rash/config.toml`, or
  `~/.config/rash/config.toml`

Set `RASH_CONFIG_DIR` to an absolute directory path to override this location
on any platform. Alternatively, pass `-d DIRECTORY` (or `--config-dir DIRECTORY`) before any
script name; it also requires an absolute path and takes precedence over
`RASH_CONFIG_DIR`. The config file, startup script, and history database all
use that directory. `rash --help` displays the effective configuration
directory, including any override supplied before or after `--help`.

When BusyBox is on `PATH`, its available applets take precedence over matching
external commands, after aliases, prefixed built-ins, and Lua scripts.
Set `shell.busybox` to a binary path
to use a different BusyBox executable, or to `false` to disable this behavior.
Set `shell.lua_dir` to a folder to search for Lua commands after the current
directory and before `PATH`. By default this is `../../examples` relative to the
executable's directory. An explicit setting overrides the default; relative
settings are relative to the configuration directory. This does not affect
explicit paths or `@run`. Run `@config shell` to see the effective folder.
Set `shell.raylib` to the full path of the raylib library used by `rash.gfx`;
relative paths are relative to the configuration directory. A non-empty
`RASH_RAYLIB` environment variable takes precedence. Run `@status` to see which
library will be used.

Example:

```toml
[shell]
prompt = "{esc}[1;32m{user}{esc}[0m@{esc}[1;31m{host}{esc}[0m:{esc}[1;35m{cwd}{esc}[0m [{status}]$ "
busybox = "busybox"
# lua_dir = "scripts"
# raylib = 'C:\tools\raylib\lib\raylib.dll'

[history]
enabled = true
limit = 10000

[environment]
MY_SETTING = "value"
```

ANSI prompt colors are rendered when the terminal supports them; otherwise the
prompt is displayed without colors.

Available prompt fields: `user`, `host`, `cwd`, `status`,
`venv`, plus control characters `{esc}` (ASCII 27), `{tab}` (ASCII 9), `{b}`
(backspace, ASCII 8), and `{nl}` (the platform newline: CRLF on Windows, LF on
Unix-like systems). These fields also expand in shell
command arguments, not just in the prompt. The `status` field currently expands
to `0`; `date` and `time` fields are not implemented. On interactive startup,
RASH runs `startup.lua` from the configuration directory if it exists.
Existing `startup.bas` files are left untouched but are not run. Startup scripts
execute with the user's permissions.

History is stored in SQLite in the same configuration directory. Run
`@history off` to stop recording for the current session and `@history on` to
resume, `@history clear` to clear entries, or `@history export FILE` /
`@history import FILE` to transfer commands. Import requires recording to be
enabled. When recording a command, exact duplicates are condensed to their most
recent occurrence. History stores command text, timestamps, working directories,
and statuses; do not enter secrets unless recording is disabled. The earlier
`history.bin` file is left untouched and is not imported automatically.

## Example: Analog clock

Run `@run examples/analog_clock.lua` in RASH for a live local-time clock. It
adapts to terminal resizing; press Ctrl+C to stop. When output is redirected,
it prints one clock frame at a default size.

## Example: Two-panel file manager

Run `@run examples/mc.lua [LEFT_DIR [RIGHT_DIR]]` for a Midnight Commander
style file manager. It requires BusyBox and an interactive terminal.
Use `@run examples/mc.lua --help` (or `-h`) to display its options and keys.

| Key | Action |
| --- | --- |
| Tab | Switch panels |
| Up, Down, PageUp, PageDown, Home, End | Move the cursor |
| Enter, Backspace | Open a directory, go to the parent |
| g | Go to a path or drive, such as `D:` |
| F1 | Choose the active panel's sort order |
| F3 | View the file or list the directory |
| F4 | Edit the file |
| F5, F6 | Copy or move to the other panel's directory |
| Shift-F6 | Rename the selected item in its directory |
| F7, F8 | Create a directory, delete |
| F10 or q | Quit |

After F1, press `n` (name), `e` (extension), `s` (size), `t` (modify time) or
`u` (unsorted). The capital letter gives the reverse order, `r` reverses the
current order, and Esc cancels. Directories are listed first except when
unsorted.

The digits 1, 3 to 8 and 0 also work where a terminal reserves function keys.
Choose an editor with `--editor COMMAND` or the `MC_EDITOR` environment
variable (for example `@set MC_EDITOR="code --wait"`); the default is BusyBox
`vi`. On Windows, BusyBox operations on non-ASCII paths are refused because
BusyBox can act on the wrong files.
For renaming, edit the prefilled name with Left/Right, Home/End and
Backspace/Delete; Ctrl+U clears it and Esc cancels.
Existing files require overwrite confirmation; directories and links are not
overwritten.

The F3 viewer picks a converter from the file's content and extension. When
raylib is installed, Enter or F3 on an image type that `iv.lua` supports opens
[examples/iv.lua](examples/iv.lua) instead; this takes priority over the other
converters. BusyBox
covers text, hex, ZIP-based files (including Office and EPUB), tar and
compressed archives, and printable strings from binaries. These programs on
`PATH` improve other formats when present:

| Files | Programs |
| --- | --- |
| PDF, documents | `pdftotext`, `pandoc`, `antiword`, `catdoc`, `xls2csv` |
| Images, audio, video | `chafa`, `exiftool`, `ffprobe`, `magick` |
| 7z, RAR, ISO | `7z`, `unrar`, `tar` |
| Executables, classes, certificates | `objdump`, `readelf`, `javap`, `openssl` |
| SQLite databases | `sqlite3` |

Control sequences in the output are removed or replaced before display. Output
is limited to 1 MiB. In the viewer, `x` toggles hex and `q`, Esc or F3 returns.
Converters parse the file's contents, so keep them up to date when viewing
untrusted files.

## Example: Game of Life

Run `rash examples/game_of_life.lua examples/life_files/20cQuadratic.rle` to
load a pattern, or specify it with `-f FILE`. Unspecified dimensions use the
terminal size at startup, reserving rows for status. Without a detectable
terminal, they default to 78 by 20. The field grows beyond these defaults if
needed for the pattern and its offset, even if it exceeds the screen. Explicit
`-w` and `-H` dimensions are respected and must be large enough for the pattern.

## Example: BSP dungeon generator

Run `rash examples/bsp_dungeon.lua --width 60 --height 20 --seed 42`
to generate a text dungeon. The script recursively splits the map into a binary
partition tree, places one room in each leaf, then connects the representative
room centers at every pair of sibling subtrees with an L-shaped corridor.
Because each subtree is connected before its sibling connector is carved, this
recursion guarantees all rooms are reachable. Use `--help` to list dimensions,
minimum partition size, and seed options.

## Example: Rotating cube

Run `@run examples/rotating_cube.lua` to open a window showing a spinning,
six-coloured cube. Press Escape or close the window to quit. This needs a
[raylib 5](https://github.com/raysan5/raylib/releases) shared library (on
Windows, `raylib.dll` from `raylib-5.5_win64_mingw-w64.zip` or the MSVC zip)
next to the `rash` executable, on PATH, or named by `RASH_RAYLIB`. The
[graphics API](docs/lua.md#graphics) is described separately.

## Example: Mandelbrot zoomer

Run `@run examples/mandelbrot.lua` to explore the Mandelbrot set. Use the mouse
wheel or left/right click to zoom, the left/right arrows to pan, the up/down
arrows to change detail, R to reset, and Escape to quit. The picture sharpens
progressively after each change. It needs raylib, as above. Deep zooms are
limited by double-precision numbers.

## Example: Image viewer

Run `@run examples/iv.lua FILE` (or a directory) to view images. Left/right
arrows browse the directory, the mouse wheel zooms, dragging pans, F fits, 1
shows actual size, and Escape quits. `@run examples/iv.lua --help` lists the
formats available on your computer. It needs raylib, as above.

Common formats are decoded by RASH; on Windows, installed system codecs add
others such as HEIC, AVIF, and camera RAW. For anything else the viewer uses
`rsvg-convert`, `djxl`, `heif-dec`, `dcraw_emu`, ImageMagick, Inkscape, or
FFmpeg if found on PATH. These programs parse the file you open, so keep them
up to date and be careful with untrusted files.

## Security and trust

Scripts and startup files run with the current operating-system user's
permissions. RASH is **not a sandbox**. Only run scripts you trust. External
commands invoked by `rash.exec` use an argument array without an implicit
system shell. Lua's standard `os.execute` and `io.popen` may invoke a system
shell; use them only with trusted input.

## Development

```text
cargo test
rash --check examples/hello.lua
rash examples/hello.lua
rash examples/pi_digits.lua 10
rash examples/quicksort.lua 100
rash examples/sieve.lua 1624
rash examples/file_report.lua . --recursive
rash examples/game_of_life.lua -w 78 -H 20 -g 500
rash examples/bsp_dungeon.lua --width 60 --height 20 --seed 42
```

See [docs/lua.md](docs/lua.md),
[docs/commands.md](docs/commands.md), [docs/development.md](docs/development.md), and
[docs/limitations.md](docs/limitations.md).

