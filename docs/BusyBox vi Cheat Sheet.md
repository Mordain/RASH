# BusyBox `vi` Interactive Command Cheat Sheet

**Print reference | Normal mode unless noted | `Esc` returns to normal mode**

> BusyBox `vi` is a small Vi implementation, not Vim. Available features depend on BusyBox version and build configuration. Check `:features` (where supported) and `busybox vi --help`. Commands below assume relevant features are enabled.

## 1. Modes and essentials

| Keys | Action |
|---|---|
| `Esc` or `Ctrl-[` | Return to normal/command mode |
| `i` / `a` | Insert before / append after cursor |
| `I` / `A` | Insert at first nonblank / append at end of line |
| `o` / `O` | Open new line below / above |
| `R` | Enter overwrite/replace mode |
| `rX` | Replace character under cursor with `X` |
| `ZZ` | Save and exit |
| `:w` / `:q` | Save / quit if no unsaved changes |
| `:wq` or `:x` | Save and quit |
| `:q!` | Quit and discard unsaved changes |

## 2. Movement

| Keys | Action |
|---|---|
| `h` `j` `k` `l` | Left, down, up, right |
| `0` / `^` / `$` | Start of line / first nonblank / end of line |
| `w` / `b` / `e` | Next word / previous word / end of word |
| `W` / `B` / `E` | As above, but whitespace-delimited WORDs |
| `+` / `-` | First nonblank of next / previous line |
| `gg` / `G` | First / last line of file |
| `12G` or `12gg` | Go to line 12 |
| `12|` | Go to column 12 |
| `H` / `M` / `L` | Top / middle / bottom visible line |
| `{` / `}` | Previous / next paragraph |
| `%` | Matching `()`, `[]`, or `{}` delimiter |
| `fX` / `tX` | Find `X` on line / stop just before `X` |
| `;` / `,` | Repeat last character find forward / backward (limitations apply to `t`) |

## 3. Scrolling

| Keys | Action |
|---|---|
| `Ctrl-f` / `Ctrl-b` | Page down / page up |
| `Ctrl-d` / `Ctrl-u` | Half-page down / up |
| `Ctrl-e` / `Ctrl-y` | Scroll one line down / up |
| `z-` / `z.` | Put current line at top / middle of screen |
| `Ctrl-l` / `Ctrl-r` | Redraw screen |
| `Ctrl-g` | Refresh status information |

## 4. Editing and repetition

| Keys | Action |
|---|---|
| `x` / `X` | Delete character at / before cursor |
| `dd` / `D` | Delete current line / to end of line |
| `cc` / `C` | Change current line / to end of line |
| `s` | Substitute character, then insert |
| `J` | Join next line to current line |
| `~` | Toggle character case |
| `>>` / `<<` | Indent / unindent current line |
| `.` | Repeat last modifying command (if enabled) |
| `U` | Restore current line, subject to version/build behaviour |
| `u` | Undo, **only on builds with `FEATURE_VI_UNDO`** |
| `5x` / `3dd` / `4w` | Delete 5 characters / 3 lines / move 4 words |

**Operator + motion:** `d` delete, `c` change, `y` yank (copy), `>` indent, `<` unindent. Examples: `dw` delete to next word; `cw` change word; `d$` delete to line end; `y$` copy to line end. Some motions are not accepted by all operators.

## 5. Copy, paste, registers and marks

| Keys | Action |
|---|---|
| `yy` or `Y` | Yank current line |
| `p` / `P` | Paste after / before cursor |
| `"ayy` | Yank line into named register `a` |
| `"ap` | Paste register `a` after cursor |
| `ma` | Set mark `a` |
| `'a` | Jump to line containing mark `a` |

*Yank, paste, named registers and marks require the appropriate build features.*

## 6. Searching

| Keys | Action |
|---|---|
| `/text` + Enter | Search forward for `text` |
| `?text` + Enter | Search backward for `text` |
| `n` / `N` | Repeat search forward / backward |
| `:s/old/new/` | Replace first match on current line |
| `:s/old/new/g` | Replace all matches on current line |
| `:%s/old/new/g` | Replace matches throughout file |

Search/substitution and regular-expression support are compile-time options. **Do not assume Vim regex syntax is available.**

## 7. Colon commands (`:` then command, Enter)

| Command | Action |
|---|---|
| `:w` / `:w filename` | Write current file / write to filename |
| `:q` / `:q!` | Quit / force quit |
| `:wq` / `:x` | Write and quit |
| `:e filename` | Edit another file (unsaved changes may block) |
| `:e!` | Reload, discarding changes |
| `:r filename` | Read file into buffer |
| `:f` | Show file information |
| `:f filename` | Set current file name |
| `:12` | Jump to line 12 |
| `:.=` / `:=` | Show line number (where supported) |
| `:d` / `:3,7d` | Delete current line / lines 3–7 |
| `:y` / `:3,7y` | Yank current line / lines 3–7 |
| `:!command` | Execute a shell command |
| `:set` | Display supported runtime settings |
| `:version` / `:features` | Display version / compiled features |
| `:next` / `:prev` / `:rewind` | Navigate command-line file list (version dependent) |

**Ranges:** `.` current line; `$` last line; `%` entire file; `3,7` lines 3–7. A leading `!` on some file commands forces the action; use carefully.

## 8. Settings

| Command | Action |
|---|---|
| `:set autoindent` / `:set noautoindent` | Enable / disable automatic indentation |
| `:set ignorecase` / `:set noignorecase` | Case-insensitive / case-sensitive search |
| `:set showmatch` | Highlight/show matching bracket behaviour |
| `:set flash` | Flash rather than beep on error |
| `:set tabstop=4` | Display tab width as 4 columns |

Short names may include `ai`, `ic`, `sm`, and `fl`. Setting availability varies by build.

## 9. Remember

- **`Esc` first** if unsure what mode you are in.
- **Numbers repeat commands:** `10dd` deletes ten lines.
- **Deleted text can be pasted** with `p` or `P` if yank/put is enabled.
- **BusyBox is not Vim:** don't assume visual mode, Vim plugins, macros, or full Ex commands.
- **Undo varies by version:** older descriptions mention only `U`, while newer source includes optional `u` support.

### Sources

- [BusyBox vi tutorial, Willifix (5 June 2024)](https://www.willifix.net/blog/busybox-vi-tutorial)
- [BusyBox `vi.c` source, Bootlin 1.37.0](https://elixir.bootlin.com/busybox/1.37.0/source/editors/vi.c)

*Designed for printing in Markdown viewers. For the most accurate command set, check the BusyBox build on your own machine.*
