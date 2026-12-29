# Implemented and unverified capabilities

The project is an executable initial release and does not claim every item in
the full RASH Shell wishlist.

## Implemented

- Installable Rust package, `rash` entry point, CLI help, version, `-c`,
  Lua 5.4 `-l`, Lua script execution, and syntax-check mode.
- UTF-8/BOM and CRLF script reading, first-line shebang handling, script args,
  and interpreter exit-code propagation.
- Common filesystem/environment/history built-ins and direct external process
  execution.
- Native external-process text pipelines, common input/output redirections,
  single-process background jobs, Tab completion for built-ins, PATH commands,
  scripts, paths, and variables, persistent Up/Down history navigation, SQLite
  history, TOML settings, prompt fields, and startup scripts.

## Not implemented or not yet verified

- Windows `.lua` file associations are not installed. Windows
  shebangs are not natively executable; use `rash script.lua`.
- Windows, macOS, and Linux CI matrix validation has not been run here.
- Structured data pipelines, debug breakpoints/stepping, terminal syntax coloring,
  reverse/fuzzy interactive history search, and configurable themes are absent.
- `&` applies to one external command only. Job control does not implement
  terminal foreground process groups. Only output built-ins can be pipeline
  stages. Lua pipeline stages run in separate processes, so their shell-state
  changes do not affect the parent. Lua scripts still cannot use standalone
  output redirection.
- Configuration alias expansion is simple token-prefix replacement; aliases
  and shell functions are not persisted from interactive command entry.
- Lua `--check` checks syntax but does not execute scripts or validate runtime
  behavior or embedded shell commands. `rash.terminate` forcibly stops owned child processes.
- Lua runs in a fresh state for each invocation. Its native C module loading is
  disabled by the embedding library, but Lua scripts are not sandboxed.
  `rash.exec` inherits standard streams and does not capture output.
- Benchmarks are illustrative and do not constitute published cross-platform
  performance guarantees.

Scripts, commands, and startup configuration are not sandboxed.

