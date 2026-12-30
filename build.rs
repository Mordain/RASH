use std::env;
use std::io::Write;
use std::process::{Command, Stdio};

fn first_quoted_argument(text: &str) -> Option<String> {
    let mut chars = text.trim_start().chars();
    if chars.next()? != '"' {
        return None;
    }
    let mut argument = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(argument),
            '\\' => match chars.next()? {
                '\\' => argument.push('\\'),
                '"' => argument.push('"'),
                _ => return None,
            },
            _ => argument.push(ch),
        }
    }
    None
}

fn main() {
    for variable in [
        "RUSTC",
        "RUSTC_LINKER",
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
    ] {
        println!("cargo:rerun-if-env-changed={variable}");
    }
    let rustc = env::var_os("RUSTC").expect("Cargo provides RUSTC");
    let version = Command::new(&rustc).arg("--version").output();
    let version = match version {
        Ok(output) if output.status.success() => String::from_utf8(output.stdout)
            .ok()
            .and_then(|text| text.lines().next().map(str::to_owned))
            .filter(|text| !text.is_empty()),
        _ => None,
    };
    if version.is_none() {
        println!("cargo:warning=cannot determine the build compiler version");
    }
    println!(
        "cargo:rustc-env=RASH_BUILD_RUSTC={}",
        version.as_deref().unwrap_or("unavailable")
    );
    println!(
        "cargo:rustc-env=RASH_BUILD_TARGET={}",
        env::var("TARGET").expect("Cargo provides TARGET")
    );

    match linker_driver(&rustc) {
        Ok(driver) => println!("cargo:rustc-env=RASH_BUILD_LINKER={driver}"),
        Err(error) => {
            println!("cargo:warning=cannot determine the linker driver: {error}");
            println!("cargo:rustc-env=RASH_BUILD_LINKER=unavailable");
        }
    }
}

fn linker_driver(rustc: &std::ffi::OsStr) -> Result<String, String> {
    let out_dir = env::var_os("OUT_DIR").ok_or("Cargo did not provide OUT_DIR")?;
    let target = env::var_os("TARGET").ok_or("Cargo did not provide TARGET")?;
    let mut command = Command::new(rustc);
    command
        .args(["--crate-name", "rash_linker_probe", "--target"])
        .arg(target)
        .args(["--print", "link-args", "-o"])
        .arg(std::path::Path::new(&out_dir).join("rash_linker_probe"))
        .arg("-");
    if let Some(linker) = env::var_os("RUSTC_LINKER") {
        let mut option = std::ffi::OsString::from("linker=");
        option.push(linker);
        command.arg("-C").arg(option);
    }
    if let Ok(flags) = env::var("CARGO_ENCODED_RUSTFLAGS") {
        command.args(flags.split('\x1f').filter(|flag| !flag.is_empty()));
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    child
        .stdin
        .take()
        .ok_or("cannot open rustc probe stdin")?
        .write_all(b"fn main() {}\n")
        .map_err(|error| error.to_string())?;
    let output = child
        .wait_with_output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.lines().find(|line| !line.trim().is_empty());
        return Err(match detail {
            Some(line) => format!("rustc probe exited with {}: {line}", output.status),
            None => format!("rustc probe exited with {}", output.status),
        });
    }
    let text = std::str::from_utf8(&output.stdout).map_err(|error| error.to_string())?;
    first_quoted_argument(text).ok_or_else(|| "unexpected rustc probe output".into())
}

#[cfg(test)]
mod tests {
    use super::first_quoted_argument;

    #[test]
    fn parses_linker_driver_from_rustc_output() {
        assert_eq!(
            first_quoted_argument(r#""C:\\Program Files\\link.exe" "/out:app.exe""#),
            Some(r"C:\Program Files\link.exe".into())
        );
        assert_eq!(first_quoted_argument("unexpected output"), None);
        assert_eq!(first_quoted_argument("\"unterminated"), None);
    }
}
