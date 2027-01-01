use num_bigint::BigInt;
use num_traits::Zero;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "rash-lua-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(name)
}

fn rash_command(directory: &TestDirectory) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rash"));
    command
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("RASH_CONFIG_DIR", &directory.0);
    command
}

fn rash(arguments: &[&str]) -> Output {
    let directory = TestDirectory::new();
    rash_command(&directory).args(arguments).output().unwrap()
}

fn with_input(mut command: Command, input: &str) -> Output {
    use std::io::Write;

    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn run_example(name: &str, arguments: &[&str]) -> Output {
    let directory = TestDirectory::new();
    let path = example(name);
    rash_command(&directory)
        .arg(path)
        .args(arguments)
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec())
        .unwrap()
        .replace("\r\n", "\n")
}

fn success(output: &Output) -> String {
    assert!(
        output.status.success(),
        "status: {}, stderr: {}",
        output.status,
        text(&output.stderr)
    );
    text(&output.stdout)
}

fn create_output_scripts(directory: &Path) {
    std::fs::write(
        directory.join("emit.lua"),
        "io.write(table.concat(arg)); io.flush()",
    )
    .unwrap();
    std::fs::write(directory.join("emitln.lua"), "print(table.concat(arg))").unwrap();
}

#[test]
fn graphics_report_misuse_and_a_missing_library() {
    let directory = TestDirectory::new();
    let script = directory.0.join("gfx.lua");
    std::fs::write(
        &script,
        "print(pcall(rash.gfx.clear, 0, 0, 0))\nrash.gfx.run { draw = function() end }",
    )
    .unwrap();

    let output = rash_command(&directory)
        .env("RASH_RAYLIB", directory.0.join("missing-raylib"))
        .arg(&script)
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stdout).contains("can only be used inside draw()"));
    assert!(text(&output.stderr).contains("cannot load"));
}

#[test]
fn graphics_load_images_and_list_formats() {
    let directory = TestDirectory::new();
    let script = directory.0.join("load.lua");
    let picture = directory.0.join("two.ppm");
    std::fs::write(&picture, b"P6 2 1 255\n\xff\0\0\0\xff\0").unwrap();
    std::fs::write(
        &script,
        "local image = rash.gfx.load_image(arg[1])
         print(image.width, image.height, image.decoder)
         print(table.concat(rash.gfx.image_formats().builtin, ' '))
         print((pcall(rash.gfx.load_image, arg[0])))",
    )
    .unwrap();

    let output = rash_command(&directory)
        .arg(&script)
        .arg(&picture)
        .output()
        .unwrap();

    let output = success(&output);
    assert!(output.starts_with("2\t1\tbuilt-in\n"));
    assert!(output.contains(" png "));
    assert!(output.ends_with("false\n"));
}

#[test]
fn cli_uses_the_isolated_config_and_history_directory() {
    let directory = TestDirectory::new();
    let config = directory.0.join("config.toml");
    let history = directory.0.join("history.sqlite3");
    let binary_history = directory.0.join("history.bin");
    std::fs::write(&config, "[shell]\nprompt = 'isolated> '\nbusybox = false\n").unwrap();
    std::fs::write(&binary_history, b"existing binary history").unwrap();

    let output = rash_command(&directory)
        .args(["-c", "@config"])
        .output()
        .unwrap();
    let output = success(&output);
    assert!(output.contains("isolated> "));
    assert!(output.contains(&format!("{} (loaded)", config.display())));
    assert!(output.contains(&history.display().to_string()));
    assert!(output.contains(&directory.0.join("startup.lua").display().to_string()));
    assert!(history.is_file());
    assert_eq!(
        std::fs::read(binary_history).unwrap(),
        b"existing binary history"
    );

    let db = rusqlite::Connection::open(&history).unwrap();
    let command: String = db
        .query_row("SELECT command FROM commands", [], |row| row.get(0))
        .unwrap();
    assert_eq!(command, "@config");
}

