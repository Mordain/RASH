mod completion;
mod formatting;
mod gfx;
mod history;
mod lua;
mod picture;
mod process_status;
mod services;
mod shell;
mod terminal_input;

use clap::{CommandFactory, Parser};
use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "rash",
    version,
    about = "RASH command shell",
    disable_help_flag = true
)]
struct Cli {
    #[arg(long, hide = true)]
    internal_pipeline: bool,
    /// Set the configuration directory (absolute path; overrides RASH_CONFIG_DIR)
    #[arg(short = 'd', long, value_name = "DIRECTORY")]
    config_dir: Option<PathBuf>,
    /// Print help
    #[arg(short = 'h', long)]
    help: bool,
    /// Execute a shell command
    #[arg(short = 'c')]
    command: Option<String>,
    /// Execute a Lua command
    #[arg(short = 'l', allow_hyphen_values = true, conflicts_with_all = ["command", "check", "script_and_args"])]
    lua_command: Option<String>,
    /// Start an interactive Lua session
    #[arg(short = 'i', long, conflicts_with_all = ["command", "lua_command", "check", "script_and_args", "internal_pipeline"])]
    lua_repl: bool,
    /// Check Lua syntax without running
    #[arg(long)]
    check: Option<PathBuf>,
    /// Lua script followed by its arguments
    #[arg(
        value_name = "SCRIPT",
        trailing_var_arg = true,
        allow_hyphen_values = true
    )]
    script_and_args: Vec<OsString>,
}

fn main() {
    let cli = Cli::parse();
    if cli.help {
        let directory = match shell::config_dir(cli.config_dir.as_deref()) {
            Ok(path) => path.display().to_string(),
            Err(error) => format!("unavailable ({error})"),
        };
        let mut command =
            Cli::command().after_help(format!("Configuration directory: {directory}"));
        if let Err(error) = command.print_help() {
            eprintln!("rash: cannot print help: {error}");
            std::process::exit(1);
        }
        println!();
        return;
    }
    if let Some(directory) = cli.config_dir.as_deref() {
        if let Err(error) = shell::config_dir(Some(directory)) {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
    if cli.command.is_none() {
        if let Some(path) = &cli.check {
            let result = lua::read_script(path).and_then(|source| {
                lua::check(&source, &path.display().to_string()).map_err(|error| error.to_string())
            });
            let status = match result {
                Ok(()) => {
                    println!("{}: syntax OK", path.display());
                    0
                }
                Err(error) => {
                    eprintln!("{}", error);
                    1
                }
            };
            std::process::exit(status);
        }
    }
    let shell = if cli.internal_pipeline {
        let directory = std::env::var_os("RASH_INTERNAL_PIPELINE_DIR");
        let state = std::env::var("RASH_INTERNAL_PIPELINE_STATE");
        std::env::remove_var("RASH_INTERNAL_PIPELINE_DIR");
        std::env::remove_var("RASH_INTERNAL_PIPELINE_STATE");
        match (directory, state) {
            (Some(directory), Ok(state)) => shell::Shell::new_pipeline(directory.into(), &state),
            _ => Err("missing pipeline context".into()),
        }
    } else {
        shell::Shell::new(cli.config_dir.as_deref())
    };
    let mut shell = match shell {
        Ok(shell) => shell,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    };

    let status = if let Some(command) = cli.command {
        shell.execute_line(&command)
    } else if let Some(command) = cli.lua_command {
        shell.execute_lua(&command)
    } else if cli.lua_repl {
        shell.lua_repl()
    } else if !cli.script_and_args.is_empty() {
        let mut arguments = cli.script_and_args.into_iter();
        let script = PathBuf::from(arguments.next().expect("script is present"));
        let args = arguments
            .map(|argument| {
                argument
                    .into_string()
                    .map_err(|_| "rash: script arguments must be valid UTF-8")
            })
            .collect::<Result<Vec<_>, _>>();
        match args {
            Ok(args) => shell.execute_script(&script, &args),
            Err(error) => {
                eprintln!("{error}");
                2
            }
        }
    } else {
        shell.repl()
    };

    std::process::exit(status);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_help_and_options_are_passed_to_the_script() {
        let cli = Cli::try_parse_from(["rash", "example.lua", "--help", "-H", "5"]).unwrap();
        assert_eq!(
            cli.script_and_args,
            ["example.lua", "--help", "-H", "5"]
                .into_iter()
                .map(OsString::from)
                .collect::<Vec<_>>()
        );
        assert!(!cli.help);
        assert!(cli.config_dir.is_none());
        assert!(Cli::try_parse_from(["rash", "--help"]).unwrap().help);
        assert!(Cli::try_parse_from(["rash", "-h"]).unwrap().help);
        let cli = Cli::try_parse_from(["rash", "example.lua", "--lua-repl"]).unwrap();
        assert!(!cli.lua_repl);
        assert_eq!(cli.script_and_args[1], "--lua-repl");
        let cli = Cli::try_parse_from(["rash", "example.lua", "-i"]).unwrap();
        assert!(!cli.lua_repl);
        assert_eq!(cli.script_and_args[1], "-i");
    }

    #[test]
    fn lua_command_conflicts_with_other_execution_modes() {
        for args in [
            vec!["rash", "-l", "print(1)", "-c", "echo hi"],
            vec!["rash", "-l", "print(1)", "--check", "example.lua"],
            vec!["rash", "-l", "print(1)", "example.lua"],
        ] {
            assert!(matches!(
                Cli::try_parse_from(args),
                Err(error) if error.kind() == clap::error::ErrorKind::ArgumentConflict
            ));
        }
        let cli = Cli::try_parse_from(["rash", "-l", "-- Lua comment"]).unwrap();
        assert_eq!(cli.lua_command.as_deref(), Some("-- Lua comment"));
    }

    #[test]
    fn lua_repl_conflicts_with_other_execution_modes() {
        for args in [
            vec!["rash", "--lua-repl", "-c", "echo hi"],
            vec!["rash", "--lua-repl", "-l", "print(1)"],
            vec!["rash", "--lua-repl", "--check", "example.lua"],
            vec!["rash", "--lua-repl", "example.lua"],
            vec!["rash", "--lua-repl", "--internal-pipeline"],
            vec!["rash", "-i", "-c", "echo hi"],
            vec!["rash", "-i", "-l", "print(1)"],
            vec!["rash", "-i", "--check", "example.lua"],
            vec!["rash", "-i", "example.lua"],
            vec!["rash", "-i", "--internal-pipeline"],
        ] {
            assert!(matches!(
                Cli::try_parse_from(args),
                Err(error) if error.kind() == clap::error::ErrorKind::ArgumentConflict
            ));
        }
        assert!(
            Cli::try_parse_from(["rash", "--lua-repl"])
                .unwrap()
                .lua_repl
        );
        assert!(Cli::try_parse_from(["rash", "-i"]).unwrap().lua_repl);
        assert!(
            Cli::try_parse_from(["rash", "-id", "config"])
                .unwrap()
                .lua_repl
        );
        assert!(Cli::command()
            .render_long_help()
            .to_string()
            .contains("-i, --lua-repl"));
    }
}
