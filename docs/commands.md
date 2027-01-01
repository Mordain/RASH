# Command reference

Commands are split into tokens using `shlex`-compatible quoting. Resolution
expands an alias first, then checks prefixed built-ins, Lua scripts, BusyBox
applets, and external commands, in that order. Aliases expand once and may
override any command name, including a prefixed built-in. Built-ins require an
`@` prefix in both direct commands and pipelines. An unknown prefixed name is
an error; use an explicit path such as `./@tool` to invoke an external file
beginning with `@`. Existing shell commands, aliases, startup scripts and saved
history using unprefixed built-ins must be updated.

Lua scripts can be entered with or without `.lua`. For a bare command name,
RASH searches the current directory first, then `[shell].lua_dir`,
then directories on `PATH`, before trying BusyBox or external commands.
By default the Lua directory is `../../examples` relative to the executable's
directory. Set `lua_dir` to a non-empty folder path in `config.toml` to override
it; a relative setting is relative to the configuration directory. Explicit
paths and `@run` do not search this folder. A Lua script that starts and fails is
not retried as another command.
External programs are searched for on `PATH` and inherit the environment. If
starting a command fails because it was not found on Windows, RASH searches the
current directory and `PATH` with `.bat`, `.cmd`, `.com`, then `.exe` appended,
in that extension order. An explicit path searches only its own directory.
Names already ending in one of these extensions are not extended again.
Existing commands take precedence; a command that starts and exits unsuccessfully
is not retried. Windows batch files run through the system command interpreter;
other programs run directly without an implicit system shell.

When BusyBox is available, its installed applets take precedence over matching
external programs, unless an alias or Lua script matches first.
Applet availability is read from `busybox --list`; missing applets continue to
use the normal RASH or external-command behavior. Set `[shell].busybox` in
`config.toml` to a binary path to select a different executable, or `false` to
disable BusyBox integration. The default is to search `PATH` for `busybox`.
External commands run attached to the terminal when launched directly from an
interactive terminal, allowing BusyBox `vi`, Rust-built programs, and other
interactive programs to display and update output while they run.
Command arguments support basic filename expansion: `*` matches zero or more
characters, and `?` matches exactly one character. Matches are sorted; when a
pattern matches nothing, it is passed through unchanged.

| Command | Behaviour |
| --- | --- |
| `@CD [PATH]` | Change directory; no path selects the home directory. |
| `@PWD` | Print current directory. |
| `@SET [NAME=VALUE]` | Set a session environment variable, or list variables with no arguments. |
| `@UNSET NAME...` | Remove environment variables. |
| `@ENV` | List environment variables. |
| `@CONFIG [SETTING]` | Show config paths, authors, and active shell/runtime settings; optionally select one setting. |
| `@STATUS` | Show process, application, build and Lua runtime information, and sampled resident code/data memory. |
| `@RUN FILE[.lua] [ARGS...]` | Execute a Lua script and pass optional arguments in `arg`. `.lua` is added when no file has the exact name. |
| `@HISTORY [search|prefix|fuzzy QUERY]` | Display/search stored commands with numeric event IDs. |
| `@HISTORY off/on/clear/import/export` | Control or transfer history. |
| `!ID`, `!!`, `!PREFIX` | Replay a numbered entry, the latest entry, or the latest command starting with a prefix. |
| `@ALIAS [NAME=COMMAND]` | List current aliases in name order, or define a session alias; an empty command removes the alias. |
| `@HELP [COMMAND]` | Display built-in command help. |
| `@JOBS [-l]` | Print the number of tracked jobs, or their process IDs with `-l`. |
| `@WAIT [PID...]` | Wait for the specified tracked jobs, or all tracked jobs if no IDs are supplied. |
| `@WATCH [-n SEC] COMMAND [ARGS...]` | Repeat a command, waiting SEC seconds between runs (default: 2). |
| `@KILL PID` | Forcibly terminate a tracked job. |
| `@EXIT [STATUS]` | Exit the interactive shell. |