#[test]
fn config_directory_override_must_be_absolute() {
    let directory = TestDirectory::new();
    for path in ["", "relative"] {
        let output = rash_command(&directory)
            .env("RASH_CONFIG_DIR", path)
            .args(["-c", "@pwd"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(text(&output.stderr).contains("RASH_CONFIG_DIR must be an absolute path"));
    }
}

#[test]
fn cli_config_directory_overrides_environment_and_is_shown_in_help() {
    let directory = TestDirectory::new();
    let configured = directory.0.join("config with spaces");
    let other = directory.0.join("environment config");
    std::fs::create_dir(&configured).unwrap();
    std::fs::create_dir(&other).unwrap();
    std::fs::write(
        configured.join("config.toml"),
        "[shell]\nprompt = 'cli-selected> '\nbusybox = false\n",
    )
    .unwrap();
    std::fs::write(other.join("config.toml"), "[shell]\nprompt = 'wrong> '\n").unwrap();

    let help = rash_command(&directory)
        .env("RASH_CONFIG_DIR", &other)
        .args(["--config-dir", configured.to_str().unwrap(), "--help"])
        .output()
        .unwrap();
    let help = success(&help);
    assert!(help.contains("--config-dir <DIRECTORY>"));
    assert!(help.contains(&format!(
        "Configuration directory: {}",
        configured.display()
    )));
    assert!(!configured.join("history.sqlite3").exists());
    let short_help = rash_command(&directory)
        .env("RASH_CONFIG_DIR", &other)
        .args(["-d", configured.to_str().unwrap(), "--help"])
        .output()
        .unwrap();
    let short_help = success(&short_help);
    assert!(short_help.contains("-d, --config-dir <DIRECTORY>"));
    assert!(short_help.contains(&format!(
        "Configuration directory: {}",
        configured.display()
    )));
    let help = rash_command(&directory)
        .env("RASH_CONFIG_DIR", &other)
        .args(["--help", "--config-dir", configured.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(success(&help).contains(&format!(
        "Configuration directory: {}",
        configured.display()
    )));
    let env_help = rash_command(&directory)
        .env("RASH_CONFIG_DIR", &other)
        .arg("--help")
        .output()
        .unwrap();
    assert!(success(&env_help).contains(&format!("Configuration directory: {}", other.display())));
    let default = if cfg!(windows) {
        dirs::config_dir()
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")))
            .join("rash")
    } else {
        dirs::config_dir()
            .unwrap_or_else(|| {
                dirs::home_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join(".config")
            })
            .join("rash")
    };
    let default_help = rash_command(&directory)
        .env_remove("RASH_CONFIG_DIR")
        .arg("--help")
        .output()
        .unwrap();
    assert!(
        success(&default_help).contains(&format!("Configuration directory: {}", default.display()))
    );

    let output = rash_command(&directory)
        .env("RASH_CONFIG_DIR", "invalid-relative-path")
        .args([
            "--config-dir",
            configured.to_str().unwrap(),
            "-c",
            "@config",
        ])
        .output()
        .unwrap();
    let output = success(&output);
    assert!(output.contains("cli-selected> "));
    assert!(output.contains(&configured.join("config.toml").display().to_string()));
    assert!(output.contains(&configured.join("startup.lua").display().to_string()));
    assert!(output.contains(&configured.join("history.sqlite3").display().to_string()));
    assert!(configured.join("history.sqlite3").is_file());
    assert!(!other.join("history.sqlite3").exists());
    let short_output = rash_command(&directory)
        .env("RASH_CONFIG_DIR", &other)
        .args(["-d", configured.to_str().unwrap(), "-c", "@config shell"])
        .output()
        .unwrap();
    assert!(success(&short_output).contains("cli-selected> "));
    let pipeline_script = configured.join("pipeline.lua");
    std::fs::write(
        &pipeline_script,
        "assert(rash.run('@config configuration') == 0)",
    )
    .unwrap();
    let script = shlex::try_quote(pipeline_script.to_str().unwrap()).unwrap();
    let command = format!("@pwd | @run {script}");
    let output = rash_command(&directory)
        .env("RASH_CONFIG_DIR", &other)
        .args(["--config-dir", configured.to_str().unwrap(), "-c", &command])
        .output()
        .unwrap();
    assert!(success(&output).contains(&configured.join("config.toml").display().to_string()));

    for (path, code, error) in [
        ("", 2, "a value is required"),
        ("relative", 1, "--config-dir must be an absolute path"),
    ] {
        let output = rash_command(&directory)
            .args(["--config-dir", path, "-c", "@pwd"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code));
        assert!(text(&output.stderr).contains(error));
    }
    let help = rash_command(&directory)
        .args(["--config-dir", "relative", "--help"])
        .output()
        .unwrap();
    assert!(success(&help).contains("unavailable (rash: --config-dir must be an absolute path)"));
    let check = rash_command(&directory)
        .args(["--config-dir", "relative", "--check"])
        .arg(example("hello.lua"))
        .output()
        .unwrap();
    assert_eq!(check.status.code(), Some(1));
    assert!(text(&check.stderr).contains("--config-dir must be an absolute path"));
}

#[test]
fn cli_runs_lua_commands_and_files() {
    let inline = rash(&["-l", "assert(_VERSION == 'Lua 5.4'); print('lua command')"]);
    assert_eq!(success(&inline), "lua command\n");
    let arguments = run_example("arguments.lua", &["hello world", "--option"]);
    assert_eq!(
        success(&arguments),
        "Argument count: 2\nhello world\n--option\n"
    );
    let lua = run_example("hello.lua", &[]);
    assert_eq!(success(&lua), "Hello, World!\n");

    let runtime_error = rash(&["-l", "error('expected failure')"]);
    assert_eq!(runtime_error.status.code(), Some(1));
    assert!(text(&runtime_error.stderr).contains("expected failure"));
    let explicit_exit = rash(&["-l", "os.exit(7)"]);
    assert_eq!(explicit_exit.status.code(), Some(7));
}

#[test]
fn lua_repl_persists_globals_and_recovers_from_errors() {
    let directory = TestDirectory::new();
    let mut command = rash_command(&directory);
    command.arg("-i");
    let output = with_input(
        command,
        "value = 40\n\
         value + 2\n\
         value +\n\
         3\n\
         =7, 8\n\
         function twice(x)\n\
         return x * 2\n\
         end\n\
         twice(value)\n\
         local temporary = 5\n\
         print(temporary == nil)\n\
         print(rash.bigint('123') + rash.bigint('1'))\n\
         this is invalid\n\
         error('expected repl error')\n\
         print('recovered')\n",
    );
    assert_eq!(success(&output), "42\n43\n7\t8\n80\ntrue\n124\nrecovered\n");
    assert!(text(&output.stderr).contains("expected repl error"));
    assert!(text(&output.stderr).contains("syntax error"));
}

#[test]
fn lua_repl_exit_and_incomplete_input_are_reported() {
    let directory = TestDirectory::new();
    for (input, status) in [
        ("os.exit(7)\nprint('unreachable')\n", 7),
        (
            "pcall(function() os.exit(6) end)\nprint('unreachable')\n",
            6,
        ),
        ("function print(...) os.exit(9) end\n1\n", 9),
        ("os.exit(0)\n", 0),
    ] {
        let mut command = rash_command(&directory);
        command.arg("--lua-repl");
        let output = with_input(command, input);
        assert_eq!(
            output.status.code(),
            Some(status),
            "{}",
            text(&output.stderr)
        );
        assert_eq!(text(&output.stdout), "");
    }

    let mut command = rash_command(&directory);
    command.arg("--lua-repl");
    let output = with_input(command, "function unfinished()\n");
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("expected"));
}

#[test]
fn lua_repl_shell_changes_do_not_affect_parent() {
    let directory = TestDirectory::new();
    let child_directory = directory.0.join("child");
    std::fs::create_dir(&child_directory).unwrap();
    let binary = env!("CARGO_BIN_EXE_rash").replace('\\', "/");
    let mut command = rash_command(&directory);
    command
        .current_dir(&directory.0)
        .args(["-c", &format!("\"{binary}\" --lua-repl; @pwd")]);
    let output = with_input(
        command,
        "assert(rash.run('@cd child') == 0)\nrash.run('@pwd')\n",
    );
    let output = success(&output);
    assert!(output.contains(&child_directory.display().to_string()));
    assert!(output
        .trim_end()
        .ends_with(&directory.0.display().to_string()));
}

#[test]
fn removed_print_builtins_report_unknown_commands() {
    for command in [
        "@print hello",
        "@println hello",
        "@print | @pwd",
        "@println | @pwd",
    ] {
        let output = rash(&["-c", command]);
        assert_eq!(output.status.code(), Some(1), "{command}");
        assert!(
            text(&output.stderr).contains("unknown built-in"),
            "{command}"
        );
    }
    let help = success(&rash(&["-c", "@help"]));
    assert!(!help.contains("@print"));
}

#[test]
fn watch_reports_invalid_arguments_without_starting_a_command() {
    for command in [
        "@watch",
        "@watch -n 0 @pwd",
        "@watch -n nope @pwd",
        "@watch -x @pwd",
    ] {
        let output = rash(&["-c", command]);
        assert_eq!(output.status.code(), Some(2), "{command}");
        assert!(output.stdout.is_empty(), "{command}");
        assert!(text(&output.stderr).contains("@watch"), "{command}");
    }
}

#[test]
fn builtin_prefix_distinguishes_external_commands_and_aliases() {
    let directory = TestDirectory::new();
    std::fs::write(
        directory.0.join("config.toml"),
        "[shell]\nbusybox = false\n",
    )
    .unwrap();
    let executable = if cfg!(windows) {
        "println.exe"
    } else {
        "println"
    };
    std::fs::copy(env!("CARGO_BIN_EXE_rash"), directory.0.join(executable)).unwrap();
    let path = std::env::join_paths(std::iter::once(directory.0.clone()).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .unwrap();
    let run = |command: &str| {
        rash_command(&directory)
            .env("PATH", &path)
            .args(["-c", command])
            .output()
            .unwrap()
    };
    assert!(success(&run("println --version")).starts_with("rash "));
    assert_eq!(run("@PRINTLN --version").status.code(), Some(1));
    let filter = if cfg!(windows) { "findstr" } else { "grep" };
    assert!(success(&run(&format!("println --version | {filter} rash"))).starts_with("rash "));
    assert!(success(&run("@alias say=@status; say")).contains("Lua runtime:"));
    assert!(
        success(&run(&format!("@alias say=@status; say | {filter} runtime")))
            .contains("Lua runtime:")
    );
    let output = run("@not_a_builtin");
    assert!(!output.status.success());
    assert!(text(&output.stderr).contains("unknown built-in"));
    std::fs::write(directory.0.join("@sample.lua"), "print('script')").unwrap();
    let script = |command: &str| {
        rash_command(&directory)
            .current_dir(&directory.0)
            .args(["-c", command])
            .output()
            .unwrap()
    };
    assert!(!script("@sample.lua").status.success());
    assert_eq!(success(&script("./@sample.lua")), "script\n");
}

#[cfg(windows)]
#[test]
fn windows_commands_fall_back_to_common_executable_extensions() {
    let directory = TestDirectory::new();
    let first = directory.0.join("first path");
    let second = directory.0.join("second path");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    std::fs::write(
        directory.0.join("config.toml"),
        "[shell]\nbusybox = false\n",
    )
    .unwrap();
    std::fs::write(
        first.join("rash_fallback.cmd"),
        "@echo off\r\necho CMD:%~1:%~2\r\n",
    )
    .unwrap();
    let path = std::env::join_paths([first.clone(), second.clone()].into_iter().chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .unwrap();
    let run = |command: &str| {
        rash_command(&directory)
            .env("PATH", &path)
            .args(["-c", command])
            .output()
            .unwrap()
    };

    assert_eq!(
        success(&run("rash_fallback 'hello world' two")),
        "CMD:hello world:two\n"
    );
    std::fs::write(
        second.join("rash_fallback.bat"),
        "@echo off\r\necho BAT:%~1:%~2\r\n",
    )
    .unwrap();
    assert_eq!(
        success(&run("rash_fallback 'hello world' two")),
        "BAT:hello world:two\n"
    );

    let explicit = shlex::try_quote(second.join("rash_fallback").to_str().unwrap())
        .unwrap()
        .into_owned();
    assert_eq!(success(&run(&format!("{explicit} x y"))), "BAT:x:y\n");
    let explicit_cmd = shlex::try_quote(first.join("rash_fallback.cmd").to_str().unwrap())
        .unwrap()
        .into_owned();
    assert_eq!(success(&run(&format!("{explicit_cmd} x y"))), "CMD:x:y\n");
    assert_eq!(
        success(&run("rash_fallback x y | findstr BAT")),
        "BAT:x:y\n"
    );
    assert_eq!(
        success(&run("@alias shortcut=rash_fallback; shortcut x y")),
        "BAT:x:y\n"
    );
    std::fs::write(
        first.join("rash_filter.cmd"),
        "@echo off\r\nfindstr needle\r\n",
    )
    .unwrap();
    assert_eq!(
        success(&run("rash_fallback needle two | rash_filter")),
        "BAT:needle:two\n"
    );
    let output_file = directory.0.join("redirected.txt");
    let output_path = shlex::try_quote(output_file.to_str().unwrap()).unwrap();
    assert_eq!(
        success(&run(&format!("rash_fallback x y > {output_path}"))),
        ""
    );
    assert_eq!(text(&std::fs::read(output_file).unwrap()), "BAT:x:y\n");
    assert_eq!(success(&run("rash_fallback x y &; @wait")), "BAT:x:y\n");

    std::fs::write(
        first.join("rash_failure.bat"),
        "@echo off\r\necho failed-once\r\nexit /b 7\r\n",
    )
    .unwrap();
    std::fs::write(
        first.join("rash_failure.cmd"),
        "@echo off\r\necho should-not-run\r\n",
    )
    .unwrap();
    let output = run("rash_failure");
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(text(&output.stdout), "failed-once\n");
    let output = run("@pwd | rash_failure");
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(text(&output.stdout), "failed-once\n");

    std::fs::copy(env!("CARGO_BIN_EXE_rash"), first.join("rash_existing.exe")).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_rash"), first.join("rash_com.com")).unwrap();
    std::fs::write(
        first.join("rash_existing.bat"),
        "@echo off\r\necho should-not-run\r\n",
    )
    .unwrap();
    assert!(success(&run("rash_existing --version")).starts_with("rash "));
    assert!(success(&run("rash_com --version")).starts_with("rash "));

    std::fs::write(
        directory.0.join("rash_in_current.cmd"),
        "@echo off\r\necho current-directory\r\n",
    )
    .unwrap();
    let output = rash_command(&directory)
        .current_dir(&directory.0)
        .env("PATH", &path)
        .args(["-c", "rash_in_current"])
        .output()
        .unwrap();
    assert_eq!(success(&output), "current-directory\n");
    std::fs::write(
        first.join("rash_absent.exe.bat"),
        "@echo off\r\necho should-not-run\r\n",
    )
    .unwrap();
    assert_eq!(run("rash_absent.exe").status.code(), Some(127));
    assert_eq!(run("rash_missing_command").status.code(), Some(127));
}

#[test]
fn command_chains_short_circuit_and_return_the_last_executed_status() {
    let directory = TestDirectory::new();
    create_output_scripts(&directory.0);
    for (command, expected, status) in [
        ("emit A && emit B", "AB", 0),
        ("@run && emit bad", "", 1),
        ("@run || emit B", "B", 0),
        ("emit A || emit bad", "A", 0),
        ("@run; emit B", "B", 0),
        ("@run && emit bad || emit C", "C", 0),
        ("emit A || emit bad && emit B", "AB", 0),
        ("@run || emit A && emit B", "AB", 0),
        ("emit A && @run", "A", 1),
        ("@run && emit bad; emit B", "B", 0),
        ("emit A;", "A", 0),
        (
            "@set RASH_CHAIN_TEST=works; emit $RASH_CHAIN_TEST",
            "works",
            0,
        ),
    ] {
        let output = rash_command(&directory)
            .current_dir(&directory.0)
            .args(["-c", command])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(status), "{command}");
        assert_eq!(text(&output.stdout), expected, "{command}");
    }
}

#[test]
fn command_chains_respect_quotes_escapes_comments_and_syntax() {
    let directory = TestDirectory::new();
    create_output_scripts(&directory.0);
    for (command, expected) in [
        ("emit 'x;&&||'; emit '雪'", "x;&&||雪"),
        (r"emit a\;b; emit \&\&; emit \|\|", "a;b&&||"),
        ("emit A # ; emit bad", "A"),
        ("emit A; # && emit bad", "A"),
    ] {
        let output = rash_command(&directory)
            .current_dir(&directory.0)
            .args(["-c", command])
            .output()
            .unwrap();
        assert_eq!(success(&output), expected, "{command}");
    }
    for command in [
        "emit leaked &&",
        "emit leaked || # comment",
        "emit leaked; ; emit bad",
        "emit leaked; | emit bad",
        "emit leaked ||| emit bad",
        "emit leaked; emit 'unterminated",
    ] {
        let output = rash_command(&directory)
            .current_dir(&directory.0)
            .args(["-c", command])
            .output()
            .unwrap();
        assert_ne!(output.status.code(), Some(0), "{command}");
        assert_eq!(text(&output.stdout), "", "{command}");
        assert!(!output.stderr.is_empty(), "{command}");
    }
}

#[test]
fn command_chains_work_with_pipelines_redirection_and_lua() {
    let directory = TestDirectory::new();
    create_output_scripts(&directory.0);
    let filter = if cfg!(windows) { "findstr" } else { "grep" };
    let command = format!("emitln hello | {filter} hello && emit done");
    let output = rash_command(&directory)
        .current_dir(&directory.0)
        .args(["-c", &command])
        .output()
        .unwrap();
    assert_eq!(success(&output), "hello\ndone");
    let command = format!("emitln hello | {filter} missing || emit fallback");
    let output = rash_command(&directory)
        .current_dir(&directory.0)
        .args(["-c", &command])
        .output()
        .unwrap();
    assert_eq!(success(&output), "fallback");

    let output_path = directory.0.join("chain-output.txt");
    let skipped_path = directory.0.join("skipped-output.txt");
    let output_arg = shlex::try_quote(output_path.to_str().unwrap()).unwrap();
    let skipped_arg = shlex::try_quote(skipped_path.to_str().unwrap()).unwrap();
    let command =
        format!("@pwd > {output_arg}; @pwd >> {output_arg}; @run && @pwd > {skipped_arg}");
    let output = rash_command(&directory)
        .current_dir(&directory.0)
        .args(["-c", &command])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        std::fs::read_to_string(output_path).unwrap(),
        format!("{}\n{}\n", directory.0.display(), directory.0.display())
    );
    assert!(!skipped_path.exists());

    let output = rash_command(&directory)
        .current_dir(&directory.0)
        .args(["-l", "assert(rash.run('@run || emit lua') == 0)"])
        .output()
        .unwrap();
    assert_eq!(success(&output), "lua");
}

#[cfg(any(unix, windows))]
struct TestTerminal {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    _master: Box<dyn portable_pty::MasterPty + Send>,
    writer: std::sync::Arc<std::sync::Mutex<Box<dyn std::io::Write + Send>>>,
    transcript: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
}

#[cfg(any(unix, windows))]
impl TestTerminal {
    fn start_file_manager(directory: &TestDirectory, arguments: &[&Path]) -> Self {
        let mut command = portable_pty::CommandBuilder::new(env!("CARGO_BIN_EXE_rash"));
        command.arg(example("mc.lua"));
        for argument in arguments {
            command.arg(argument);
        }
        Self::start(directory, command)
    }

    fn start(directory: &TestDirectory, mut command: portable_pty::CommandBuilder) -> Self {
        use portable_pty::{native_pty_system, PtySize};
        use std::io::{Read, Write};
        use std::sync::{Arc, Mutex};

        let pair = native_pty_system().openpty(PtySize::default()).unwrap();
        let mut reader = pair.master.try_clone_reader().unwrap();
        let writer = Arc::new(Mutex::new(pair.master.take_writer().unwrap()));
        command.env("RASH_CONFIG_DIR", &directory.0);
        command.env("TERM", "xterm-256color");
        let child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let transcript = Arc::new(Mutex::new(Vec::new()));
        let (seen, replies) = (Arc::clone(&transcript), Arc::clone(&writer));
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(count @ 1..) = reader.read(&mut buffer) {
                if buffer[..count].windows(4).any(|bytes| bytes == b"\x1b[6n") {
                    replies.lock().unwrap().write_all(b"\x1b[1;1R").unwrap();
                }
                seen.lock().unwrap().extend_from_slice(&buffer[..count]);
            }
        });
        Self {
            child,
            _master: pair.master,
            writer,
            transcript,
        }
    }

    fn send(&self, keys: &str) {
        use std::io::Write;
        let mut writer = self.writer.lock().unwrap();
        writer.write_all(keys.as_bytes()).unwrap();
        writer.flush().unwrap();
    }

    fn output_from(&self, start: usize) -> String {
        String::from_utf8_lossy(&self.transcript.lock().unwrap()[start..]).into_owned()
    }

    fn wait_for(&self, step: &str, condition: &dyn Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !condition() {
            assert!(
                std::time::Instant::now() < deadline,
                "{step}: {}",
                self.output_from(0)
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    // Sends keys and waits until every expected text is drawn afterwards.
    fn expect(&self, keys: &str, expected: &[&str]) {
        let start = self.transcript.lock().unwrap().len();
        self.send(keys);
        self.wait_for(&format!("waiting for {expected:?}"), &|| {
            let output = self.output_from(start);
            expected.iter().all(|text| output.contains(text))
        });
    }

    fn quit(mut self) {
        self.expect("q", &["\x1b[?1049l"]);
        assert!(self.child.wait().unwrap().success());
    }
}

#[cfg(any(unix, windows))]
#[test]
fn lua_repl_handles_terminal_interrupts_and_eof() {
    let directory = TestDirectory::new();
    let mut command = portable_pty::CommandBuilder::new(env!("CARGO_BIN_EXE_rash"));
    command.arg("--lua-repl");
    let mut terminal = TestTerminal::start(&directory, command);
    terminal.wait_for("initial Lua prompt", &|| {
        terminal.output_from(0).contains("lua>")
    });
    terminal.expect("number = 41\r", &["lua>"]);
    terminal.expect("number + 1\r", &["42", "lua>"]);
    terminal.expect("function unfinished()\r", &["...>"]);
    terminal.expect("\x03", &["lua>"]);
    terminal.expect(
        "print(string.char(81,90,81)); local t=os.clock(); while os.clock()-t < 10 do end\r",
        &["QZQ"],
    );
    terminal.expect("\x03", &["Interrupted", "lua>"]);
    terminal.expect("number + 2\r", &["43", "lua>"]);
    terminal.send("\x04");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if let Some(status) = terminal.child.try_wait().unwrap() {
            assert!(
                status.success(),
                "status: {status}; {}",
                terminal.output_from(0)
            );
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{}",
            terminal.output_from(0)
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[cfg(any(unix, windows))]
#[test]
fn lua_repl_nested_in_interactive_shell_handles_interrupts() {
    let directory = TestDirectory::new();
    std::fs::write(
        directory.0.join("config.toml"),
        "[shell]\nprompt = 'parent> '\nbusybox = false\n",
    )
    .unwrap();
    let mut command = portable_pty::CommandBuilder::new(env!("CARGO_BIN_EXE_rash"));
    let mut paths = vec![Path::new(env!("CARGO_BIN_EXE_rash"))
        .parent()
        .unwrap()
        .to_path_buf()];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    command.env("PATH", std::env::join_paths(paths).unwrap());
    let mut terminal = TestTerminal::start(&directory, command);
    terminal.wait_for("parent prompt", &|| {
        terminal.output_from(0).contains("parent>")
    });
    let binary = env!("CARGO_BIN_EXE_rash").replace('\\', "/");
    for invocation in [
        format!("\"{binary}\" --lua-repl\r"),
        "rash --lua-repl\r".into(),
        "rash -i\r".into(),
        format!(
            "rash -id \"{}\"\r",
            directory.0.display().to_string().replace('\\', "/")
        ),
    ] {
        terminal.expect(&invocation, &["lua>"]);
        terminal.expect(
            "print(string.char(81,90,81)); local t=os.clock(); while os.clock()-t < 10 do end\r",
            &["QZQ"],
        );
        terminal.expect("\x03", &["Interrupted", "lua>"]);
        std::thread::sleep(std::time::Duration::from_millis(200));
        terminal.expect("40 + 2\r", &["42", "lua>"]);
        terminal.expect("\x04", &["parent>"]);
    }
    terminal.send("\x04");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if let Some(status) = terminal.child.try_wait().unwrap() {
            assert!(
                status.success(),
                "status: {status}; {}",
                terminal.output_from(0)
            );
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{}",
            terminal.output_from(0)
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn busybox_available() -> bool {
    let available = Command::new("busybox").arg("true").status().is_ok();
    if !available {
        eprintln!("skipping file manager test: BusyBox is not on PATH");
    }
    available
}

#[test]
fn file_manager_help_works_without_busybox_or_a_terminal() {
    let directory = TestDirectory::new();
    let mut expected = None;
    for args in [
        vec!["-h"],
        vec!["--help"],
        vec!["left", "--editor", "editor command", "--help"],
    ] {
        let output = rash_command(&directory)
            .env("PATH", &directory.0)
            .arg(example("mc.lua"))
            .args(args)
            .output()
            .unwrap();
        let output_text = success(&output);
        assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
        for expected_text in [
            "Usage: mc.lua",
            "-h, --help",
            "--editor COMMAND",
            "LEFT_DIR",
            "RIGHT_DIR",
            "F1",
            "F3",
            "F10",
            "Shift-F6",
        ] {
            assert!(output_text.contains(expected_text), "{output_text}");
        }
        assert!(!output_text.contains('\x1b'));
        if let Some(expected) = &expected {
            assert_eq!(&output_text, expected);
        } else {
            expected = Some(output_text);
        }
    }

    for command in ["@run examples/mc.lua --help", "@run examples/mc -h"] {
        let output = rash_command(&directory)
            .env("PATH", &directory.0)
            .args(["-c", command])
            .output()
            .unwrap();
        assert_eq!(success(&output), expected.as_deref().unwrap());
        assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
    }

    let output = rash_command(&directory)
        .env("PATH", &directory.0)
        .arg(example("mc.lua"))
        .args(["--editor", "-h"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("BusyBox was not found"));
    assert!(output.stdout.is_empty());
}

#[cfg(any(unix, windows))]
#[test]
fn file_manager_views_files_safely() {
    if !busybox_available() {
        return;
    }
    let directory = TestDirectory::new();
    let files = directory.0.join("files");
    std::fs::create_dir_all(files.join("0folder")).unwrap();
    std::fs::write(files.join("0folder").join("inside.txt"), "").unwrap();
    std::fs::write(files.join("1.txt"), "safe\x1b]0;PWNED\x07text\n").unwrap();
    std::fs::write(files.join("member.txt"), "member").unwrap();
    assert!(Command::new("busybox")
        .current_dir(&files)
        .args(["tar", "-czf", "2.tar.gz", "member.txt"])
        .status()
        .unwrap()
        .success());
    std::fs::remove_file(files.join("member.txt")).unwrap();
    std::fs::write(files.join("3.bin"), [0, 1, 2, 3]).unwrap();
    let wide: Vec<u8> = "\u{feff}wide-text"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    std::fs::write(files.join("4.txt"), wide).unwrap();

    let manager = TestTerminal::start_file_manager(&directory, &[&files]);
    manager.expect("", &["Quit"]);
    let (view, down) = ("\x1bOR", "\x1b[B");
    manager.expect(&format!("{down}{view}"), &["inside.txt"]);
    manager.expect("q", &["Quit"]);
    manager.expect(&format!("{down}{view}"), &["safe.]0;PWNED.text"]);
    manager.expect("x", &["00000000"]);
    manager.expect("q", &["Quit"]);
    manager.expect(&format!("{down}{view}"), &["listing]", "member.txt"]);
    manager.expect("q", &["Quit"]);
    manager.expect(&format!("{down}{view}"), &["00000000", "00 01 02 03"]);
    manager.expect("q", &["Quit"]);
    manager.expect(&format!("{down}{view}"), &["wide-text"]);
    manager.expect("q", &["Quit"]);
    assert!(!manager.output_from(0).contains("\x1b]0;PWNED"));
    manager.quit();
}

#[cfg(any(unix, windows))]
#[test]
fn file_manager_opens_images_in_the_viewer_only_when_raylib_is_installed() {
    if !busybox_available() {
        return;
    }
    let directory = TestDirectory::new();
    let files = directory.0.join("files");
    std::fs::create_dir(&files).unwrap();
    std::fs::write(files.join("broken.png"), "not an image").unwrap();
    let library = directory.0.join("raylib.dll");
    let start = || {
        let mut command = portable_pty::CommandBuilder::new(env!("CARGO_BIN_EXE_rash"));
        command.arg(example("mc.lua"));
        command.arg(&files);
        command.env("RASH_RAYLIB", &library);
        let manager = TestTerminal::start(&directory, command);
        manager.expect("", &["Quit"]);
        manager
    };
    let (view, down) = ("\x1bOR", "\x1b[B");

    let manager = start();
    manager.expect(&format!("{down}{view}"), &["not an image", "hex"]);
    manager.expect("q", &["Quit"]);
    manager.quit();

    // A stand-in is enough: the viewer rejects the file before loading raylib.
    std::fs::write(&library, "").unwrap();
    let manager = start();
    manager.expect(
        &format!("{down}{view}"),
        &["Viewing broken.png", "iv:", "Press any key"],
    );
    manager.expect(" ", &["Image viewer failed: broken.png"]);
    manager.expect("\r", &["Press any key"]);
    manager.expect(" ", &["Quit"]);
    manager.quit();
}

#[cfg(any(unix, windows))]
#[test]
fn file_manager_sorts_the_active_panel() {
    if !busybox_available() {
        return;
    }
    let directory = TestDirectory::new();
    let files = directory.0.join("files");
    std::fs::create_dir(&files).unwrap();
    for (name, marker, size, time) in [
        ("a.ccc", "marker-a", 200, 3000),
        ("b.aaa", "marker-b", 300, 1000),
        ("c.bbb", "marker-c", 100, 2000),
    ] {
        let path = files.join(name);
        std::fs::write(&path, format!("{marker:<size$}")).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(time))
            .unwrap();
    }

    let manager = TestTerminal::start_file_manager(&directory, &[&files]);
    manager.expect("", &["Quit"]);
    for (order, first) in [
        ("N", "marker-c"),
        ("e", "marker-b"),
        ("E", "marker-a"),
        ("s", "marker-c"),
        ("S", "marker-b"),
        ("T", "marker-a"),
        ("r", "marker-b"),
        ("n", "marker-a"),
    ] {
        manager.expect("\x1bOP", &["Sort:"]);
        manager.expect(&format!("{order}\x1b[H\x1b[B\x1bOR"), &[first]);
        manager.expect("q", &["Quit"]);
    }
    manager.quit();
}

#[cfg(any(unix, windows))]
#[test]
fn file_manager_renames_entries_safely() {
    if !busybox_available() {
        return;
    }
    let directory = TestDirectory::new();
    let files = directory.0.join("files");
    std::fs::create_dir(&files).unwrap();
    std::fs::create_dir(files.join("sub")).unwrap();
    std::fs::write(files.join("sub").join("inner.txt"), "inner").unwrap();
    std::fs::write(files.join("a.txt"), "original").unwrap();
    std::fs::write(files.join("occupied.txt"), "existing").unwrap();
    let manager = TestTerminal::start_file_manager(&directory, &[&files]);
    let rename = "\x1b[17;2~";
    manager.expect("", &["Quit"]);
    manager.expect(
        &format!("\x1b[H\x1b[B\x1b[B{rename}"),
        &["Rename to: a.txt"],
    );
    manager.expect("\x1b", &["Quit"]);
    assert!(files.join("a.txt").exists());

    manager.expect(rename, &["Rename to: a.txt"]);
    manager.expect("\x15renamed.txt\r", &["Renamed: renamed.txt"]);
    assert!(!files.join("a.txt").exists());
    assert_eq!(
        std::fs::read_to_string(files.join("renamed.txt")).unwrap(),
        "original"
    );

    manager.expect(rename, &["Rename to: renamed.txt"]);
    manager.expect(
        "\x15../escape.txt\r",
        &["Enter a name in the current directory"],
    );
    assert!(!directory.0.join("escape.txt").exists());
    manager.expect(rename, &["Rename to: renamed.txt"]);
    manager.expect(
        "\x15sub\r",
        &["Cannot overwrite: directory or link involved"],
    );
    assert!(files.join("sub").join("inner.txt").exists());

    manager.expect(rename, &["Rename to: renamed.txt"]);
    manager.expect("\x15occupied.txt\r", &["OVERWRITE occupied.txt?"]);
    manager.expect("n", &["Quit"]);
    assert_eq!(
        std::fs::read_to_string(files.join("occupied.txt")).unwrap(),
        "existing"
    );
    assert!(files.join("renamed.txt").exists());
    manager.expect(rename, &["Rename to: renamed.txt"]);
    manager.expect("\x15occupied.txt\r", &["OVERWRITE occupied.txt?"]);
    manager.expect("y", &["Renamed: occupied.txt"]);
    assert_eq!(
        std::fs::read_to_string(files.join("occupied.txt")).unwrap(),
        "original"
    );
    assert!(!files.join("renamed.txt").exists());

    #[cfg(windows)]
    {
        manager.expect(rename, &["Rename to: occupied.txt"]);
        manager.expect("\x15OCCUPIED.TXT\r", &["Renamed: OCCUPIED.TXT"]);
        assert!(std::fs::read_dir(&files)
            .unwrap()
            .any(|entry| { entry.unwrap().file_name().to_string_lossy() == "OCCUPIED.TXT" }));
    }
    manager.expect(&format!("\x1b[H\x1b[B{rename}"), &["Rename to: sub"]);
    manager.expect("\x15new folder\r", &["Renamed: new folder"]);
    assert_eq!(
        std::fs::read_to_string(files.join("new folder").join("inner.txt")).unwrap(),
        "inner"
    );

    #[cfg(windows)]
    {
        std::fs::write(files.join("zz\u{65e5}.txt"), "unicode").unwrap();
        std::fs::write(files.join("zzx.txt"), "bystander").unwrap();
        manager.expect("g.\r\x1b[F", &["Quit"]);
        manager.expect(rename, &["Rename to:"]);
        manager.expect("\x15ascii.txt\r", &["Refused: BusyBox"]);
        assert_eq!(
            std::fs::read_to_string(files.join("zz\u{65e5}.txt")).unwrap(),
            "unicode"
        );
        assert_eq!(
            std::fs::read_to_string(files.join("zzx.txt")).unwrap(),
            "bystander"
        );
        assert!(!files.join("ascii.txt").exists());
    }
    manager.quit();
}

#[cfg(any(unix, windows))]
#[test]
fn file_manager_rename_prompt_edits_at_cursor() {
    if !busybox_available() {
        return;
    }
    let directory = TestDirectory::new();
    let files = directory.0.join("files");
    std::fs::create_dir(&files).unwrap();
    std::fs::write(files.join("alpha.txt"), "content").unwrap();
    let manager = TestTerminal::start_file_manager(&directory, &[&files]);
    let rename = "\x1b[17;2~";
    manager.expect("", &["Quit"]);
    manager.expect(&format!("\x1b[H\x1b[B{rename}"), &["Rename to: alpha.txt_"]);
    manager.expect(&"\x1b[D".repeat(4), &["Rename to: alpha_.txt"]);
    manager.expect("\u{e9}", &["Rename to: alpha\u{e9}_.txt"]);
    manager.expect("\x08", &["Rename to: alpha_.txt"]);
    manager.expect("-new", &["Rename to: alpha-new_.txt"]);
    manager.expect("\x1b[C", &["Rename to: alpha-new._txt"]);
    manager.expect("\x1b[3~", &["Rename to: alpha-new._xt"]);
    manager.expect("\x08", &["Rename to: alpha-new_xt"]);
    manager.expect(".", &["Rename to: alpha-new._xt"]);
    manager.expect("\x1b[H\x1b[D", &["Rename to: _alpha-new.xt"]);
    manager.expect("X\x1b[F\x1b[C!", &["Rename to: Xalpha-new.xt!_"]);
    manager.expect("\r", &["Renamed: Xalpha-new.xt!"]);
    assert_eq!(
        std::fs::read_to_string(files.join("Xalpha-new.xt!")).unwrap(),
        "content"
    );

    let long_name = format!("{}.txt", "z".repeat(90));
    std::fs::write(files.join(&long_name), "long").unwrap();
    manager.expect("g.\r", &["Quit"]);
    manager.expect("\x1b[F", &["Quit"]);
    manager.expect(rename, &[".txt_"]);
    manager.expect("\x1b[H", &["Rename to: _zzzz"]);
    manager.expect("z", &["Rename to: z_zzzz"]);
    manager.expect("\x1b[F", &[".txt_"]);
    manager.expect("\r", &["Renamed: z"]);
    assert!(!files.join(&long_name).exists());
    assert_eq!(
        std::fs::read_to_string(files.join(format!("z{long_name}"))).unwrap(),
        "long"
    );
    manager.quit();
}

#[cfg(any(unix, windows))]
#[test]
fn file_manager_edits_copies_moves_creates_and_deletes() {
    if !busybox_available() {
        return;
    }
    let directory = TestDirectory::new();
    let [left, right, outside] = ["left", "right", "outside"].map(|name| directory.0.join(name));
    for path in [&left, &right, &outside, &left.join("sub")] {
        std::fs::create_dir(path).unwrap();
    }
    std::fs::write(left.join("sub").join("inner.txt"), "inner").unwrap();
    std::fs::write(left.join("a1.txt"), "decoy").unwrap();
    std::fs::write(left.join("a[1].txt"), "original").unwrap();
    std::fs::write(outside.join("keep.txt"), "keep").unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let status = Command::new("cmd")
            .raw_arg(format!(
                "/c mklink /J \"{}\" \"{}\" >nul",
                left.join("zlink").display(),
                outside.display()
            ))
            .status()
            .unwrap();
        assert!(status.success());
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, left.join("zlink")).unwrap();

    #[cfg(windows)]
    let (editor, source) = (
        directory.0.join("editor.cmd"),
        "@echo off\r\n>\"%~1\" echo edited\r\n",
    );
    #[cfg(unix)]
    let (editor, source) = (
        directory.0.join("editor.sh"),
        "#!/bin/sh\necho edited > \"$1\"\n",
    );
    std::fs::write(&editor, source).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let manager = TestTerminal::start_file_manager(
        &directory,
        &[Path::new("--editor"), &editor, &left, &right],
    );
    let send = |keys: &str| manager.send(keys);
    let wait_for = |step: &str, condition: &dyn Fn() -> bool| manager.wait_for(step, condition);
    let read = |path: PathBuf| std::fs::read_to_string(path).unwrap_or_default();
    let (home, end, down) = ("\x1b[H", "\x1b[F", "\x1b[B");
    let (edit, copy, move_key) = ("\x1bOS", "\x1b[15~", "\x1b[17~");
    let (mkdir, delete) = ("\x1b[18~", "\x1b[19~");

    manager.expect("", &["Quit"]);
    // Left panel: "..", sub, zlink, a1.txt, a[1].txt
    send(&format!("{down}{down}{delete}y"));
    wait_for("delete link", &|| {
        std::fs::symlink_metadata(left.join("zlink")).is_err()
    });
    assert_eq!(read(outside.join("keep.txt")), "keep");

    send(&format!("{home}{down}{copy}y"));
    wait_for("copy directory", &|| {
        read(right.join("sub").join("inner.txt")) == "inner"
    });
    send(&format!("{end}{edit}"));
    wait_for("edit", &|| {
        read(left.join("a[1].txt")).trim_end() == "edited"
    });
    send(&format!("{copy}y"));
    wait_for("copy file", &|| {
        read(right.join("a[1].txt")).trim_end() == "edited"
    });
    assert!(!right.join("a1.txt").exists());

    send(&format!("{mkdir}new dir\r"));
    wait_for("mkdir", &|| left.join("new dir").is_dir());
    send(&format!("{delete}y"));
    wait_for("delete directory", &|| !left.join("new dir").exists());

    send(&format!("\t{end}{delete}y"));
    wait_for("delete file", &|| !right.join("a[1].txt").exists());
    assert!(left.join("a[1].txt").exists());
    send(&format!("\t{end}{move_key}y"));
    wait_for("move", &|| {
        !left.join("a[1].txt").exists() && read(right.join("a[1].txt")).trim_end() == "edited"
    });
    assert_eq!(read(left.join("a1.txt")), "decoy");

    // BusyBox on Windows would treat the unrepresentable name as "zz?.txt".
    std::fs::write(left.join("zz\u{65e5}.txt"), "unicode").unwrap();
    std::fs::write(left.join("zzx.txt"), "bystander").unwrap();
    send(&format!("g.\r{end}{delete}y"));

    manager.quit();
    assert_eq!(read(left.join("zzx.txt")), "bystander");
    #[cfg(windows)]
    assert_eq!(read(left.join("zz\u{65e5}.txt")), "unicode");
}

#[test]
fn lua_scripts_can_produce_and_consume_pipeline_streams() {
    let directory = TestDirectory::new();
    let producer = directory.0.join("pipeline producer.lua");
    let consumer = directory.0.join("pipeline consumer.lua");
    std::fs::write(&producer, "io.write('hello\\n')").unwrap();
    std::fs::write(
        &consumer,
        "local line = io.read('*l'); print(string.upper(line) .. ':' .. arg[1])",
    )
    .unwrap();
    let producer = shlex::try_quote(producer.to_str().unwrap()).unwrap();
    let consumer = shlex::try_quote(consumer.to_str().unwrap()).unwrap();
    let command = format!("{producer} | @run {consumer} argument");
    let output = rash_command(&directory)
        .args(["-c", &command])
        .output()
        .unwrap();
    assert_eq!(success(&output), "HELLO:argument\n");

    let command = format!("{producer} | {consumer} direct");
    let output = rash_command(&directory)
        .args(["-c", &command])
        .output()
        .unwrap();
    assert_eq!(success(&output), "HELLO:direct\n");

    let redirected = directory.0.join("lua-output.txt");
    let redirected_arg = shlex::try_quote(redirected.to_str().unwrap()).unwrap();
    let command = format!("{producer} | @run {consumer} saved > {redirected_arg}");
    let output = rash_command(&directory)
        .args(["-c", &command])
        .output()
        .unwrap();
    assert_eq!(success(&output), "");
    assert_eq!(
        std::fs::read_to_string(redirected)
            .unwrap()
            .replace("\r\n", "\n"),
        "HELLO:saved\n"
    );

    let directory_arg = shlex::try_quote(directory.0.to_str().unwrap()).unwrap();
    let command =
        format!("@cd {directory_arg}; {producer} | @run 'pipeline consumer.lua' relative");
    let output = rash_command(&directory)
        .args(["-c", &command])
        .output()
        .unwrap();
    assert_eq!(success(&output), "HELLO:relative\n");

    let failing = directory.0.join("fail.lua");
    std::fs::write(&failing, "os.exit(7)").unwrap();
    let failing = shlex::try_quote(failing.to_str().unwrap()).unwrap();
    let command = format!("{producer} | @run {failing}");
    let output = rash_command(&directory)
        .args(["-c", &command])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7));
}

#[cfg(any(unix, windows))]
#[test]
fn command_resolution_prefers_aliases_lua_busybox_then_path() {
    let directory = TestDirectory::new();
    let local = directory.0.join("local");
    let path_dir = directory.0.join("path");
    let lua_dir = directory.0.join("scripts folder");
    std::fs::create_dir(&local).unwrap();
    std::fs::create_dir(&path_dir).unwrap();
    std::fs::create_dir(&lua_dir).unwrap();
    #[cfg(windows)]
    let (busybox, source) = (
        directory.0.join("busybox.cmd"),
        "@echo off\r\nif \"%1\"==\"--list\" echo priority_tool\r\nif \"%1\"==\"--list\" exit /b 0\r\nexit /b 17\r\n",
    );
    #[cfg(unix)]
    let (busybox, source) = (
        directory.0.join("busybox"),
        "#!/bin/sh\nif [ \"$1\" = --list ]; then echo priority_tool; exit 0; fi\nexit 17\n",
    );
    std::fs::write(&busybox, source).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&busybox, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let config = directory.0.join("config.toml");
    std::fs::write(
        &config,
        format!(
            "[shell]\nbusybox = {:?}\nlua_dir = 'scripts folder'\n",
            busybox.to_string_lossy()
        ),
    )
    .unwrap();
    let executable = if cfg!(windows) {
        "priority_tool.exe"
    } else {
        "priority_tool"
    };
    std::fs::copy(env!("CARGO_BIN_EXE_rash"), path_dir.join(executable)).unwrap();
    let local_script = local.join("priority_tool.lua");
    let configured_script = lua_dir.join("priority_tool.lua");
    let path_script = path_dir.join("priority_tool.lua");
    std::fs::write(&local_script, "print('local'); os.exit(7)").unwrap();
    std::fs::write(&configured_script, "print('configured'); os.exit(9)").unwrap();
    std::fs::write(&path_script, "print('path'); os.exit(8)").unwrap();
    std::fs::write(local.join("alias_output.lua"), "print(arg[1])").unwrap();
    std::fs::write(lua_dir.join("configured_inner.lua"), "print('inner')").unwrap();
    std::fs::write(
        lua_dir.join("configured_outer.lua"),
        "assert(rash.run('configured_inner') == 0)",
    )
    .unwrap();
    let nested = local.join("nested");
    std::fs::create_dir(&nested).unwrap();
    std::fs::write(nested.join("args.lua"), "print(arg[1])").unwrap();
    std::fs::create_dir(path_dir.join("path_only")).unwrap();
    std::fs::write(
        path_dir.join("path_only").join("args.lua"),
        "print('wrong')",
    )
    .unwrap();
    std::fs::create_dir(lua_dir.join("path_only")).unwrap();
    std::fs::write(lua_dir.join("path_only").join("args.lua"), "print('wrong')").unwrap();
    let path = std::env::join_paths(std::iter::once(path_dir.clone()).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .unwrap();
    let run = |command: &str| {
        rash_command(&directory)
            .current_dir(&local)
            .env("PATH", &path)
            .args(["-c", command])
            .output()
            .unwrap()
    };
    for command in ["priority_tool", "priority_tool.lua", "@pwd | priority_tool"] {
        let output = run(command);
        assert_eq!(output.status.code(), Some(7), "{command}");
        assert_eq!(text(&output.stdout), "local\n", "{command}");
    }
    let output = run("@alias short=priority_tool; short");
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(text(&output.stdout), "local\n");
    for command in [
        "nested/args value",
        "@pwd | nested/args value",
        "@run nested/args value",
        "@pwd | @run nested/args value",
    ] {
        assert_eq!(success(&run(command)), "value\n", "{command}");
    }
    for command in ["path_only/args", "@pwd | path_only/args"] {
        assert_eq!(run(command).status.code(), Some(127), "{command}");
    }
    for command in [
        "@alias priority_tool=alias_output; priority_tool alias-wins",
        "@alias priority_tool.lua=alias_output; priority_tool.lua alias-wins",
        "@alias priority_tool=alias_output; @pwd | priority_tool alias-wins",
        "@alias @pwd=alias_output; @pwd alias-wins",
    ] {
        assert_eq!(success(&run(command)), "alias-wins\n", "{command}");
    }
    std::fs::remove_file(local_script).unwrap();
    for command in [
        "priority_tool",
        "priority_tool.lua",
        "@pwd | priority_tool",
        "@cd nested; priority_tool",
    ] {
        let output = run(command);
        assert_eq!(output.status.code(), Some(9), "{command}");
        assert_eq!(text(&output.stdout), "configured\n", "{command}");
    }
    assert_eq!(success(&run("@pwd | configured_outer")), "inner\n");
    assert_eq!(run("@run priority_tool").status.code(), Some(1));
    assert_eq!(run("./priority_tool").status.code(), Some(127));
    assert_eq!(run("@pwd | ./priority_tool").status.code(), Some(127));
    assert!(
        success(&run("@config shell")).contains(&format!("Lua directory: {}", lua_dir.display()))
    );
    std::fs::remove_file(configured_script).unwrap();
    for command in ["priority_tool", "priority_tool.lua", "@pwd | priority_tool"] {
        let output = run(command);
        assert_eq!(output.status.code(), Some(8), "{command}");
        assert_eq!(text(&output.stdout), "path\n", "{command}");
    }
    std::fs::remove_file(path_script).unwrap();
    for command in ["priority_tool", "@pwd | priority_tool"] {
        assert_eq!(run(command).status.code(), Some(17), "{command}");
    }
    std::fs::write(&config, "[shell]\nbusybox = false\n").unwrap();
    assert!(success(&run("priority_tool --version")).starts_with("rash "));
    for command in [
        "nonexistent_priority.lua",
        "@pwd | nonexistent_priority.lua",
    ] {
        assert_eq!(run(command).status.code(), Some(127), "{command}");
    }
    #[cfg(windows)]
    {
        std::fs::copy(
            env!("CARGO_BIN_EXE_rash"),
            path_dir.join("fallback.lua.exe"),
        )
        .unwrap();
        for command in ["fallback.lua --version", "@pwd | fallback.lua --version"] {
            assert!(success(&run(command)).starts_with("rash "), "{command}");
        }
    }
}

#[test]
fn lua_directory_defaults_to_examples_relative_to_executable() {
    let directory = TestDirectory::new();
    let layout = directory.0.join("distribution with spaces");
    let bin = layout.join("target").join("debug");
    let examples = layout.join("examples");
    let working = directory.0.join("working");
    let path_dir = directory.0.join("path");
    let override_dir = directory.0.join("override");
    for path in [&bin, &examples, &working, &path_dir, &override_dir] {
        std::fs::create_dir_all(path).unwrap();
    }
    let binary = bin.join(if cfg!(windows) { "rash.exe" } else { "rash" });
    std::fs::copy(env!("CARGO_BIN_EXE_rash"), &binary).unwrap();
    std::fs::write(
        directory.0.join("config.toml"),
        "[shell]\nbusybox = false\n",
    )
    .unwrap();
    std::fs::write(working.join("directory_choice.lua"), "print('local')").unwrap();
    std::fs::write(examples.join("directory_choice.lua"), "print('default')").unwrap();
    std::fs::write(path_dir.join("directory_choice.lua"), "print('path')").unwrap();
    std::fs::write(examples.join("default_inner.lua"), "print('nested')").unwrap();
    std::fs::write(
        examples.join("default_outer.lua"),
        "assert(rash.run('default_inner') == 0)",
    )
    .unwrap();
    let path = std::env::join_paths(std::iter::once(path_dir).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    let run = |command: &str| {
        Command::new(&binary)
            .current_dir(&working)
            .env("RASH_CONFIG_DIR", &directory.0)
            .env("PATH", &path)
            .args(["-c", command])
            .output()
            .unwrap()
    };

    assert_eq!(success(&run("directory_choice")), "local\n");
    std::fs::remove_file(working.join("directory_choice.lua")).unwrap();
    for command in [
        "directory_choice",
        "directory_choice.lua",
        "@pwd | directory_choice",
    ] {
        assert_eq!(success(&run(command)), "default\n", "{command}");
    }
    assert_eq!(success(&run("@pwd | default_outer")), "nested\n");
    assert!(
        success(&run("@config shell")).contains(&format!("Lua directory: {}", examples.display()))
    );
    assert_eq!(run("@run directory_choice").status.code(), Some(1));
    assert_eq!(run("./directory_choice").status.code(), Some(127));

    std::fs::write(
        directory.0.join("config.toml"),
        "[shell]\nbusybox = false\nlua_dir = 'override'\n",
    )
    .unwrap();
    assert_eq!(success(&run("directory_choice")), "path\n");
    std::fs::write(
        override_dir.join("directory_choice.lua"),
        "print('override')",
    )
    .unwrap();
    assert_eq!(success(&run("directory_choice")), "override\n");
}

#[test]
fn config_file_names_the_raylib_library_unless_the_environment_does() {
    let directory = TestDirectory::new();
    std::fs::write(
        directory.0.join("config.toml"),
        "[shell]\nraylib = 'configured.dll'\n",
    )
    .unwrap();
    let status = |variable: Option<&Path>| {
        let mut command = rash_command(&directory);
        command.env_remove("RASH_RAYLIB").args(["-c", "@status"]);
        if let Some(path) = variable {
            command.env("RASH_RAYLIB", path);
        }
        success(&command.output().unwrap())
    };

    let configured = directory.0.join("configured.dll");
    assert!(status(None).contains(&format!(
        "raylib library: not found ({})",
        configured.display()
    )));

    let variable = directory.0.join("variable.dll");
    assert!(status(Some(&variable)).contains(&format!(
        "raylib library: not found ({})",
        variable.display()
    )));
}

#[test]
fn lua_directory_accepts_absolute_paths_and_reports_invalid_settings() {
    let directory = TestDirectory::new();
    let lua_dir = directory.0.join("absolute scripts");
    let work_dir = directory.0.join("work");
    std::fs::create_dir(&lua_dir).unwrap();
    std::fs::create_dir(&work_dir).unwrap();
    std::fs::write(lua_dir.join("rash_configured_script.lua"), "print('found')").unwrap();
    let config = directory.0.join("config.toml");
    std::fs::write(
        &config,
        format!("[shell]\nlua_dir = {:?}\n", lua_dir.to_string_lossy()),
    )
    .unwrap();
    let run = |command: &str| {
        rash_command(&directory)
            .current_dir(&work_dir)
            .args(["-c", command])
            .output()
            .unwrap()
    };
    assert_eq!(success(&run("rash_configured_script")), "found\n");

    for setting in ["42", "''"] {
        std::fs::write(&config, format!("[shell]\nlua_dir = {setting}\n")).unwrap();
        let output = run("rash_configured_script");
        assert_eq!(output.status.code(), Some(127));
        assert!(text(&output.stderr).contains("shell.lua_dir must be a non-empty string"));
        let mut default = PathBuf::from(env!("CARGO_BIN_EXE_rash"));
        default.pop();
        default.pop();
        default.pop();
        default.push("examples");
        assert!(success(&run("@config shell"))
            .contains(&format!("Lua directory: {}", default.display())));
    }
}

#[test]
fn lua_pipeline_stages_inherit_shell_state_without_changing_the_parent() {
    let directory = TestDirectory::new();
    std::fs::write(
        directory.0.join("config.toml"),
        "[environment]\nRASH_PIPELINE_TEST_VALUE = 'configured'\n",
    )
    .unwrap();
    let script = directory.0.join("state.lua");
    std::fs::write(
        &script,
        "assert(rash.run('@alias') == 0)\n\
         assert(rash.run('@alias child_only=pwd') == 0)\n\
         print(os.getenv('RASH_PIPELINE_TEST_VALUE'))\n\
         assert(os.getenv('RASH_INTERNAL_PIPELINE_STATE') == nil)\n\
         assert(os.getenv('RASH_INTERNAL_PIPELINE_DIR') == nil)\n\
         io.read('*a')",
    )
    .unwrap();
    let script = shlex::try_quote(script.to_str().unwrap()).unwrap();
    let command = format!(
        "@alias session_alias=pwd; @set RASH_PIPELINE_TEST_VALUE=changed; \
         @pwd | @run {script}; @alias"
    );
    let output = rash_command(&directory)
        .args(["-c", &command])
        .output()
        .unwrap();
    let output = success(&output);
    assert_eq!(output.matches("session_alias=pwd").count(), 2, "{output}");
    assert!(output.contains("changed\n"), "{output}");
    assert!(!output.contains("child_only"), "{output}");
}

#[test]
fn builtin_pipeline_output_streams_more_than_a_pipe_buffer() {
    let directory = TestDirectory::new();
    let database = directory.0.join("history.sqlite3");
    let mut db = rusqlite::Connection::open(database).unwrap();
    db.execute_batch(
        "CREATE TABLE commands (id INTEGER PRIMARY KEY, command TEXT NOT NULL, \
         timestamp TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP, cwd TEXT NOT NULL, status INTEGER);",
    )
    .unwrap();
    let transaction = db.transaction().unwrap();
    for index in 0..1500 {
        let command = format!("{index:04}-{}", "x".repeat(1024));
        transaction
            .execute(
                "INSERT INTO commands (command, cwd, status) VALUES (?1, 'cwd', 0)",
                [&command],
            )
            .unwrap();
    }
    transaction.commit().unwrap();
    drop(db);

    let script = directory.0.join("count.lua");
    let marker = directory.0.join("started.txt");
    let gate = directory.0.join("continue.txt");
    std::fs::write(
        &script,
        "assert(io.read('*l'))\n\
         local marker = assert(io.open(arg[1], 'w')); marker:write('ready'); marker:close()\n\
         for i = 1, 1000 do\n\
           local gate = io.open(arg[2], 'r')\n\
           if gate then gate:close(); break end\n\
           rash.sleep(0.01)\n\
         end\n\
         local count = 1; for line in io.lines() do count = count + 1 end; print(count)",
    )
    .unwrap();
    let script = shlex::try_quote(script.to_str().unwrap()).unwrap();
    let marker_arg = shlex::try_quote(marker.to_str().unwrap()).unwrap();
    let gate_arg = shlex::try_quote(gate.to_str().unwrap()).unwrap();
    let command = format!("@history | @run {script} {marker_arg} {gate_arg}");
    let mut child = rash_command(&directory)
        .args(["-c", &command])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    for _ in 0..500 {
        if marker.exists() || child.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if !marker.exists() {
        let _ = child.kill();
        let output = child.wait_with_output().unwrap();
        panic!("consumer did not receive data: {}", text(&output.stderr));
    }
    assert!(child.try_wait().unwrap().is_none());
    std::fs::write(&gate, "continue").unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(success(&output), "1500\n");

    let early = directory.0.join("early.lua");
    std::fs::write(&early, "assert(io.read('*l')); print('done')").unwrap();
    let early = shlex::try_quote(early.to_str().unwrap()).unwrap();
    let output = rash_command(&directory)
        .args(["-c", &format!("@history | @run {early}")])
        .output()
        .unwrap();
    assert_eq!(success(&output), "done\n");
    assert!(!text(&output.stderr).to_lowercase().contains("broken pipe"));
}

#[test]
fn history_expansion_can_start_a_command_chain() {
    let directory = TestDirectory::new();
    let first = rash_command(&directory)
        .args(["-c", "@alias first=pwd"])
        .output()
        .unwrap();
    assert_eq!(success(&first), "");
    let second = rash_command(&directory)
        .args(["-c", "!! && @alias second=pwd"])
        .output()
        .unwrap();
    assert_eq!(success(&second), "@alias first=pwd && @alias second=pwd\n");
    let db = rusqlite::Connection::open(directory.0.join("history.sqlite3")).unwrap();
    let commands = db
        .prepare("SELECT command FROM commands ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        commands,
        ["@alias first=pwd", "@alias first=pwd && @alias second=pwd"]
    );
}

#[test]
fn status_reports_the_embedded_lua_runtime_and_application() {
    let lua_version = success(&rash(&["-l", "print(_VERSION)"]));
    for output in [
        rash(&["-c", "@status"]),
        rash(&["-l", "assert(rash.run('@status') == 0)"]),
    ] {
        let output = success(&output);
        assert!(output.contains(&format!("RASH version: {}", env!("CARGO_PKG_VERSION"))));
        assert!(output.contains(&format!("Lua runtime: {} (embedded)", lua_version.trim())));
        assert!(output.contains("Lua state: fresh per invocation"));
        assert!(output.contains("Native C module loading: disabled"));
        assert!(output.contains("Script sandbox: none"));
        assert!(!output.contains("Legacy BASIC"));
    }
}

#[test]
fn lua_exec_preserves_argument_boundaries_and_child_status() {
    let directory = TestDirectory::new();
    let script = directory.0.join("exec.lua");
    std::fs::write(
        &script,
        r#"local status = rash.exec(arg[1], {"-l", "assert('a b' == 'a b'); os.exit(7)"})
           assert(status == 7)
           assert(rash.exec(arg[1], {"-c", "@pwd"}) == 0)
           assert(not pcall(rash.exec, arg[1], {"-l", 2}))"#,
    )
    .unwrap();
    let output = rash_command(&directory)
        .args([script.to_str().unwrap(), env!("CARGO_BIN_EXE_rash")])
        .output()
        .unwrap();
    assert_eq!(
        success(&output),
        format!("{}\n", Path::new(env!("CARGO_MANIFEST_DIR")).display())
    );
    let history = directory.0.join("history.sqlite3");
    assert!(history.is_file());
    let db = rusqlite::Connection::open(history).unwrap();
    let command: String = db
        .query_row("SELECT command FROM commands", [], |row| row.get(0))
        .unwrap();
    assert_eq!(command, "@pwd");
}

#[test]
fn seeded_random_service_is_repeatable() {
    let command = "rash.seed_random(42); print(rash.random(-4, 4)); print(rash.random(1, 100000))";
    let first = success(&rash(&["-l", command]));
    assert_eq!(first, success(&rash(&["-l", command])));
    let values: Vec<i64> = first.lines().map(|line| line.parse().unwrap()).collect();
    assert_eq!(values.len(), 2);
    assert!((-4..=4).contains(&values[0]));
    assert!((1..=100000).contains(&values[1]));
}

#[test]
fn lua_examples_pass_syntax_checks_without_execution() {
    for entry in std::fs::read_dir(example("")).unwrap() {
        let path = entry.unwrap().path();
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lua"))
        {
            let output = rash(&["--check", path.to_str().unwrap()]);
            assert!(
                output.status.success(),
                "{}: {}",
                path.display(),
                text(&output.stderr)
            );
        }
    }
    let directory = TestDirectory::new();
    let file = directory.0.join("check.lua");
    std::fs::write(&file, "error('must not execute')\n").unwrap();
    assert!(rash(&["--check", file.to_str().unwrap()]).status.success());
    std::fs::write(&file, "if then\n").unwrap();
    assert_eq!(
        rash(&["--check", file.to_str().unwrap()]).status.code(),
        Some(1)
    );
}

#[test]
fn basic_files_are_rejected_by_all_script_entry_points() {
    let directory = TestDirectory::new();
    let file = directory.0.join("old script.BAS");
    std::fs::write(&file, "os.exit(7)").unwrap();
    let path = file.to_str().unwrap();
    for output in [
        rash(&[path]),
        rash(&["--check", path]),
        rash(&["-c", &format!("@run '{path}'")]),
        rash(&["-c", &format!("'{path}'")]),
    ] {
        assert_eq!(output.status.code(), Some(1));
        assert!(text(&output.stderr).contains("BASIC scripts are no longer supported"));
    }

    let extensionless = directory.0.join("script");
    std::fs::write(&extensionless, "os.exit(7)").unwrap();
    assert_eq!(
        rash(&[extensionless.to_str().unwrap()]).status.code(),
        Some(7)
    );
    assert!(rash(&["--check", extensionless.to_str().unwrap()])
        .status
        .success());
}

fn pi_reference(digits: u32) -> String {
    fn atan_inverse(inverse: u32, scale: &BigInt) -> BigInt {
        let mut power = scale / inverse;
        let mut sum = BigInt::zero();
        let mut n = 0u32;
        loop {
            let term = &power / (2 * n + 1);
            if term.is_zero() {
                break;
            }
            if n % 2 == 0 {
                sum += term
            } else {
                sum -= term
            }
            power /= inverse * inverse;
            n += 1;
        }
        sum
    }
    if digits == 0 {
        return "3.\n".into();
    }
    let scale = BigInt::from(10u32).pow(digits + 20);
    let pi = (16 * atan_inverse(5, &scale) - 4 * atan_inverse(239, &scale))
        / BigInt::from(10u32).pow(20);
    let text = format!("{pi}");
    format!("{}.{}\n", &text[..1], &text[1..])
}

#[test]
fn lua_pi_preserves_arbitrary_precision() {
    for digits in [0, 20, 1000] {
        let output = run_example("pi_digits.lua", &[&digits.to_string()]);
        assert_eq!(success(&output), pi_reference(digits));
    }
}

#[test]
fn migrated_sieve_and_quicksort_produce_correct_results() {
    for (limit, primes, composites, neither, largest) in [
        ("0", 0, 0, 0, "N/A"),
        ("10", 4, 5, 1, "7"),
        ("1624", 257, 1366, 1, "1621"),
    ] {
        let lua = success(&run_example("sieve.lua", &[limit]));
        assert!(lua.contains(&format!("Prime numbers found: {primes}. Composite numbers identified: {composites}. Neither prime nor composite: {neither}")), "{lua}");
        assert!(
            lua.contains(&format!("Largest prime found: {largest}")),
            "{lua}"
        );
    }
    assert_eq!(run_example("sieve.lua", &["-5"]).status.code(), Some(2));
    assert_eq!(
        run_example("quicksort.lua", &["invalid"]).status.code(),
        Some(2)
    );
    let output = success(&run_example("quicksort.lua", &["100"]));
    let lists: Vec<Vec<i64>> = output
        .lines()
        .filter(|line| line.starts_with('['))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lists.len(), 2);
    assert_eq!(lists[0].len(), 100);
    let mut expected = lists[0].clone();
    expected.sort_unstable();
    assert_eq!(lists[1], expected);
}

#[test]
fn dungeon_produces_seeded_maps() {
    let small = ["-W", "5", "-H", "5", "-m", "5", "-s", "1"];
    assert_eq!(
        success(&run_example("bsp_dungeon.lua", &small)),
        "-----\n|...|\n|...|\n|...|\n-----\n"
    );
    let larger = ["-W", "40", "-H", "20", "-m", "6", "-s", "42"];
    assert_eq!(
        success(&run_example("bsp_dungeon.lua", &larger)),
        success(&run_example("bsp_dungeon.lua", &larger))
    );
    assert_eq!(
        run_example("bsp_dungeon.lua", &["-W", "4"]).status.code(),
        Some(2)
    );
}

#[test]
fn migrated_game_of_life_handles_seeds_and_pattern_formats() {
    let args = ["-w", "8", "-H", "4", "-g", "0", "-s", "42"];
    let lua = success(&run_example("game_of_life.lua", &args))
        .replace("\x1b[2J", "")
        .replace("\x1b[H", "")
        .replace("\x1b[0m", "");
    assert_eq!(
        lua.split("Generation:").next(),
        Some("    @  @\n@   @ @@\n       @\n    @  @\n")
    );
    assert!(lua.contains("Generation: 0 | Alive: 9 | Dead: 23 | Total: 32"));

    let directory = TestDirectory::new();
    for (name, pattern) in [
        ("blinker.cells", "!Name: blinker\nOOO\n"),
        (
            "blinker.rle",
            "#N blinker\nx = 3, y = 1, rule = B3/S23\n3o!\n",
        ),
    ] {
        let path = directory.0.join(name);
        std::fs::write(&path, pattern).unwrap();
        let output = run_example(
            "game_of_life.lua",
            &[
                "-w",
                "5",
                "-H",
                "5",
                "-g",
                "2",
                "-f",
                path.to_str().unwrap(),
            ],
        );
        let output = success(&output);
        assert!(output.contains("Generation: 0 | Alive: 3"), "{output}");
        assert!(output.contains("Generation: 2 | Alive: 3"), "{output}");
        assert!(
            output.contains("Termination reason: OSCILLATION (Period 2)"),
            "{output}"
        );
        assert!(output.contains("Name: blinker"), "{output}");
    }
    assert_eq!(
        run_example("game_of_life.lua", &["-w", "0"]).status.code(),
        Some(2)
    );
}

#[test]
fn game_of_life_accepts_pattern_arguments_and_sizes_default_field() {
    let pattern = "examples/life_files/20cQuadratic.rle";
    let directory = TestDirectory::new();
    let command = format!("@run examples/game_of_life.lua {pattern} -g 0");
    let output = rash_command(&directory)
        .args(["-c", &command])
        .output()
        .unwrap();
    let output = success(&output);
    assert!(
        output.contains("Pattern: 97x33 | Offset: (0,0)"),
        "{output}"
    );
    assert!(output.contains("Initial living: 20"), "{output}");
    assert!(output.contains("Total cells: 3201"), "{output}");

    let output = success(&run_example(
        "game_of_life.lua",
        &["--file", pattern, "-g", "0", "-x", "2", "-y", "3"],
    ));
    assert!(output.contains("Offset: (2,3)"), "{output}");
    assert!(output.contains("Total cells: 3564"), "{output}");

    let positioned = directory.0.join("positioned pattern.rle");
    std::fs::write(&positioned, "#P 80 21\nx = 1, y = 1\no!\n").unwrap();
    let positioned = positioned.to_str().unwrap();
    for args in [vec![positioned], vec!["--", positioned]] {
        let output = success(&run_example("game_of_life.lua", &args));
        assert!(output.contains("Offset: (80,21)"), "{output}");
        assert!(output.contains("Total cells: 1782"), "{output}");
    }

    let output = run_example("game_of_life.lua", &[pattern, "--width=96", "-g", "0"]);
    assert!(!output.status.success());
    assert!(text(&output.stderr).contains("exceed field dimensions"));

    for args in [
        vec![pattern, "another.rle"],
        vec!["-f", pattern, pattern],
        vec![pattern, "--unknown"],
    ] {
        let output = run_example("game_of_life.lua", &args);
        assert!(!output.status.success(), "{args:?}");
        assert!(!output.stderr.is_empty(), "{args:?}");
    }
}

#[test]
fn terminal_size_is_unavailable_for_redirected_output() {
    let output = rash(&[
        "-l",
        "local w, h = rash.terminal_size(); assert(w == nil and h == nil)",
    ]);
    success(&output);
}

#[test]
fn analog_clock_draws_local_time_and_handles_terminal_resize() {
    let output = rash(&[
        "-l",
        r##"
local frames, size_calls, time_calls = {}, 0, 0
rash.terminal_size = function()
    size_calls = size_calls + 1
    if size_calls == 1 then return 41, 23 end
    if size_calls == 2 then return 61, 31 end
    if size_calls == 3 then return 8, 3 end
end
rash.enable_ansi = function() return true end
rash.sleep = function(seconds) assert(seconds == 0.25) end
os.time = function() time_calls = time_calls + 1; return time_calls end
os.date = function(format, now)
    assert(format == "*t")
    return {hour = 3, min = 0, sec = 29 + now}
end
local write, flush = io.write, io.flush
io.write = function(text) frames[#frames + 1] = text; return true end
io.flush = function() return true end
dofile("examples/analog_clock.lua")
io.write, io.flush = write, flush
assert(#frames == 3)
local first, second, small = frames[1], frames[2], frames[3]
local function row(frame, n)
    return assert(frame:match("\27%[" .. n .. ";1H([^\27]*)"))
end
assert(#row(first, 1) == 41)
assert(row(first, 7):sub(21, 21) == "+")
assert(row(first, 11):sub(27, 27) == "#")
assert(row(first, 17):sub(21, 21) == "*")
assert(first:find("03:00:30", 1, true))
assert(#row(second, 1) == 61)
assert(second:find("\27[31;1H", 1, true))
assert(second:find("03:00:31", 1, true))
assert(#row(small, 1) == 8)
assert(small:find("03:00:32", 1, true))
"##,
    ]);
    success(&output);
}

#[test]
fn analog_clock_prints_one_frame_with_current_local_time_when_redirected() {
    let before = chrono::Local::now();
    let output = success(&run_example("analog_clock.lua", &[]));
    let after = chrono::Local::now();
    assert!(!output.contains('\x1b'));
    let lines: Vec<_> = output.lines().collect();
    assert_eq!(lines.len(), 24);
    assert!(lines[..23].iter().all(|line| line.len() == 80));
    assert!(lines.iter().any(|line| line.contains('@')));
    let actual = lines[23];
    let start = before.timestamp();
    let end = after.timestamp();
    assert!(
        (start..=end).any(|second| {
            chrono::DateTime::from_timestamp(second, 0)
                .unwrap()
                .with_timezone(&chrono::Local)
                .format("%H:%M:%S")
                .to_string()
                == actual
        }),
        "unexpected local time: {actual}"
    );
}

#[test]
fn game_of_life_bounds_frame_and_status_to_detected_screen() {
    let output = rash(&[
        "-l",
        "rash.terminal_size = function() return 15, 8 end; \
         arg = {'-g', '0', '-p', '0'}; dofile('examples/game_of_life.lua')",
    ]);
    let output = success(&output)
        .replace("\x1b[2J", "")
        .replace("\x1b[H", "")
        .replace("\x1b[0m", "");
    let lines: Vec<_> = output
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .collect();
    assert_eq!(&lines[..5], &["               "; 5]);
    assert_eq!(lines[5], "Generation: 0 |");
    assert!(output.contains("Total cells: 75"), "{output}");
}

#[test]
fn migrated_file_examples_use_regex_and_metadata() {
    let directory = TestDirectory::new();
    std::fs::write(directory.0.join("alpha.txt"), "hello").unwrap();
    std::fs::write(directory.0.join("beta.bin"), "world").unwrap();
    let path = directory.0.to_str().unwrap();
    let output = success(&run_example("regex_files.lua", &[r"^alpha\.txt$", path]));
    assert!(output.contains("alpha.txt"));
    assert!(!output.contains("beta.bin"));
    let output = success(&run_example("file_report.lua", &[path]));
    assert!(output.contains("Name\tPath\tSize (bytes)"));
    assert!(output.contains("alpha.txt"));
    assert!(output.contains("beta.bin"));
}
