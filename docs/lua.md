# Lua scripting

RASH embeds Lua 5.4. Run `rash script.lua [ARGS...]`, enter
`@run script.lua [ARGS...]` in the shell, or execute source with
`rash -l 'print("hello")'`. `rash --check script.lua` checks syntax without
executing the script. UTF-8 BOMs and first-line shebangs are accepted.

Each script or `-l` invocation creates a fresh Lua state. `arg[0]` is the
script path and `arg[1]`, `arg[2]`, and so on are its arguments. For `-l`, `arg[0]` is
`<command>`. Lua uses 1-based array conventions and is case-sensitive.
`os.exit(status)` exits the script without terminating an interactive shell.
Lua runtime errors and syntax errors return a nonzero status.

## Interactive Lua

Run `rash -i` or `rash --lua-repl` to start a separate process with a persistent Lua state
and the same `rash` APIs. Globals survive between entries; a `local` belongs
only to the chunk where it is declared. `arg[0]` is `<repl>`.

Expressions display their results using Lua's `print`; prefixing an expression
with `=` is also supported. Incomplete statements or expressions continue at
the `...>` prompt. Syntax and runtime errors are reported without ending the
session. Ctrl+C cancels the current input or interrupts running Lua; Ctrl+D
exits. `os.exit(status)` exits the REPL process with that status.

`rash.run()` changes the REPL process's shell state, not the parent shell's.
The process inherits the current directory and environment and loads its
configuration, but not the parent shell's runtime aliases. As with `-l`,
it does not run `startup.lua`.
When the REPL is launched from a different RASH executable's interactive
shell, Ctrl+C during evaluation may instead return to that parent shell.

Lua scripts are not sandboxed: standard file and process APIs run with the
current user's permissions. Native C module loading is disabled by the
embedding library. `os.execute` and `io.popen` can invoke a system shell.
Use `@status` in the shell to display the embedded Lua language version and
other process and scripting details.

## RASH functions

- `rash.run(command)`: run a RASH shell command in the current shell and return
  its exit status. Shell built-ins, pipelines, and aliases are available; shell
  state changes persist. When the script itself is a pipeline stage, it runs in
  a separate RASH process, so those changes remain in that process. The command
  uses RASH's normal string parsing.
- `rash.exec(program, arguments)`: synchronously run an external program with
  an array of string arguments, without a system shell. Standard input, output,
  and error are inherited; output is not captured. Returns the process status
  and raises an error if the process cannot be started.
- `rash.executable`: path of the running RASH program, for use with
  `rash.exec` to run another script.
- `rash.match(pattern, text)`: search with a Rust regular expression. Recently
  used patterns are cached for the Lua invocation.
- `rash.list_files(directory, recursive)` and `rash.file_info(path)`: list
  files and inspect file metadata. Metadata fields are `name`, `path`, `size`,
  `modified`, and `attributes`.
- `rash.which(command)`: find an executable on PATH or return `nil`.
- `rash.read_dir(directory)`: return the directory's absolute path and an array
  of its files and subdirectories, each with `name`, `dir`, `link`, `size`, and
  `mtime` (seconds since the Unix epoch, or 0 if unavailable).
- `rash.read_key()`: wait for one key in a terminal. Returns the typed
  character, `ctrl-x`, `resize` (Windows only), or a key name: `up`, `down`,
  `left`, `right`, `home`, `end`, `pageup`, `pagedown`, `insert`, `delete`,
  `backspace`, `tab`, `enter`, `escape`, `f1` to `f12`, or `shift-f6`.
