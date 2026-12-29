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
fn shell_print_builtins_concatenate_without_evaluating_expressions() {
    assert_eq!(
        success(&rash(&["-c", "@print 'hello ' world"])),
        "hello world"
    );
    assert_eq!(success(&rash(&["-c", "@println '1 + 2'"])), "1 + 2\n");
    assert_eq!(success(&rash(&["-c", "@println"])), "\n");
}

#[test]
fn watch_reports_invalid_arguments_without_starting_a_command() {
    for command in [
        "@watch",
        "@watch -n 0 @println should-not-run",
        "@watch -n nope @println should-not-run",
        "@watch -x @println should-not-run",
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
    assert_eq!(success(&run("@PRINTLN --version")), "--version\n");
    let filter = if cfg!(windows) { "findstr" } else { "grep" };
    assert!(success(&run(&format!("println --version | {filter} rash"))).starts_with("rash "));
    assert_eq!(
        success(&run("@alias say=@println; say via-alias")),
        "via-alias\n"
    );
    assert_eq!(
        success(&run(&format!(
            "@alias say=@println; say via-alias | {filter} via-alias"
        ))),
        "via-alias\n"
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
    assert_eq!(success(&run("@println needle | rash_filter")), "needle\n");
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
    let output = run("@println input | rash_failure");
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
    for (command, expected, status) in [
        ("@print A && @print B", "AB", 0),
        ("@run && @print bad", "", 1),
        ("@run || @print B", "B", 0),
        ("@print A || @print bad", "A", 0),
        ("@run; @print B", "B", 0),
        ("@run && @print bad || @print C", "C", 0),
        ("@print A || @print bad && @print B", "AB", 0),
        ("@run || @print A && @print B", "AB", 0),
        ("@print A && @run", "A", 1),
        ("@run && @print bad; @print B", "B", 0),
        ("@print A;", "A", 0),
        (
            "@set RASH_CHAIN_TEST=works; @print $RASH_CHAIN_TEST",
            "works",
            0,
        ),
    ] {
        let output = rash_command(&directory)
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
    for (command, expected) in [
        ("@print 'x;&&||'; @print '雪'", "x;&&||雪"),
        (r"@print a\;b; @print \&\&; @print \|\|", "a;b&&||"),
        ("@print A # ; @print bad", "A"),
        ("@print A; # && @print bad", "A"),
    ] {
        let output = rash_command(&directory)
            .args(["-c", command])
            .output()
            .unwrap();
        assert_eq!(success(&output), expected, "{command}");
    }
    for command in [
        "@print leaked &&",
        "@print leaked || # comment",
        "@print leaked; ; @print bad",
        "@print leaked; | @print bad",
        "@print leaked ||| @print bad",
        "@print leaked; @print 'unterminated",
    ] {
        let output = rash_command(&directory)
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
    let filter = if cfg!(windows) { "findstr" } else { "grep" };
    let command = format!("@println hello | {filter} hello && @print done");
    let output = rash_command(&directory)
        .args(["-c", &command])
        .output()
        .unwrap();
    assert_eq!(success(&output), "hello\ndone");
    let command = format!("@println hello | {filter} missing || @print fallback");
    let output = rash_command(&directory)
        .args(["-c", &command])
        .output()
        .unwrap();
    assert_eq!(success(&output), "fallback");

    let output_path = directory.0.join("chain-output.txt");
    let skipped_path = directory.0.join("skipped-output.txt");
    let output_arg = shlex::try_quote(output_path.to_str().unwrap()).unwrap();
    let skipped_arg = shlex::try_quote(skipped_path.to_str().unwrap()).unwrap();
    let command = format!(
        "@print one > {output_arg}; @print two >> {output_arg}; @run && @print bad > {skipped_arg}"
    );
    let output = rash_command(&directory)
        .args(["-c", &command])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(std::fs::read_to_string(output_path).unwrap(), "onetwo");
    assert!(!skipped_path.exists());

    let output = rash_command(&directory)
        .args(["-l", "assert(rash.run('@run || @print lua') == 0)"])
        .output()
        .unwrap();
    assert_eq!(success(&output), "lua");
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

    let command = format!("@println hello | {consumer} direct");
    let output = rash_command(&directory)
        .args(["-c", &command])
        .output()
        .unwrap();
    assert_eq!(success(&output), "HELLO:direct\n");

    let redirected = directory.0.join("lua-output.txt");
    let redirected_arg = shlex::try_quote(redirected.to_str().unwrap()).unwrap();
    let command = format!("@println hello | @run {consumer} saved > {redirected_arg}");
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
        format!("@cd {directory_arg}; @println hello | @run 'pipeline consumer.lua' relative");
    let output = rash_command(&directory)
        .args(["-c", &command])
        .output()
        .unwrap();
    assert_eq!(success(&output), "HELLO:relative\n");

    let failing = directory.0.join("fail.lua");
    std::fs::write(&failing, "os.exit(7)").unwrap();
    let failing = shlex::try_quote(failing.to_str().unwrap()).unwrap();
    let command = format!("@println hello | @run {failing}");
    let output = rash_command(&directory)
        .args(["-c", &command])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7));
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
         @print input | @run {script}; @alias"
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
        .args(["-c", "@print first"])
        .output()
        .unwrap();
    assert_eq!(success(&first), "first");
    let second = rash_command(&directory)
        .args(["-c", "!! && @print later"])
        .output()
        .unwrap();
    assert_eq!(success(&second), "@print first && @print later\nfirstlater");
    let db = rusqlite::Connection::open(directory.0.join("history.sqlite3")).unwrap();
    let commands = db
        .prepare("SELECT command FROM commands ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(commands, ["@print first", "@print first && @print later"]);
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
           assert(rash.exec(arg[1], {"-c", "@print nested"}) == 0)
           assert(not pcall(rash.exec, arg[1], {"-l", 2}))"#,
    )
    .unwrap();
    let output = rash_command(&directory)
        .args([script.to_str().unwrap(), env!("CARGO_BIN_EXE_rash")])
        .output()
        .unwrap();
    assert_eq!(success(&output), "nested");
    let history = directory.0.join("history.sqlite3");
    assert!(history.is_file());
    let db = rusqlite::Connection::open(history).unwrap();
    let command: String = db
        .query_row("SELECT command FROM commands", [], |row| row.get(0))
        .unwrap();
    assert_eq!(command, "@print nested");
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