`CAT`, `CLEAR`, `COPY`, `DELETE`, `DIR`, `ECHO`, `LS`, `MKDIR`, `MOVE`, `RENAME`,
`RMDIR`, `TYPE`, and `WHICH` are not RASH built-ins; they resolve to BusyBox applets
or external executables when available.

`@STATUS` reports the Rust compiler version and target recorded at build time.
Its linker driver is determined by a build-time rustc probe using Cargo's target,
configured linker and Rust flags. It is not necessarily the downstream linker
invoked by a driver such as GCC, and final-invocation overrides or compiler
wrappers may differ from the probe. If the probe fails, it reports unavailable.

The `raylib library` line names the file `rash.gfx` would load, found at run
time through `RASH_RAYLIB`, `shell.raylib` in `config.toml`, the executable's
directory and PATH. The file is
only read, never loaded or initialised. On Windows the version comes from the
DLL's version resource; elsewhere from the versioned file name, such as
`libraylib.so.5.5.0`. Where the library is left to the system loader's own
search, the version is reported as unknown.

Use `@SET NAME="value with spaces"` for values containing spaces. `@SET NAME=`
sets an empty value. Changes apply to the current RASH process and commands it
launches; they do not change the parent process or persist across sessions.
The `@SET` listing can be piped or redirected.

An empty or malformed alias loaded from configuration is reported as an error
when invoked.

`@JOBS -l` prints one process ID per line, including jobs that have finished but
have not yet been collected with `@WAIT`. `@WAIT` removes jobs it successfully
waits for, reports failed child exits, and returns the first nonzero exit code
in the order waited (or 1 if no exit code is available). Invalid or duplicate
IDs are rejected, and an unknown ID or wait error is reported. A job that
cannot be waited for remains tracked. Interrupting `@WAIT` returns 130 and
leaves the current and remaining jobs tracked. `@KILL` accepts exactly one
tracked process ID, reports termination errors and jobs that already exited,
and leaves the job tracked so `@WAIT` can collect it. Neither command targets
processes outside the current shell's jobs.

`@watch` runs immediately, then waits the specified positive number of seconds
after each run, even if the command fails. Fractional seconds are accepted.
Press Ctrl+C to stop. It runs commands in the current shell, so their state
changes persist; `@exit` exits the shell. Pass a whole quoted command to repeat
a pipeline or chain, for example `@watch -n 1 '@pwd; @status'`.
To run a single executable whose path contains spaces, quote the path within
that command string, for example `@watch '"my program.exe"'`. Nested watches
are not supported. The watch itself cannot be a pipeline stage or use output
redirection.

`@STATUS` reports the RASH version, Lua language version from the embedded
runtime, and scripting availability and trust boundaries. It measures resident
memory for the whole process, including Lua, on Windows and Linux. Code is memory in
executable pages, including shared libraries; data is all other resident pages,
including heaps, stacks, and non-executable mappings. These are sampled page
counts, not executable file size or total allocated virtual memory, and can
change while being measured. Other platforms report that the measurement is
unavailable.

Text operators: `|`, `>`, and `>>`. Commands and pipelines may be chained with
`;` (always run the next command), `&&` (run it after success), and `||` (run
it after failure). Pipelines bind more tightly than these operators; `&&` and
`||` have equal precedence and associate left to right. A trailing `;` is
allowed. Quoted or escaped operators are literal, and the chain returns the
status of the last command executed. An interrupt stops the remaining chain.
An interactive chain is recorded as one history entry, subject to history controls.
Lua scripts can be pipeline stages as `file`, `file.lua` or `@run file.lua`. Each Lua
stage runs in a separate RASH process with inherited environment, working
directory, and aliases; its shell-state changes do not affect the parent.
Output built-ins stream their output into pipelines.

Input and standard-error redirection are not yet supported. A single external
command may be backgrounded with `&`; background jobs with output redirection
are not supported.

