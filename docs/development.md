# Development guide

## Layout

- `src/main.rs`: argument parsing and command-line entry point.
- `src/shell.rs`: command dispatch, built-ins, processes, REPL, and config.
- `src/lua.rs`: Lua 5.4 embedding and RASH's Lua API.
- `src/services.rs`: language-independent helpers and per-script service state.
- `src/history.rs`: SQLite-backed command history.
- `src/formatting.rs`: prompt and string field expansion.
- `tests/`: Rust integration and unit tests.
- `examples/`: Lua programs.
- `benchmarks/rash.rs`: local startup and execution measurements.

## Test and run

Rust stable, Cargo, and a working C compiler for the vendored Lua runtime are
required.

```text
cargo test
cargo fmt --check
rash --check examples/hello.lua
rash examples/hello.lua
```

Shell unit tests isolate config and history under temporary directories. Each CLI
integration-test subprocess uses a temporary `RASH_CONFIG_DIR`, inherited by
its child processes, so it does not read or write personal configuration or
history. The integration tests do not start the interactive shell.
The shell unit tests also exercise the REPL in an isolated pseudo-terminal,
covering Ctrl+C recovery and command and path completion. Windows requires
ConPTY support.

## Design constraints

Run external programs with argument arrays unless the caller explicitly requests
shell command parsing. Each Lua invocation has its own random generator,
child-process registry, and regex cache; interactive interrupts propagate to
the running Lua script.

## Cross-platform checks

The suite should run on Windows, Linux, and macOS. Direct OS shebang execution
is only available on Unix-like systems and must be checked there with an
installed `rash` executable and an executable `.lua` file. On Windows,
exercise scripts through `rash file.lua`.
Do not describe untested platform behavior as verified.