- `rash.write(text)`: write UTF-8 text to standard output and flush it.
- `rash.gfx`: minimal graphics using a [raylib](https://www.raylib.com/) 5
  shared library, loaded only when `gfx.run` is called. See
  [Graphics](#graphics).
- `rash.spawn(command, ...)`: start a child with standard streams disconnected
  and return its PID. `rash.terminate(pid)` stops and waits for a child started
  by the same Lua invocation. These children are separate from shell jobs.
- `rash.sleep(seconds)`, `rash.timer()`, `rash.random()`,
  `rash.random(minimum, maximum)`, `rash.seed_random(seed)`, and
  `rash.enable_ansi()` provide timing, random, and terminal helpers. Integer
  random bounds are inclusive.
- `rash.terminal_size()` returns the output terminal's width and height in
  character cells, or two `nil` values when its dimensions are unavailable.
  Terminal query errors are reported as Lua errors.
- `rash.parse_options(arguments, specifications)` parses an argument array.
  Each specification is `{name, short, long, kind, default}`; `kind` is `int`,
  `str`, or `flag`. Use `false` as an absent default where needed; array tables
  must not contain `nil` holes.
- `rash.json_encode(value)` and `rash.json_decode(text)` convert JSON.
  JSON null is represented by `rash.null`, not Lua `nil`; decoded empty arrays
  retain their array identity. JSON integers outside Lua's integer range decode
  as big integers, which cannot currently be passed back to `rash.json_encode`.
- `rash.bigint(integer_or_string)` creates an arbitrary-precision integer.
  It supports `+`, `-`, `*`, `//`, `%`, unary `-`, comparisons, and `tostring`.
  Construct both operands as big integers for equality comparisons. Lua's
  ordinary numbers do not automatically become arbitrary-precision integers.

Explicit script paths are interpreted as Lua regardless of extension, except
`.bas` files, which are rejected. Direct shell invocation finds `.lua` files
with or without the extension in the current directory or on `PATH`. `@run`
also adds `.lua` when no file has the exact name, but does not search `PATH`.
Interactive startup runs
`startup.lua` from the configuration directory if it exists.
Existing `startup.bas` files are not changed or run.

## Graphics

`rash.gfx` loads a [raylib 5](https://www.raylib.com/) shared library the first
time `gfx.run` is called. It uses the file named by `RASH_RAYLIB`, then by
`shell.raylib` in `config.toml`, otherwise `raylib.dll`
(`libraylib.so`/`.dylib` elsewhere) next to the `rash` executable or on PATH.
The current directory is not searched on Windows. A configured path is passed to
child processes as `RASH_RAYLIB`.

- `rash.gfx.run { draw = fn, update = fn, width = 800, height = 600,
  title = "RASH", fps = 60 }`: open a window and run until it is closed or
  Escape is pressed. Only `draw` is required. Each frame calls `update(dt)`,
  with the elapsed seconds, then `draw()`.
- `rash.gfx.clear(r, g, b)`: fill the window.
- `rash.gfx.cube { size = 2, position = {x, y, z}, rotation = {x, y, z},
  color = {r, g, b}, faces = {...}, edges = {r, g, b} }`: draw a cube seen by
  a fixed camera. Rotation is in degrees. `faces` gives six colours (front,
  back, left, right, top, bottom) and overrides `color`; `edges` adds an
  outline. All fields are optional.
- `rash.gfx.text(text, x, y, size, r, g, b)`: draw text at pixel coordinates.
- `rash.gfx.image(pixels, width, height, x = 0, y = 0, scale = 1)`: draw an
  image from a string of `width * height * 3` bytes, in rows of red, green and
  blue values.
- `rash.gfx.mouse()`: pointer position as `x, y`. `rash.gfx.wheel()`: wheel
  movement this frame. `rash.gfx.mouse_pressed(button)`: whether `"left"`,
  `"right"`, or `"middle"` was pressed this frame.
- `rash.gfx.key_pressed(name)`: whether a key was pressed this frame. Names
  are a letter, a digit, `space`, `enter`, `up`, `down`, `left`, or `right`.
- `rash.gfx.load_image(path)`: decode a still image without opening a window.
  Built-in decoders are tried first, then the Windows codecs. The result has
  `width`, `height`, and `decoder` fields. Errors are raised.
- `rash.gfx.draw_image(image, x, y, scale)`: draw a loaded image. Images wider
  or taller than 8192 pixels are stored at reduced resolution.
- `rash.gfx.image_formats()`: `{builtin = {...}, system = {...}}`, the file
  extensions that can be decoded. `system` depends on the installed codecs.
- `rash.gfx.available()`: whether the raylib library file is installed. It is
  not loaded.
- `rash.gfx.mouse_down(button)`: whether a mouse button is being held.

Colour components are integers from 0 to 255. `clear`, `cube`, `text`, `image`,
and `draw_image` work only inside `draw`; input functions work in `update` or
`draw` while the window is open.
