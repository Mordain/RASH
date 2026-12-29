use num_bigint::BigInt;
use num_traits::Zero;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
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
    std::fs::write(&config, "[shell]\nprompt = 'isolated> '\nbusybox = false\n").unwrap();

    let output = rash_command(&directory)
        .args(["-c", "config"])
        .output()
        .unwrap();
    let output = success(&output);
    assert!(output.contains("isolated> "));
    assert!(output.contains(&format!("{} (loaded)", config.display())));
    assert!(output.contains(&history.display().to_string()));
    assert!(output.contains(&directory.0.join("startup.lua").display().to_string()));
    assert!(history.is_file());

    let db = rusqlite::Connection::open(&history).unwrap();
    let command: String = db
        .query_row("SELECT command FROM commands", [], |row| row.get(0))
        .unwrap();
    assert_eq!(command, "config");
}

#[test]
fn config_directory_override_must_be_absolute() {
    let directory = TestDirectory::new();
    for path in ["", "relative"] {
        let output = rash_command(&directory)
            .env("RASH_CONFIG_DIR", path)
            .args(["-c", "pwd"])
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
        success(&rash(&["-c", "print 'hello ' world"])),
        "hello world"
    );
    assert_eq!(success(&rash(&["-c", "println '1 + 2'"])), "1 + 2\n");
    assert_eq!(success(&rash(&["-c", "println"])), "\n");
}

#[test]
fn status_reports_the_embedded_lua_runtime_and_application() {
    let lua_version = success(&rash(&["-l", "print(_VERSION)"]));
    for output in [
        rash(&["-c", "status"]),
        rash(&["-l", "assert(rash.run('status') == 0)"]),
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
           assert(rash.exec(arg[1], {"-c", "print nested"}) == 0)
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
    assert_eq!(command, "print nested");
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
        rash(&["-c", &format!("run '{path}'")]),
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
