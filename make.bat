@echo off

goto start

error: linker `link.exe` not found

This is a Windows Rust toolchain setup problem, not an error in our RASH source code.
Your Rust installation is targeting MSVC, but Windows cannot find Microsoft's link.exe linker. The MSVC toolchain requires Microsoft's C++ build tools.

You have two options.

Option 1: Install Microsoft C++ Build Tools (no thanks!)

Option 2: Use the GNU toolchain instead

Rust supports a GNU Windows toolchain that uses the MinGW toolchain rather than Microsoft's MSVC linker.

Install it:

rustup toolchain install stable-x86_64-pc-windows-gnu

If you have MSYS2's MinGW-w64 GCC toolchain installed, ensure its bin directory is available in your PATH.
For example, with MSYS2 UCRT64: set PATH=C:\msys64\ucrt64\bin;%PATH%

Then build RASH using GNU:

cargo +stable-x86_64-pc-windows-gnu build --release

This selects GNU for this build without changing your default Rust toolchain.




:start
rustc --version | findstr rustc
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu build --release
target\release\rash.exe

