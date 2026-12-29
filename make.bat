@echo off
goto start

error: linker `link.exe` not found

This is a Windows Rust toolchain setup problem, not an error in our RASH source code.
Your Rust installation is targeting MSVC, but Windows cannot find Microsoft's link.exe linker. 
The MSVC toolchain requires Microsoft's C++ build tools.

You have two options.

Option 1: Install Microsoft C++ Build Tools (fuck no, it's huge, ugly and a pain in ass to configure)

Option 2: Use the GNU toolchain instead (slightly larger code produced, it just works)

Rust supports a GNU Windows toolchain that uses the MinGW toolchain rather than Microsoft's MSVC linker.

Install it:

rustup toolchain install stable-gnu
rustup default stable-gnu


If you have MSYS2's MinGW-w64 GCC toolchain installed, ensure its bin directory is available in your PATH.
For example, with MSYS2 UCRT64: set PATH=C:\msys64\ucrt64\bin;%PATH%

Then build RASH using GNU:

cargo +stable-x86_64-pc-windows-gnu build --release

This selects GNU for this build without changing your default Rust toolchain.


:start
cargo build --release

