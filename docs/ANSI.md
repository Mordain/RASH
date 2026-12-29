# ANSI Escape Codes Reference

A practical reference for **ANSI terminal colours, text styles, 256-colour palettes, and 24-bit RGB true colour**, with examples in Bash, Python, JavaScript, and C.

## Contents

- [Escape sequence syntax](#escape-sequence-syntax)
- [Standard colours](#standard-colours)
- [Text styles](#text-styles)
- [Bright colours](#bright-colours)
- [256-colour mode](#256-colour-mode)
- [24-bit true colour](#24-bit-true-colour)
- [Programming examples](#programming-examples)
- [Quick reference](#quick-reference)
- [Compatibility and best practices](#compatibility-and-best-practices)

## Escape sequence syntax

ANSI **Select Graphic Rendition (SGR)** sequences use the form:

```text
ESC[<code>m
```

`ESC` is the escape character (ASCII 27, hexadecimal `0x1B`). Common string representations are `\033` and `\x1b`; some shells also support `\e`.

For example, `\033[31m` selects red foreground text and `\033[0m` resets formatting. Combine attributes with semicolons, as in `\033[1;4;31m` (bold, underlined, red).

> **Note:** The exact notation for an escape character depends on the programming language or shell. These are string-literal representations, not literal characters to type directly into a terminal.

## Standard colours

| Colour | Foreground | Background |
|---|---:|---:|
| Black | 30 | 40 |
| Red | 31 | 41 |
| Green | 32 | 42 |
| Yellow | 33 | 43 |
| Blue | 34 | 44 |
| Magenta | 35 | 45 |
| Cyan | 36 | 46 |
| White | 37 | 47 |

Examples:

```text
\033[31m       Red foreground
\033[44m       Blue background
\033[37;44m    White foreground on blue background
\033[0m        Reset all formatting
```

## Text styles

| Code | Effect |
|---:|---|
| 0 | Reset all formatting |
| 1 | Bold / increased intensity |
| 2 | Dim / faint |
| 3 | Italic |
| 4 | Underline |
| 5 | Slow blink |
| 7 | Reverse foreground and background |
| 8 | Conceal / hidden |
| 9 | Strikethrough |
| 22 | Normal intensity (bold and dim off) |
| 23 | Italic off |
| 24 | Underline off |
| 25 | Blink off |
| 27 | Reverse off |
| 28 | Conceal off |
| 29 | Strikethrough off |
| 39 | Default foreground colour |
| 49 | Default background colour |

Combine codes with semicolons:

```text
\033[1;4;31mBold, underlined red text\033[0m
```

Here `1` means bold, `4` means underline, `31` means red foreground, and `0` resets the formatting.

## Bright colours

| Colour | Bright foreground | Bright background |
|---|---:|---:|
| Black / gray | 90 | 100 |
| Red | 91 | 101 |
| Green | 92 | 102 |
| Yellow | 93 | 103 |
| Blue | 94 | 104 |
| Magenta | 95 | 105 |
| Cyan | 96 | 106 |
| White | 97 | 107 |

```text
\033[91m       Bright red foreground
\033[104m      Bright blue background
\033[97;104m   Bright white on bright blue
```

## 256-colour mode

Use a colour index `N` from **0 to 255**:

```text
\033[38;5;Nm    Foreground colour N
\033[48;5;Nm    Background colour N
```

| Index range | Palette |
|---|---|
| 0–15 | Standard and bright colours |
| 16–231 | 6 × 6 × 6 colour cube |
| 232–255 | Grayscale ramp |

```bash
printf '\033[38;5;208mOrange-like text\033[0m\n'
printf '\033[48;5;25mBlue background\033[0m\n'
```

## 24-bit true colour

True colour specifies red, green, and blue components individually, each in the range **0–255**, for up to **16,777,216 RGB colours**.

```text
\033[38;2;R;G;Bm    RGB foreground
\033[48;2;R;G;Bm    RGB background
```

For example, orange is RGB `(255, 128, 0)`:

```bash
printf '\033[38;2;255;128;0mOrange text\033[0m\n'
printf '\033[48;2;20;40;80mCustom background\033[0m\n'
```

True-colour support depends on the terminal and environment.

## Programming examples

### Bash

```bash
#!/usr/bin/env bash
printf '\033[31mRed text\033[0m\n'
printf '\033[1;32mBold green text\033[0m\n'
printf '\033[44;97mBright white text on blue\033[0m\n'
```

Prefer `printf` over `echo -e` for more portable escape handling.

### Rust

```python
print("\033[31mRed text\033[0m")
print("\033[1;32mBold green text\033[0m")
print("\033[44;97mBright white text on blue\033[0m")
```

### JavaScript / Node.js

```javascript
console.log("\x1b[31mRed text\x1b[0m");
console.log("\x1b[1;32mBold green text\x1b[0m");
console.log("\x1b[44;97mBright white text on blue\x1b[0m");
```

### C

```c
#include <stdio.h>

int main(void) {
    printf("\033[31mRed text\033[0m\n");
    printf("\033[1;32mBold green text\033[0m\n");
    printf("\033[44;97mBright white text on blue\033[0m\n");
    return 0;
}
```

## Quick reference

| Purpose | Sequence |
|---|---|
| Reset | `\033[0m` |
| Bold | `\033[1m` |
| Underline | `\033[4m` |
| Red | `\033[31m` |
| Green | `\033[32m` |
| Yellow | `\033[33m` |
| Blue | `\033[34m` |
| Magenta | `\033[35m` |
| Cyan | `\033[36m` |
| White | `\033[37m` |
| 256-colour foreground | `\033[38;5;Nm` |
| 256-colour background | `\033[48;5;Nm` |
| RGB foreground | `\033[38;2;R;G;Bm` |
| RGB background | `\033[48;2;R;G;Bm` |

`N` is a palette index (0–255); `R`, `G`, and `B` are colour components (0–255).

## Compatibility and best practices

1. **Reset after coloured output:** Append `\033[0m` so styles do not leak into subsequent text.
2. **Check terminal support:** Italics, blinking, concealment, and true colour are not universal.
3. **Expect palette differences:** Standard and bright colours can vary with terminal themes.
4. **Use SGR sequences only where supported:** They control terminal display, not plain-text file formatting.
5. **Windows compatibility:** Modern Windows terminals generally support ANSI sequences. Some older console applications need virtual terminal processing enabled.
6. **Combine attributes:** Separate SGR parameters with semicolons, such as `\033[1;32m`.

Recommended pattern:

```text
\033[<attributes>mYour text\033[0m
```

Example:

```text
\033[1;32mSuccess!\033[0m
```

This prints bold green text in a compatible terminal and then restores default formatting.
