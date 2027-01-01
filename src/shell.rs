use crate::completion::CompletionState;
use crate::formatting;
use crate::history::{History, SearchMode};
use crate::lua;
use crate::process_status;
use rustyline::completion::{Completer, Pair};
use rustyline::config::Configurer;
use rustyline::error::ReadlineError;
use rustyline::highlight::Highlighter;
use rustyline::hint::Hinter;
use rustyline::history::DefaultHistory;
use rustyline::validate::Validator;
use rustyline::{Editor, Helper};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

struct PromptHighlighter {
    colored_prompt: String,
    completion: CompletionState,
}

impl Completer for PromptHighlighter {
    type Candidate = Pair;

    fn complete(
        &self,
        line: &str,
        pos: usize,
        _ctx: &rustyline::Context<'_>,
    ) -> rustyline::Result<(usize, Vec<Pair>)> {
        Ok(self.completion.complete(line, pos))
    }
}

impl Hinter for PromptHighlighter {
    type Hint = String;
}

impl Validator for PromptHighlighter {}
impl Helper for PromptHighlighter {}

impl Highlighter for PromptHighlighter {
    fn highlight_prompt<'b, 's: 'b, 'p: 'b>(
        &'s self,
        prompt: &'p str,
        default: bool,
    ) -> Cow<'b, str> {
        if default {
            Cow::Borrowed(&self.colored_prompt)
        } else {
            Cow::Borrowed(prompt)
        }
    }
}

enum ConfigStatus {
    NotFound,
    Loaded,
    Invalid,
    ReadError,
}

struct OutputRedirection {
    path: String,
    append: bool,
}

struct PipelineStage {
    source: String,
    redirects: Vec<OutputRedirection>,
}

enum PipelineOutput {
    Stdout,
    File(fs::File),
    Pipe(io::PipeWriter),
}

impl PipelineOutput {
    fn into_stdio(self) -> Stdio {
        match self {
            Self::Stdout => Stdio::inherit(),
            Self::File(file) => Stdio::from(file),
            Self::Pipe(pipe) => Stdio::from(pipe),
        }
    }

    fn try_clone_stdio(&self) -> io::Result<Stdio> {
        match self {
            Self::Stdout => Ok(Stdio::inherit()),
            Self::File(file) => Ok(Stdio::from(file.try_clone()?)),
            Self::Pipe(pipe) => Ok(Stdio::from(pipe.try_clone()?)),
        }
    }
}

impl Write for PipelineOutput {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        match self {
            Self::Stdout => io::stdout().write(data),
            Self::File(file) => file.write(data),
            Self::Pipe(pipe) => pipe.write(data),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Stdout => io::stdout().flush(),
            Self::File(file) => file.flush(),
            Self::Pipe(pipe) => pipe.flush(),
        }
    }
}

struct PipelineWriter<'a> {
    output: &'a mut dyn Write,
    interrupt: Option<Arc<AtomicBool>>,
    broken_pipe: bool,
}

impl Write for PipelineWriter<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self
            .interrupt
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
        {
            return Err(io::Error::other("interrupted"));
        }
        let result = self.output.write(data);
        if matches!(&result, Err(error) if error.kind() == io::ErrorKind::BrokenPipe) {
            self.broken_pipe = true;
        }
        result
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

struct ResolvedCommand {
    tokens: Vec<String>,
    name: String,
    applet: bool,
    direct_builtin: bool,
    script: Option<PathBuf>,
}

fn interactive_interrupt() -> Result<Arc<AtomicBool>, String> {
    static HANDLER: OnceLock<Result<Arc<AtomicBool>, String>> = OnceLock::new();
    HANDLER
        .get_or_init(|| {
            let flag = Arc::new(AtomicBool::new(false));
            let handler_flag = Arc::clone(&flag);
            ctrlc::set_handler(move || handler_flag.store(true, Ordering::SeqCst))
                .map_err(|error| format!("cannot install Ctrl+C handler: {error}"))?;
            Ok(flag)
        })
        .clone()
}

pub struct Shell {
    cwd: PathBuf,
    aliases: HashMap<String, String>,
    history: History,
    prompt: String,
    jobs: Vec<Child>,
    config_path: PathBuf,
    config_status: ConfigStatus,
    startup_path: PathBuf,
    lua_dir: Option<PathBuf>,
    busybox: Option<String>,
    busybox_status: Option<Result<(), String>>,
    busybox_applets: HashSet<String>,
    script_depth: usize,
    interrupt: Option<Arc<AtomicBool>>,
    watch_active: bool,
}

impl Shell {
    pub fn new(config_directory: Option<&Path>) -> Result<Self, String> {
        let mut shell = Self::with_config_directory(config_dir(config_directory)?);
        let executable = env::current_exe()
            .map_err(|error| format!("rash: cannot locate executable: {error}"))?;
        let mut lua_dir = executable
            .parent()
            .ok_or("rash: executable path has no parent directory")?
            .to_path_buf();
        lua_dir.pop();
        lua_dir.pop();
        shell.lua_dir = Some(lua_dir.join("examples"));
        shell.load_config();
        Ok(shell)
    }

    fn with_config_directory(config_directory: PathBuf) -> Self {
        let history = History::new(&config_directory.join("history.sqlite3"));
        Self {
            cwd: env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            aliases: HashMap::new(),
            history,
            prompt: "{user}@{host}:{cwd} [{status}]$ ".into(),
            jobs: Vec::new(),
            config_path: config_directory.join("config.toml"),
            config_status: ConfigStatus::NotFound,
            startup_path: config_directory.join("startup.lua"),
            lua_dir: None,
            busybox: Some("busybox".into()),
            busybox_status: None,
            busybox_applets: HashSet::new(),
            script_depth: 0,
            interrupt: None,
            watch_active: false,
        }
    }

    pub fn new_pipeline(config_directory: PathBuf, state: &str) -> Result<Self, String> {
        let state: serde_json::Value = serde_json::from_str(state)
            .map_err(|error| format!("invalid pipeline state: {error}"))?;
        let field = |name| {
            state
                .get(name)
                .ok_or_else(|| format!("missing pipeline state field: {name}"))
        };
        let mut shell = Self::with_config_directory(config_directory);
        shell.aliases = serde_json::from_value(field("aliases")?.clone())
            .map_err(|error| format!("invalid pipeline aliases: {error}"))?;
        shell.history.enabled = field("history_enabled")?
            .as_bool()
            .ok_or("invalid pipeline history setting")?;
        shell.history.limit = field("history_limit")?
            .as_u64()
            .and_then(|limit| usize::try_from(limit).ok())
            .ok_or("invalid pipeline history limit")?;
        shell.prompt = field("prompt")?
            .as_str()
            .ok_or("invalid pipeline prompt")?
            .to_string();
        shell.busybox = serde_json::from_value(field("busybox")?.clone())
            .map_err(|error| format!("invalid pipeline BusyBox setting: {error}"))?;
        shell.lua_dir = serde_json::from_value(field("lua_dir")?.clone())
            .map_err(|error| format!("invalid pipeline Lua directory: {error}"))?;
        shell.script_depth = field("script_depth")?
            .as_u64()
            .and_then(|depth| usize::try_from(depth).ok())
            .ok_or("invalid pipeline script depth")?;
        shell.config_status = match field("config_status")?.as_str() {
            Some("not_found") => ConfigStatus::NotFound,
            Some("loaded") => ConfigStatus::Loaded,
            Some("invalid") => ConfigStatus::Invalid,
            Some("read_error") => ConfigStatus::ReadError,
            _ => return Err("invalid pipeline configuration status".into()),
        };
        Ok(shell)
    }

    fn pipeline_lua_command(&self, script: &Path, args: &[String]) -> Result<Command, String> {
        let config_directory = self
            .config_path
            .parent()
            .ok_or("pipeline configuration path has no parent")?;
        let state = serde_json::json!({
            "aliases": self.aliases,
            "history_enabled": self.history.enabled,
            "history_limit": self.history.limit,
            "prompt": self.prompt,
            "busybox": self.busybox,
            "lua_dir": self.lua_dir,
            "script_depth": self.script_depth,
            "config_status": match self.config_status {
                ConfigStatus::NotFound => "not_found",
                ConfigStatus::Loaded => "loaded",
                ConfigStatus::Invalid => "invalid",
                ConfigStatus::ReadError => "read_error",
            },
        });
        let mut command = Command::new(
            env::current_exe().map_err(|error| format!("current executable: {error}"))?,
        );
        command
            .arg("--internal-pipeline")
            .arg("--")
            .arg(script)
            .args(args)
            .current_dir(&self.cwd)
            .env("RASH_INTERNAL_PIPELINE_DIR", config_directory)
            .env("RASH_INTERNAL_PIPELINE_STATE", state.to_string());
        Ok(command)
    }

    pub fn execute_line(&mut self, command: &str) -> i32 {
        let command = command.trim();
        if command.is_empty() {
            return 0;
        }
        let history_command = if command.starts_with('!') {
            match split_command_chain(command) {
                Ok(commands) => commands[0].1,
                Err(error) => {
                    eprintln!("rash: {error}");
                    return 1;
                }
            }
        } else {
            command
        };
        let expanded = match expand_history(history_command, &self.history) {
            Ok(Some(expanded)) => {
                let expanded = format!("{expanded}{}", &command[history_command.len()..]);
                println!("{expanded}");
                expanded
            }
            Ok(None) => command.to_string(),
            Err(error) => {
                eprintln!("rash: {error}");
                return 1;
            }
        };
        let mut status = self.execute_shell_inner(&expanded);
        if self
            .interrupt
            .as_ref()
            .is_some_and(|flag| flag.swap(false, Ordering::SeqCst))
        {
            status = 130;
        }
        let recording_command = match split_command_chain(&expanded) {
            Ok(commands) if commands.len() == 1 => commands[0].1,
            _ => &expanded,
        };
        let words: Vec<_> = recording_command.split_whitespace().collect();
        let skip_recording = words.len() == 2
            && words[0].eq_ignore_ascii_case("@history")
            && ["clear", "off", "disable"]
                .iter()
                .any(|value| words[1].eq_ignore_ascii_case(value));
        if !skip_recording {
            if let Err(error) = self
                .history
                .add(&expanded, &self.cwd.to_string_lossy(), status)
            {
                eprintln!("rash: cannot record history: {error}");
            }
        }
        status
    }

    pub fn execute_script(&mut self, path: &Path, args: &[String]) -> i32 {
        const MAX_SCRIPT_DEPTH: usize = 32;
        if self.script_depth >= MAX_SCRIPT_DEPTH {
            eprintln!("rash: maximum script nesting depth exceeded ({MAX_SCRIPT_DEPTH})");
            return 1;
        }
        let source = match lua::read_script(path) {
            Ok(source) => source,
            Err(error) => {
                eprintln!("{error}");
                return 1;
            }
        };
        self.script_depth += 1;
        let interrupt = self.interrupt.clone();
        let mut shell_command = |command: &str| self.execute_shell_inner(command);
        let status = lua::execute(
            &source,
            &path.display().to_string(),
            args,
            &mut shell_command,
            interrupt,
        );
        self.script_depth -= 1;
        status
    }

    pub fn execute_lua(&mut self, source: &str) -> i32 {
        let interrupt = self.interrupt.clone();
        let mut shell_command = |command: &str| self.execute_shell_inner(command);
        lua::execute(source, "<command>", &[], &mut shell_command, interrupt)
    }

    pub fn lua_repl(&mut self) -> i32 {
        let interrupt = match interactive_interrupt() {
            Ok(interrupt) => interrupt,
            Err(error) => {
                eprintln!("rash: {error}");
                return 1;
            }
        };
        interrupt.store(false, Ordering::SeqCst);
        self.interrupt = Some(Arc::clone(&interrupt));
        let mut shell_command = |command: &str| self.execute_shell_inner(command);
        let status = lua::repl(&mut shell_command, interrupt);
        self.interrupt = None;
        status
    }

    fn run_startup(&mut self) {
        match fs::metadata(&self.startup_path) {
            Ok(metadata) if metadata.is_file() => {
                let startup = self.startup_path.clone();
                let _ = self.execute_script(&startup, &[]);
            }
            Ok(_) => eprintln!(
                "rash: startup script {} is not a file",
                self.startup_path.display()
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => eprintln!(
                "rash: cannot inspect startup script {}: {error}",
                self.startup_path.display()
            ),
        }
    }

    pub fn repl(&mut self) -> i32 {
        let mut editor = match Editor::<PromptHighlighter, DefaultHistory>::new() {
            Ok(editor) => editor,
            Err(error) => {
                eprintln!("rash: cannot initialize line editor: {error}");
                return 1;
            }
        };
        if let Err(error) = editor.set_max_history_size(self.history.limit) {
            eprintln!("rash: cannot set line editor history limit: {error}");
            return 1;
        }
        let interrupt = match interactive_interrupt() {
            Ok(interrupt) => interrupt,
            Err(error) => {
                eprintln!("rash: {error}");
                return 1;
            }
        };
        interrupt.store(false, Ordering::SeqCst);
        self.interrupt = Some(Arc::clone(&interrupt));
        self.run_startup();
        if let Err(error) = self.sync_editor_history(&mut editor) {
            eprintln!("rash: cannot load history: {error}");
        }
        let mut status = 0;
        loop {
            let colored_prompt = formatting::expand(&self.prompt);
            let prompt = formatting::strip_ansi_sequences(&colored_prompt);
            let completion = self.completion_state();
            editor.set_helper(Some(PromptHighlighter {
                colored_prompt,
                completion,
            }));
            let line = match editor.readline(&prompt) {
                Ok(line) => line,
                Err(ReadlineError::Interrupted) => {
                    interrupt.store(false, Ordering::SeqCst);
                    status = 130;
                    continue;
                }
                Err(ReadlineError::Eof) => break,
                Err(error) => {
                    eprintln!("rash: cannot read input: {error}");
                    status = 1;
                    break;
                }
            };
            if interrupt.swap(false, Ordering::SeqCst) {
                status = 130;
                continue;
            }
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            status = self.execute_line(line);
            let words: Vec<_> = line.split_whitespace().collect();
            if words.len() == 2
                && words[0].eq_ignore_ascii_case("@history")
                && words[1].eq_ignore_ascii_case("clear")
                && status == 0
            {
                if let Err(error) = editor.clear_history() {
                    eprintln!("rash: cannot clear line editor history: {error}");
                }
            } else if words.len() >= 3
                && words[0].eq_ignore_ascii_case("@history")
                && words[1].eq_ignore_ascii_case("import")
                && status == 0
            {
                if let Err(error) = self.sync_editor_history(&mut editor) {
                    eprintln!("rash: cannot load history: {error}");
                }
            } else if self.history.enabled && self.history.limit > 0 {
                if let Err(error) = editor.add_history_entry(line) {
                    eprintln!("rash: cannot add command to line editor: {error}");
                }
            }
        }
        self.interrupt = None;
        status
    }

    fn completion_state(&mut self) -> CompletionState {
        self.discover_busybox();
        CompletionState::new(
            self.cwd.clone(),
            self.aliases.keys().cloned().collect(),
            self.busybox_applets.iter().cloned().collect(),
            self.lua_dir.clone(),
        )
    }

    fn sync_editor_history(
        &self,
        editor: &mut Editor<PromptHighlighter, DefaultHistory>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let entries = self
            .history
            .search("", SearchMode::Substring, self.history.limit)?;
        editor.clear_history()?;
        for (_, command) in entries.into_iter().rev() {
            editor.add_history_entry(command)?;
        }
        Ok(())
    }

    fn load_config(&mut self) {
        let text = match fs::read_to_string(&self.config_path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.config_status = ConfigStatus::NotFound;
                return;
            }
            Err(error) => {
                self.config_status = ConfigStatus::ReadError;
                eprintln!(
                    "rash: cannot read config {}: {error}",
                    self.config_path.display()
                );
                return;
            }
        };
        let config = match toml::from_str::<toml::Value>(&text) {
            Ok(config) => config,
            Err(error) => {
                self.config_status = ConfigStatus::Invalid;
                eprintln!(
                    "rash: invalid config {}: {error}",
                    self.config_path.display()
                );
                return;
            }
        };
        self.apply_config(&config);
        self.config_status = ConfigStatus::Loaded;
    }

    /// Reads a `[shell]` path setting; relative paths start at the
    /// configuration directory.
    fn config_relative_path(&self, shell: &toml::Table, key: &str) -> Option<PathBuf> {
        let Some(value) = shell.get(key)?.as_str().filter(|path| !path.is_empty()) else {
            eprintln!("rash: shell.{key} must be a non-empty string");
            return None;
        };
        let path = self
            .config_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(value);
        std::path::absolute(&path)
            .map_err(|error| {
                eprintln!(
                    "rash: cannot resolve shell.{key} {}: {error}",
                    path.display()
                )
            })
            .ok()
    }

    fn apply_config(&mut self, config: &toml::Value) {
        if let Some(shell) = config.get("shell").and_then(toml::Value::as_table) {
            if let Some(prompt) = shell.get("prompt").and_then(toml::Value::as_str) {
                self.prompt = prompt.to_string();
            }
            if let Some(path) = self.config_relative_path(shell, "lua_dir") {
                self.lua_dir = Some(path);
            }
            if let Some(path) = self.config_relative_path(shell, "raylib") {
                // The environment variable takes precedence over the file.
                if env::var_os("RASH_RAYLIB").is_none_or(|value| value.is_empty()) {
                    env::set_var("RASH_RAYLIB", path);
                }
            }
            match shell.get("busybox") {
                Some(toml::Value::Boolean(false)) => self.busybox = None,
                Some(toml::Value::String(path)) => {
                    self.busybox = (!path.is_empty()).then(|| path.clone());
                }
                _ => {}
            }
        }
        if let Some(environment) = config.get("environment").and_then(toml::Value::as_table) {
            for (key, value) in environment {
                if let Some(value) = value.as_str() {
                    env::set_var(key, value);
                }
            }
        }
        if let Some(aliases) = config.get("aliases").and_then(toml::Value::as_table) {
            for (name, value) in aliases {
                if let Some(value) = value.as_str() {
                    self.aliases.insert(name.to_lowercase(), value.to_string());
                } else {
                    eprintln!("rash: alias {name} must be a string");
                }
            }
        }
        if let Some(history) = config.get("history").and_then(toml::Value::as_table) {
            if let Some(enabled) = history.get("enabled") {
                if let Some(enabled) = enabled.as_bool() {
                    self.history.enabled = enabled;
                } else {
                    eprintln!("rash: history.enabled must be a boolean");
                }
            }
            if let Some(limit) = history.get("limit") {
                match limit
                    .as_integer()
                    .and_then(|value| usize::try_from(value).ok())
                {
                    Some(limit) => self.history.limit = limit,
                    None => eprintln!("rash: history.limit must be a non-negative integer"),
                }
            }
        }
    }

    fn execute_shell_inner(&mut self, command: &str) -> i32 {
        let commands = match split_command_chain(command) {
            Ok(commands) => commands,
            Err(error) => {
                eprintln!("rash: {error}");
                return 1;
            }
        };
        let mut status = 0;
        for (index, (condition, command)) in commands.into_iter().enumerate() {
            if index != 0 && self.interrupted() {
                return 130;
            }
            if match condition {
                ChainCondition::Always => true,
                ChainCondition::Success => status == 0,
                ChainCondition::Failure => status != 0,
            } {
                status = self.execute_single_command(command);
            }
        }
        status
    }

    fn execute_single_command(&mut self, command: &str) -> i32 {
        match parse_pipeline_command(command) {
            Ok(Some(stages)) => return self.execute_pipeline(stages, None),
            Ok(None) => {}
            Err(error) => {
                eprintln!("rash: {error}");
                return 1;
            }
        }
        let tokens = match tokenize_command(command) {
            Ok(tokens) if tokens.is_empty() => return 0,
            Ok(tokens) => tokens,
            Err(error) => {
                eprintln!("rash: {error}");
                return 1;
            }
        };
        let resolved = match self.resolve_command(tokens) {
            Ok(resolved) => resolved,
            Err(error) => {
                eprintln!("rash: {error}");
                return 1;
            }
        };
        let ResolvedCommand {
            tokens,
            name,
            applet,
            direct_builtin,
            script,
        } = resolved;
        if let Some(script) = script {
            return self.execute_script(&script, &tokens[1..]);
        }
        if !direct_builtin {
            let script = Path::new(&tokens[0]);
            if script
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("bas"))
            {
                let path = if script.is_absolute() {
                    script.to_path_buf()
                } else {
                    self.cwd.join(script)
                };
                return self.execute_script(&path, &tokens[1..]);
            }
        }
        if applet {
            return self.execute_busybox(&tokens).unwrap_or_else(|| {
                eprintln!("rash: {name}: resolved BusyBox applet is unavailable");
                127
            });
        }
        if direct_builtin {
            if let Some(result) = self.execute_output_builtin(&tokens, &mut io::stdout()) {
                return match result {
                    Ok(()) => 0,
                    Err(error) => {
                        eprintln!("rash: {name}: {error}");
                        1
                    }
                };
            }
            match name.as_str() {
                "cd" => {
                    let destination = tokens
                        .get(1)
                        .map(PathBuf::from)
                        .unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")));
                    match env::set_current_dir(&destination) {
                        Ok(_) => {
                            self.cwd = env::current_dir().unwrap_or(destination);
                            0
                        }
                        Err(e) => {
                            eprintln!("rash: cd: {}", e);
                            1
                        }
                    }
                }
                "unset" => {
                    if let Some(name) = tokens.get(1) {
                        env::remove_var(name);
                    }
                    0
                }
                "exit" => {
                    std::process::exit(tokens.get(1).and_then(|v| v.parse().ok()).unwrap_or(0))
                }
                "run" => {
                    if let Some(script) = tokens.get(1) {
                        let path = self.run_script_path(script);
                        self.execute_script(&path, &tokens[2..])
                    } else {
                        eprintln!("rash: @run: expected a Lua script path");
                        1
                    }
                }
                "wait" => self.wait_jobs(&tokens[1..]),
                "kill" => self.kill_job(&tokens[1..]),
                "watch" => self.watch(&tokens[1..]),
                _ => {
                    eprintln!("rash: {name}: unsupported built-in");
                    1
                }
            }
        } else {
            self.execute_external(&tokens)
        }
    }

    fn resolve_command(&mut self, mut tokens: Vec<String>) -> Result<ResolvedCommand, String> {
        let alias_name = tokens[0].to_lowercase();
        if let Some(expanded) = self.expand_alias(&tokens, &alias_name)? {
            tokens = expanded;
        }
        let mut name = tokens[0].to_ascii_lowercase();
        let direct_builtin = if let Some(builtin) = name.strip_prefix('@') {
            if !is_shell_internal(builtin) && !is_output_builtin(builtin) {
                return Err(format!("unknown built-in: {}", tokens[0]));
            }
            name = builtin.to_string();
            tokens[0] = name.clone();
            true
        } else {
            false
        };
        let script = if direct_builtin {
            None
        } else {
            self.find_lua_script(&tokens[0])?
        };
        let applet = !direct_builtin && script.is_none() && self.is_busybox_applet(&name);
        Ok(ResolvedCommand {
            tokens,
            name,
            applet,
            direct_builtin,
            script,
        })
    }

    // `@run` accepts a script name with its `.lua` extension left off.
    fn run_script_path(&self, script: &str) -> PathBuf {
        let path = self.cwd.join(script);
        if !path.is_file() {
            let mut with_extension = path.clone().into_os_string();
            with_extension.push(".lua");
            let with_extension = PathBuf::from(with_extension);
            if with_extension.is_file() {
                return with_extension;
            }
        }
        path
    }

    fn find_lua_script(&self, command: &str) -> Result<Option<PathBuf>, String> {
        let path = Path::new(command);
        if command.is_empty() {
            return Ok(None);
        }
        let candidate = match path.extension() {
            Some(extension) if extension.eq_ignore_ascii_case("lua") => path.to_path_buf(),
            Some(_) => return Ok(None),
            None => {
                let mut candidate = path.as_os_str().to_os_string();
                candidate.push(".lua");
                PathBuf::from(candidate)
            }
        };
        let find = |path: PathBuf| match fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => Ok(Some(path)),
            Ok(_) => Ok(None),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(format!("cannot inspect {}: {error}", path.display())),
        };
        if let Some(script) = find(self.cwd.join(&candidate))? {
            return Ok(Some(script));
        }
        if !path.is_absolute() && path.components().count() == 1 {
            if let Some(directory) = &self.lua_dir {
                if let Some(script) = find(directory.join(&candidate))? {
                    return Ok(Some(script));
                }
            }
            if let Some(paths) = env::var_os("PATH") {
                for directory in env::split_paths(&paths) {
                    if let Some(script) = find(self.cwd.join(directory).join(&candidate))? {
                        return Ok(Some(script));
                    }
                }
            }
        }
        Ok(None)
    }

    fn is_busybox_applet(&mut self, name: &str) -> bool {
        self.discover_busybox();
        self.busybox.is_some() && self.busybox_applets.contains(name)
    }

    fn execute_pipeline(&mut self, stages: Vec<PipelineStage>, output: Option<fs::File>) -> i32 {
        enum Stage {
            Builtin(Vec<String>),
            External(String, Box<Command>),
            ShellExternal(Vec<String>),
        }

        let is_pipeline = stages.len() > 1;
        let mut commands = Vec::with_capacity(stages.len());
        for PipelineStage { source, redirects } in stages {
            let tokens = match tokenize_command(&source) {
                Ok(tokens) => tokens,
                Err(error) => {
                    eprintln!("rash: {error}");
                    return 1;
                }
            };
            if tokens.is_empty() {
                eprintln!("rash: empty pipeline stage");
                return 1;
            }
            let ResolvedCommand {
                tokens,
                name,
                applet,
                direct_builtin,
                script,
            } = match self.resolve_command(tokens) {
                Ok(resolved) => resolved,
                Err(error) => {
                    eprintln!("rash: {error}");
                    return 1;
                }
            };
            if is_pipeline && ((direct_builtin && name == "run") || script.is_some()) {
                let run_path;
                let (script, args) = if direct_builtin && name == "run" {
                    let Some(script) = tokens.get(1) else {
                        eprintln!("rash: @run: expected a Lua script path");
                        return 1;
                    };
                    run_path = self.run_script_path(script);
                    (run_path.as_path(), &tokens[2..])
                } else {
                    (
                        script.as_deref().expect("resolved Lua script"),
                        &tokens[1..],
                    )
                };
                match self.pipeline_lua_command(script, args) {
                    Ok(command) => {
                        commands.push((Stage::External(name, Box::new(command)), redirects))
                    }
                    Err(error) => {
                        eprintln!("rash: {error}");
                        return 1;
                    }
                }
                continue;
            }
            if direct_builtin && is_output_builtin(&name) && !applet {
                if (matches!(name.as_str(), "alias" | "set") && tokens.len() != 1)
                    || (name == "history"
                        && tokens.get(1).is_some_and(|arg| {
                            !matches!(
                                arg.to_ascii_lowercase().as_str(),
                                "search" | "prefix" | "fuzzy"
                            )
                        }))
                {
                    eprintln!("rash: {name}: command is not supported in a pipeline");
                    return 1;
                }
                commands.push((Stage::Builtin(tokens), redirects));
                continue;
            }
            if (direct_builtin && is_shell_internal(&name))
                || script.is_some()
                || Path::new(&tokens[0])
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("bas"))
            {
                eprintln!("rash: {name}: command is not supported in a pipeline");
                return 1;
            }
            let stage = match self.busybox_command(&tokens) {
                Some(command) => Stage::External(name, Box::new(command)),
                None => Stage::ShellExternal(tokens),
            };
            commands.push((stage, redirects));
        }

        let count = commands.len();
        let mut readers = Vec::with_capacity(count.saturating_sub(1));
        let mut pipe_writers = Vec::with_capacity(count.saturating_sub(1));
        for _ in 1..count {
            match io::pipe() {
                Ok((reader, writer)) => {
                    readers.push(Some(reader));
                    pipe_writers.push(Some(writer));
                }
                Err(error) => {
                    eprintln!("rash: cannot create pipe: {error}");
                    return 1;
                }
            }
        }
        let mut children: Vec<Child> = Vec::new();
        let mut builtins = Vec::new();
        let mut last_status = 0;
        let final_external = matches!(
            commands.last(),
            Some((Stage::External(..) | Stage::ShellExternal(..), _))
        );
        let mut output = output;
        for (index, (stage, redirects)) in commands.into_iter().enumerate() {
            if self.interrupted() {
                terminate_pipeline(&mut children);
                return 130;
            }
            let last = index + 1 == count;
            let mut redirected_output = None;
            for redirect in redirects {
                let path = self.cwd.join(&redirect.path);
                match fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .append(redirect.append)
                    .truncate(!redirect.append)
                    .open(&path)
                {
                    Ok(file) => redirected_output = Some(file),
                    Err(error) => {
                        eprintln!("rash: {}: {error}", path.display());
                        terminate_pipeline(&mut children);
                        return 1;
                    }
                }
            }
            let input = if index == 0 {
                None
            } else {
                readers[index - 1].take()
            };
            let destination = if let Some(file) = redirected_output {
                if !last {
                    drop(pipe_writers[index].take());
                }
                PipelineOutput::File(file)
            } else if !last {
                PipelineOutput::Pipe(pipe_writers[index].take().expect("pipeline writer"))
            } else if let Some(file) = output.take() {
                PipelineOutput::File(file)
            } else {
                PipelineOutput::Stdout
            };
            match stage {
                Stage::Builtin(tokens) => {
                    drop(input);
                    builtins.push((tokens, destination, last));
                }
                Stage::External(name, mut command) => {
                    if let Some(stdin) = input {
                        command.stdin(stdin);
                    }
                    command.stdout(destination.into_stdio());
                    match command.spawn() {
                        Ok(child) => children.push(child),
                        Err(error) => {
                            eprintln!("rash: {name}: {error}");
                            drop(command);
                            terminate_pipeline(&mut children);
                            return 127;
                        }
                    }
                }
                Stage::ShellExternal(tokens) => {
                    match spawn_shell_external(&tokens, input.as_ref(), Some(&destination)) {
                        Ok(child) => children.push(child),
                        Err(error) => {
                            eprintln!("rash: {}: {error}", tokens[0]);
                            terminate_pipeline(&mut children);
                            return 127;
                        }
                    }
                }
            }
        }
        drop(readers);
        drop(pipe_writers);
        for (tokens, mut destination, last) in builtins {
            let interrupt = self.interrupt.clone();
            let status = if let Some(interrupt) = interrupt {
                thread::scope(|scope| {
                    let worker = scope.spawn(|| self.pipeline_builtin(&tokens, &mut destination));
                    while !worker.is_finished() && !interrupt.load(Ordering::SeqCst) {
                        thread::sleep(Duration::from_millis(20));
                    }
                    if interrupt.load(Ordering::SeqCst) {
                        terminate_pipeline(&mut children);
                    }
                    match worker.join() {
                        Ok(status) => status,
                        Err(_) => {
                            eprintln!("rash: pipeline built-in worker failed");
                            1
                        }
                    }
                })
            } else {
                self.pipeline_builtin(&tokens, &mut destination)
            };
            if self.interrupted() {
                terminate_pipeline(&mut children);
                return 130;
            }
            if last {
                last_status = status;
            }
        }
        if self.interrupted() {
            return 130;
        }
        let child_count = children.len();
        for index in 0..child_count {
            match wait_foreground(&mut children[index], self.interrupt.as_deref()) {
                Ok(Some(status)) if final_external && index + 1 == child_count => {
                    last_status = status.code().unwrap_or(1);
                }
                Ok(Some(_)) => {}
                Ok(None) => {
                    terminate_pipeline(&mut children);
                    return 130;
                }
                Err(error) => {
                    eprintln!("rash: cannot wait for pipeline command: {error}");
                    last_status = 1;
                }
            }
        }
        last_status
    }

    fn pipeline_builtin(&mut self, tokens: &[String], output: &mut dyn Write) -> i32 {
        let mut writer = PipelineWriter {
            output,
            interrupt: self.interrupt.clone(),
            broken_pipe: false,
        };
        let result = self
            .execute_output_builtin(tokens, &mut writer)
            .unwrap_or_else(|| Err("command is not supported in a pipeline".into()));
        match result {
            Ok(()) => 0,
            Err(error) => {
                if !writer.broken_pipe && !self.interrupted() {
                    eprintln!("rash: {}: {error}", tokens[0]);
                }
                1
            }
        }
    }

    fn execute_output_builtin(
        &mut self,
        tokens: &[String],
        output: &mut dyn Write,
    ) -> Option<Result<(), String>> {
        let result = match tokens[0].to_ascii_lowercase().as_str() {
            "pwd" => writeln!(output, "{}", self.cwd.display()).map_err(|e| e.to_string()),
            "env" => list_environment(output).map_err(|e| e.to_string()),
            "set" => Self::execute_set(&tokens[1..], output),
            "history" => self
                .execute_history(&tokens[1..], output)
                .map_err(|e| e.to_string()),
            "alias" => {
                if let Some(definition) = tokens.get(1) {
                    if let Some((name, value)) = definition.split_once('=') {
                        if value.is_empty() {
                            self.aliases.remove(name);
                        } else {
                            self.aliases.insert(name.to_lowercase(), value.to_string());
                        }
                    }
                    Ok(())
                } else {
                    self.list_aliases(output).map_err(|e| e.to_string())
                }
            }
            "config" => self.execute_config(&tokens[1..], output).map_err(|e| e.to_string()),
            "status" => process_status::write_status(&self.cwd, &tokens[1..], output)
                .map_err(|e| e.to_string()),
            "help" => write!(
                output,
                "Built-ins: @cd @pwd @set @unset @env @config @status @history @alias @help @jobs @wait @kill @watch @run @exit\nFor Lua scripting, see docs/lua.md\n"
            )
            .map_err(|e| e.to_string()),
            "jobs" => match &tokens[1..] {
                [] => writeln!(output, "{}", self.jobs.len()).map_err(|e| e.to_string()),
                [option] if option == "-l" => self
                    .jobs
                    .iter()
                    .try_for_each(|child| writeln!(output, "{}", child.id()))
                    .map_err(|e| e.to_string()),
                _ => Err("usage: @jobs [-l]".into()),
            },
            _ => return None,
        };
        Some(result)
    }

    fn watch(&mut self, args: &[String]) -> i32 {
        let (interval, command) = match parse_watch(args) {
            Ok(value) => value,
            Err(error) => {
                eprintln!("rash: @watch: {error}");
                return 2;
            }
        };
        if self.watch_active {
            eprintln!("rash: @watch: nested watches are not supported");
            return 1;
        }
        let owned_interrupt = self.interrupt.is_none();
        if owned_interrupt {
            let interrupt = match interactive_interrupt() {
                Ok(interrupt) => interrupt,
                Err(error) => {
                    eprintln!("rash: @watch: {error}");
                    return 1;
                }
            };
            interrupt.store(false, Ordering::SeqCst);
            self.interrupt = Some(interrupt);
        }
        self.watch_active = true;
        while !self.interrupted() {
            self.execute_shell_inner(&command);
            let start = Instant::now();
            while !self.interrupted() && start.elapsed() < interval {
                thread::sleep(
                    interval
                        .saturating_sub(start.elapsed())
                        .min(Duration::from_millis(25)),
                );
            }
        }
        if owned_interrupt {
            if let Some(interrupt) = self.interrupt.take() {
                interrupt.store(false, Ordering::SeqCst);
            }
        }
        self.watch_active = false;
        130
    }

    fn execute_set(args: &[String], output: &mut dyn Write) -> Result<(), String> {
        match args {
            [] => list_environment(output).map_err(|error| error.to_string()),
            [assignment] => {
                let (name, value) = assignment
                    .split_once('=')
                    .ok_or("usage: @set [NAME=VALUE]")?;
                if name.is_empty() || name.contains('\0') || value.contains('\0') {
                    return Err("invalid environment variable name or value".into());
                }
                env::set_var(name, value);
                Ok(())
            }
            _ => Err("usage: @set [NAME=VALUE]".into()),
        }
    }

    fn list_aliases(&self, output: &mut dyn Write) -> io::Result<()> {
        let mut aliases: Vec<_> = self.aliases.iter().collect();
        aliases.sort_unstable_by_key(|(name, _)| *name);
        for (name, value) in aliases {
            writeln!(output, "{name}={value}")?;
        }
        Ok(())
    }

    fn wait_jobs(&mut self, args: &[String]) -> i32 {
        let mut selected = Vec::new();
        if args.is_empty() {
            selected.extend(0..self.jobs.len());
        } else {
            let mut seen = HashSet::new();
            for arg in args {
                let Some(pid) = job_id(arg) else {
                    eprintln!("rash: wait: invalid process ID: {arg}");
                    return 2;
                };
                if !seen.insert(pid) {
                    eprintln!("rash: wait: duplicate process ID: {pid}");
                    return 2;
                }
                let mut matches = self
                    .jobs
                    .iter()
                    .enumerate()
                    .filter(|(_, child)| child.id() == pid);
                let Some((index, _)) = matches.next() else {
                    eprintln!("rash: wait: no tracked job with process ID {pid}");
                    return 1;
                };
                if matches.next().is_some() {
                    eprintln!("rash: wait: ambiguous process ID {pid}; use @wait without IDs");
                    return 1;
                }
                selected.push(index);
            }
        }

        let mut jobs: Vec<_> = std::mem::take(&mut self.jobs)
            .into_iter()
            .map(Some)
            .collect();
        let mut result = 0;
        for index in selected {
            let mut child = jobs[index]
                .take()
                .expect("selected job has not been waited for");
            let pid = child.id();
            match wait_foreground(&mut child, self.interrupt.as_deref()) {
                Ok(Some(status)) => {
                    if !status.success() {
                        eprintln!("rash: wait: job {pid} failed: {status}");
                        if result == 0 {
                            result = status.code().filter(|code| *code != 0).unwrap_or(1);
                        }
                    }
                }
                Ok(None) => {
                    jobs[index] = Some(child);
                    result = 130;
                    break;
                }
                Err(error) => {
                    eprintln!("rash: wait: cannot wait for job {pid}: {error}");
                    jobs[index] = Some(child);
                    if result == 0 {
                        result = 1;
                    }
                }
            }
        }
        self.jobs = jobs.into_iter().flatten().collect();
        result
    }

    fn kill_job(&mut self, args: &[String]) -> i32 {
        let [arg] = args else {
            eprintln!("rash: kill: usage: @kill PID");
            return 2;
        };
        let Some(pid) = job_id(arg) else {
            eprintln!("rash: kill: invalid process ID: {arg}");
            return 2;
        };
        let mut matches = self.jobs.iter_mut().filter(|child| child.id() == pid);
        let Some(child) = matches.next() else {
            eprintln!("rash: kill: no tracked job with process ID {pid}");
            return 1;
        };
        if matches.next().is_some() {
            eprintln!("rash: kill: ambiguous process ID {pid}");
            return 1;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                eprintln!("rash: kill: job {pid} has already exited: {status}");
                1
            }
            Ok(None) => match child.kill() {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("rash: kill: cannot stop job {pid}: {error}");
                    1
                }
            },
            Err(error) => {
                eprintln!("rash: kill: cannot inspect job {pid}: {error}");
                1
            }
        }
    }

    fn execute_config(&mut self, args: &[String], output: &mut dyn Write) -> io::Result<()> {
        let section = match args {
            [] => None,
            [section]
                if ["shell", "configuration", "history", "busybox"]
                    .iter()
                    .any(|name| section.eq_ignore_ascii_case(name)) =>
            {
                Some(section.to_ascii_lowercase())
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "usage: @config [shell|configuration|history|busybox]",
                ));
            }
        };
        let includes = |name| section.as_deref().is_none_or(|value| value == name);

        if includes("shell") {
            writeln!(output, "Shell:")?;
            writeln!(output, "  Version: {}", env!("CARGO_PKG_VERSION"))?;
            writeln!(output, "  Working directory: {}", self.cwd.display())?;
            writeln!(output, "  Prompt template: {:?}", self.prompt)?;
            match &self.lua_dir {
                Some(directory) => writeln!(output, "  Lua directory: {}", directory.display())?,
                None => writeln!(output, "  Lua directory: not configured")?,
            }
        }
        if includes("configuration") {
            let config_status = match self.config_status {
                ConfigStatus::NotFound => "not found; not loaded",
                ConfigStatus::Loaded => "loaded",
                ConfigStatus::Invalid => "invalid; not loaded",
                ConfigStatus::ReadError => "read error; not loaded",
            };
            let startup_path = &self.startup_path;
            let startup_status = match fs::metadata(startup_path) {
                Ok(metadata) if metadata.is_file() => "exists",
                Ok(_) => "not a file",
                Err(error) if error.kind() == io::ErrorKind::NotFound => "not found",
                Err(error) => return Err(error),
            };
            writeln!(output, "Configuration:")?;
            writeln!(
                output,
                "  File: {} ({config_status})",
                self.config_path.display()
            )?;
            writeln!(
                output,
                "  Startup script: {} ({startup_status})",
                startup_path.display()
            )?;
        }
        if includes("history") {
            writeln!(output, "History:")?;
            writeln!(output, "  Database: {}", self.history.path().display())?;
            writeln!(
                output,
                "  Recording: {}",
                match (self.history.enabled, self.history.limit) {
                    (false, _) => "off",
                    (true, 0) => "on (no entries stored with a zero limit)",
                    (true, _) => "on",
                }
            )?;
            writeln!(output, "  Entry limit: {}", self.history.limit)?;
        }
        if includes("busybox") {
            self.discover_busybox();
            writeln!(output, "BusyBox:")?;
            match (&self.busybox, &self.busybox_status) {
                (None, _) => writeln!(output, "  Status: disabled")?,
                (Some(binary), Some(status)) => {
                    writeln!(output, "  Configured executable: {binary}")?;
                    match status {
                        Ok(()) => writeln!(output, "  Status: available")?,
                        Err(error) => writeln!(output, "  Status: unavailable ({error})")?,
                    }
                }
                (Some(_), None) => unreachable!("BusyBox discovery did not run"),
            }
        }
        Ok(())
    }

    fn execute_history(
        &mut self,
        args: &[String],
        output: &mut dyn Write,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let action = args.first().map(|arg| arg.to_ascii_lowercase());
        match action.as_deref() {
            None => {
                for (id, command) in self
                    .history
                    .search("", SearchMode::Substring, usize::MAX)?
                    .into_iter()
                    .rev()
                {
                    writeln!(output, "{id} {command}")?;
                }
            }
            Some("search" | "prefix" | "fuzzy") if args.len() >= 2 => {
                let mode = match action.as_deref() {
                    Some("prefix") => SearchMode::Prefix,
                    Some("fuzzy") => SearchMode::Fuzzy,
                    _ => SearchMode::Substring,
                };
                for (id, command) in self
                    .history
                    .search(&args[1..].join(" "), mode, 100)?
                    .into_iter()
                    .rev()
                {
                    writeln!(output, "{id} {command}")?;
                }
            }
            Some("clear") if args.len() == 1 => self.history.clear()?,
            Some("off" | "disable") if args.len() == 1 => self.history.enabled = false,
            Some("on" | "enable") if args.len() == 1 => self.history.enabled = true,
            Some("export") if args.len() == 2 => {
                let entries = self.history.search("", SearchMode::Substring, usize::MAX)?;
                let file = fs::File::create(&args[1])?;
                let mut writer = io::BufWriter::new(file);
                for (_, command) in entries.into_iter().rev() {
                    writeln!(writer, "{command}")?;
                }
                writer.flush()?;
            }
            Some("import") if args.len() == 2 => {
                if !self.history.enabled {
                    return Err("cannot import while history recording is disabled".into());
                }
                let text = fs::read_to_string(&args[1])?;
                self.history.import(&text, &self.cwd.to_string_lossy())?;
            }
            _ => {
                return Err(
                    "usage: @history [search|prefix|fuzzy QUERY | on | off | clear | import|export FILE]"
                        .into(),
                )
            }
        }
        Ok(())
    }

    fn execute_external(&mut self, command: &[String]) -> i32 {
        if command.len() > 1 && command.last().map(String::as_str) == Some("&") {
            match spawn_shell_external(&command[..command.len() - 1], None, None) {
                Ok(child) => {
                    self.jobs.push(child);
                    0
                }
                Err(error) => {
                    eprintln!("rash: {}: {}", command[0], error);
                    1
                }
            }
        } else {
            if self.interrupted() {
                return 130;
            }
            let lua_repl = is_current_lua_repl(command);
            match spawn_shell_external(command, None, None).and_then(|mut child| {
                if lua_repl {
                    finish_lua_repl_foreground(&mut child, self.interrupt.as_deref())
                } else {
                    finish_foreground(&mut child, self.interrupt.as_deref())
                }
            }) {
                Ok(status) => status,
                Err(error) => {
                    eprintln!("rash: {}: {}", command[0], error);
                    127
                }
            }
        }
    }

    fn expand_alias(&self, tokens: &[String], name: &str) -> Result<Option<Vec<String>>, String> {
        let Some(alias) = self.aliases.get(name) else {
            return Ok(None);
        };
        let mut expanded =
            shlex::split(alias).ok_or_else(|| format!("alias {name}: unmatched quote"))?;
        if expanded.is_empty() {
            return Err(format!("alias {name}: empty command"));
        }
        expanded.extend_from_slice(&tokens[1..]);
        Ok(Some(expanded))
    }

    fn busybox_command(&mut self, tokens: &[String]) -> Option<Command> {
        self.discover_busybox();
        let binary = self.busybox.as_deref()?;
        let applet = tokens.first()?.to_ascii_lowercase();
        if !self.busybox_applets.contains(&applet) {
            return None;
        }
        let mut command = Command::new(binary);
        command.arg(applet).args(&tokens[1..]);
        Some(command)
    }

    fn execute_busybox(&mut self, tokens: &[String]) -> Option<i32> {
        let applet = tokens.first()?.to_ascii_lowercase();
        let background = tokens.len() > 1 && tokens.last().map(String::as_str) == Some("&");
        let args = if background {
            &tokens[..tokens.len() - 1]
        } else {
            tokens
        };
        let mut command = self.busybox_command(args)?;
        if background {
            match command.spawn() {
                Ok(child) => {
                    self.jobs.push(child);
                    Some(0)
                }
                Err(error) => {
                    eprintln!("rash: {}: {}", applet, error);
                    Some(127)
                }
            }
        } else {
            match self.execute_foreground(command) {
                Ok(status) => Some(status),
                Err(error) => {
                    eprintln!("rash: {}: {}", applet, error);
                    Some(127)
                }
            }
        }
    }

    fn discover_busybox(&mut self) {
        let Some(binary) = self.busybox.as_deref() else {
            return;
        };
        if self.busybox_status.is_some() {
            return;
        }
        self.busybox_status = Some(match Command::new(binary).arg("--list").output() {
            Ok(output) if output.status.success() => {
                self.busybox_applets = String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .map(str::trim)
                    .filter(|applet| !applet.is_empty())
                    .map(str::to_ascii_lowercase)
                    .collect();
                Ok(())
            }
            Ok(output) => Err(format!("--list exited with {}", output.status)),
            Err(error) => Err(error.to_string()),
        });
    }

    fn interrupted(&self) -> bool {
        self.interrupt
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    fn execute_foreground(&self, command: Command) -> io::Result<i32> {
        run_foreground(command, self.interrupt.as_deref())
    }
}

fn is_current_lua_repl(command: &[String]) -> bool {
    if !command.iter().skip(1).any(|arg| {
        arg == "--lua-repl" || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains('i'))
    }) {
        return false;
    }
    let Ok(cli) = <crate::Cli as clap::Parser>::try_parse_from(command) else {
        return false;
    };
    if !cli.lua_repl || cli.help {
        return false;
    }
    let Ok(current_exe) = env::current_exe().and_then(fs::canonicalize) else {
        return false;
    };
    let program = Path::new(&command[0]);
    let candidate = if program.is_absolute() || program.components().count() > 1 {
        Some(program.to_path_buf())
    } else {
        // Windows searches the current executable's directory before PATH.
        #[cfg(windows)]
        if program.file_stem().is_some_and(|stem| {
            current_exe
                .file_stem()
                .is_some_and(|own| stem.eq_ignore_ascii_case(own))
        }) && (program.extension().is_none()
            || program
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")))
        {
            return true;
        }
        crate::services::find_executable(&command[0])
    };
    candidate
        .and_then(|path| {
            fs::canonicalize(&path).ok().or_else(|| {
                #[cfg(windows)]
                if path.extension().is_none() {
                    return fs::canonicalize(path.with_extension("exe")).ok();
                }
                None
            })
        })
        .is_some_and(|path| path == current_exe)
}

fn finish_lua_repl_foreground(
    child: &mut Child,
    interrupt: Option<&AtomicBool>,
) -> io::Result<i32> {
    loop {
        match wait_foreground(child, interrupt)? {
            Some(status) => return Ok(status.code().unwrap_or(1)),
            None => {
                if let Some(interrupt) = interrupt {
                    interrupt.store(false, Ordering::SeqCst);
                }
            }
        }
    }
}

fn spawn_shell_external(
    tokens: &[String],
    input: Option<&io::PipeReader>,
    output: Option<&PipelineOutput>,
) -> io::Result<Child> {
    let spawn = |program: &std::ffi::OsStr| -> io::Result<io::Result<Child>> {
        let mut command = Command::new(program);
        command.args(&tokens[1..]);
        if let Some(input) = input {
            command.stdin(input.try_clone()?);
        }
        if let Some(output) = output {
            command.stdout(output.try_clone_stdio()?);
        }
        Ok(command.spawn())
    };
    let error = match spawn(tokens[0].as_ref())? {
        Ok(child) => return Ok(child),
        Err(error) if error.kind() == io::ErrorKind::NotFound => error,
        Err(error) => return Err(error),
    };

    #[cfg(windows)]
    {
        let program = Path::new(&tokens[0]);
        let known_extension = program.extension().is_some_and(|extension| {
            ["bat", "cmd", "com", "exe"]
                .iter()
                .any(|candidate| extension.eq_ignore_ascii_case(candidate))
        });
        if !known_extension {
            let directories: Vec<PathBuf> =
                if program.is_absolute() || program.components().count() > 1 {
                    vec![PathBuf::new()]
                } else {
                    let mut directories = vec![PathBuf::from(".")];
                    if let Some(paths) = env::var_os("PATH") {
                        directories.extend(env::split_paths(&paths));
                    }
                    directories
                };
            for extension in [".bat", ".cmd", ".com", ".exe"] {
                for directory in &directories {
                    let mut candidate = directory.join(program).into_os_string();
                    candidate.push(extension);
                    match fs::metadata(&candidate) {
                        Ok(metadata) if metadata.is_file() => match spawn(&candidate)? {
                            Ok(child) => return Ok(child),
                            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                            Err(error) => return Err(error),
                        },
                        Ok(_) => {}
                        Err(error)
                            if matches!(
                                error.kind(),
                                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                            ) => {}
                        Err(error) => return Err(error),
                    }
                }
            }
        }
    }
    Err(error)
}

pub(crate) fn run_foreground(
    mut command: Command,
    interrupt: Option<&AtomicBool>,
) -> io::Result<i32> {
    if interrupt.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        return Ok(130);
    }
    let mut child = command.spawn()?;
    finish_foreground(&mut child, interrupt)
}

fn finish_foreground(child: &mut Child, interrupt: Option<&AtomicBool>) -> io::Result<i32> {
    match wait_foreground(child, interrupt)? {
        Some(status) => Ok(status.code().unwrap_or(1)),
        None => {
            stop_child(child)?;
            Ok(130)
        }
    }
}

pub fn config_dir(command_line: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = command_line {
        if !path.is_absolute() {
            return Err("rash: --config-dir must be an absolute path".into());
        }
        return Ok(path.to_path_buf());
    }
    if let Some(override_dir) = env::var_os("RASH_CONFIG_DIR") {
        let path = PathBuf::from(override_dir);
        if !path.is_absolute() {
            return Err("rash: RASH_CONFIG_DIR must be an absolute path".into());
        }
        return Ok(path);
    }
    Ok(if cfg!(windows) {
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
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChainCondition {
    Always,
    Success,
    Failure,
}

fn split_command_chain(command: &str) -> Result<Vec<(ChainCondition, &str)>, &'static str> {
    let mut commands = Vec::new();
    let mut condition = ChainCondition::Always;
    let mut start = 0;
    let mut end = command.len();
    let mut quote = None;
    let mut escaped = false;
    let mut word_start = true;
    let mut last_separator = None;
    let mut chars = command.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if escaped {
            escaped = false;
            word_start = false;
            continue;
        }
        match (quote, ch) {
            (Some('\''), '\'') | (Some('"'), '"') => quote = None,
            (Some('\''), _) => {}
            (_, '\\') => escaped = true,
            (None, '\'' | '"') => {
                quote = Some(ch);
                word_start = false;
            }
            (None, '#') if word_start => {
                end = index;
                break;
            }
            (None, ';') | (None, '&' | '|')
                if ch == ';' || chars.peek().is_some_and(|(_, next)| *next == ch) =>
            {
                let part = command[start..index].trim();
                if part.is_empty() {
                    return Err("empty command in chain");
                }
                split_pipeline(part)?;
                commands.push((condition, part));
                condition = match ch {
                    '&' => ChainCondition::Success,
                    '|' => ChainCondition::Failure,
                    _ => ChainCondition::Always,
                };
                last_separator = Some(ch);
                if ch != ';' {
                    chars.next();
                }
                start = index + if ch == ';' { 1 } else { 2 };
                word_start = true;
            }
            (None, '|') => word_start = true,
            (None, ch) => word_start = ch.is_whitespace(),
            _ => {}
        }
    }
    if commands.is_empty() {
        return Ok(vec![(ChainCondition::Always, command)]);
    }
    if quote.is_some() || escaped {
        return Err("unmatched quote or escape");
    }
    let part = command[start..end].trim();
    if part.is_empty() {
        if last_separator != Some(';') {
            return Err("empty command in chain");
        }
    } else {
        split_pipeline(part)?;
        commands.push((condition, part));
    }
    Ok(commands)
}

fn split_pipeline(command: &str) -> Result<Option<Vec<&str>>, &'static str> {
    let mut stages = Vec::new();
    let mut start = 0;
    let mut quote = None;
    let mut escaped = false;
    let mut word_start = true;
    for (index, ch) in command.char_indices() {
        if escaped {
            escaped = false;
            word_start = false;
            continue;
        }
        match (quote, ch) {
            (Some('\''), '\'') | (Some('"'), '"') => quote = None,
            (Some('\''), _) => {}
            (_, '\\') => escaped = true,
            (None, '\'' | '"') => {
                quote = Some(ch);
                word_start = false;
            }
            (None, '#') if word_start => break,
            (None, '|') => {
                let stage = command[start..index].trim();
                if stage.is_empty() {
                    return Err("empty pipeline stage");
                }
                stages.push(stage);
                start = index + ch.len_utf8();
                word_start = true;
            }
            (None, ch) => word_start = ch.is_whitespace(),
            _ => {}
        }
    }
    if stages.is_empty() {
        return Ok(None);
    }
    if quote.is_some() || escaped {
        return Err("unmatched quote or escape");
    }
    let stage = command[start..].trim();
    if stage.is_empty() {
        return Err("empty pipeline stage");
    }
    stages.push(stage);
    Ok(Some(stages))
}

fn parse_pipeline_command(command: &str) -> Result<Option<Vec<PipelineStage>>, String> {
    let stages = split_pipeline(command).map_err(str::to_string)?;
    let pipeline = stages.is_some();
    let stages = stages.unwrap_or_else(|| vec![command]);
    let mut parsed = Vec::with_capacity(stages.len());
    for stage in stages {
        let (source, redirects) = parse_output_redirections(stage)?;
        if !pipeline && redirects.is_empty() {
            return Ok(None);
        }
        parsed.push(PipelineStage { source, redirects });
    }
    Ok(Some(parsed))
}

fn parse_output_redirections(source: &str) -> Result<(String, Vec<OutputRedirection>), String> {
    let bytes = source.as_bytes();
    let mut command = String::new();
    let mut redirects = Vec::new();
    let mut index = 0;
    let mut copied = 0;
    let mut quote = None;
    let mut escaped = false;
    let mut word_start = true;
    let mut background = false;
    while index < bytes.len() {
        let ch = bytes[index];
        if escaped {
            escaped = false;
            word_start = false;
            index += 1;
            continue;
        }
        match (quote, ch) {
            (Some(b'\''), b'\'') | (Some(b'"'), b'"') => quote = None,
            (Some(b'\''), _) => {}
            (_, b'\\') => escaped = true,
            (None, b'\'' | b'"') => {
                quote = Some(ch);
                word_start = false;
            }
            (None, b'#') if word_start => break,
            (None, b'2') if word_start && bytes.get(index + 1) == Some(&b'>') => {
                return Err("stderr redirection is not supported".into());
            }
            (None, b'<') => return Err("input redirection is not supported".into()),
            (None, b'&')
                if word_start
                    && bytes
                        .get(index + 1)
                        .is_none_or(|next| next.is_ascii_whitespace()) =>
            {
                background = true;
                word_start = false;
            }
            (None, b'>') => {
                command.push_str(&source[copied..index]);
                command.push(' ');
                index += 1;
                let append = bytes.get(index) == Some(&b'>');
                if append {
                    index += 1;
                }
                while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
                    index += 1;
                }
                let start = index;
                if bytes.get(index) == Some(&b'&') {
                    return Err("file descriptor redirection is not supported".into());
                }
                let mut path_quote = None;
                let mut path_escaped = false;
                while index < bytes.len() {
                    let ch = bytes[index];
                    if path_escaped {
                        path_escaped = false;
                    } else {
                        match (path_quote, ch) {
                            (Some(b'\''), b'\'') | (Some(b'"'), b'"') => path_quote = None,
                            (Some(b'\''), _) => {}
                            (_, b'\\') => path_escaped = true,
                            (None, b'\'' | b'"') => path_quote = Some(ch),
                            (None, b'<' | b'>') => break,
                            (None, ch) if ch.is_ascii_whitespace() => break,
                            _ => {}
                        }
                    }
                    index += 1;
                }
                let raw_path = &source[start..index];
                let Some(mut paths) = shlex::split(raw_path) else {
                    return Err("unmatched quote or escape in redirection".into());
                };
                if paths.len() != 1 || paths[0].is_empty() {
                    return Err("output redirection requires a filename".into());
                }
                let path = expand_tokens(vec![paths.remove(0)]).remove(0);
                redirects.push(OutputRedirection { path, append });
                copied = index;
                word_start = true;
                continue;
            }
            (None, ch) => word_start = ch.is_ascii_whitespace(),
            _ => {}
        }
        index += 1;
    }
    if background && !redirects.is_empty() {
        return Err("background jobs with output redirection are not supported".into());
    }
    command.push_str(&source[copied..]);
    Ok((command, redirects))
}

fn terminate_pipeline(children: &mut [Child]) {
    for child in children.iter_mut() {
        if let Err(error) = child.kill() {
            if !matches!(child.try_wait(), Ok(Some(_))) {
                eprintln!("rash: cannot stop pipeline command: {error}");
            }
        }
    }
    for child in children.iter_mut() {
        if let Err(error) = child.wait() {
            eprintln!("rash: cannot wait for pipeline command: {error}");
        }
    }
}

fn wait_foreground(
    child: &mut Child,
    interrupt: Option<&AtomicBool>,
) -> io::Result<Option<std::process::ExitStatus>> {
    let Some(interrupt) = interrupt else {
        return child.wait().map(Some);
    };
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(Some(status)),
            Ok(None) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
        if interrupt.load(Ordering::SeqCst) {
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn stop_child(child: &mut Child) -> io::Result<()> {
    if child.try_wait()?.is_none() {
        if let Err(error) = child.kill() {
            if child.try_wait()?.is_none() {
                return Err(error);
            }
        }
    }
    child.wait().map(|_| ())
}

fn job_id(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|pid| *pid != 0)
}

fn is_shell_internal(name: &str) -> bool {
    matches!(
        name,
        "alias"
            | "cd"
            | "config"
            | "exit"
            | "help"
            | "history"
            | "jobs"
            | "kill"
            | "run"
            | "set"
            | "status"
            | "unset"
            | "wait"
            | "watch"
    )
}

fn parse_watch(args: &[String]) -> Result<(Duration, String), String> {
    let (interval, args) = if args.first().is_some_and(|arg| arg == "-n") {
        let seconds = args
            .get(1)
            .ok_or("usage: @watch [-n SEC] COMMAND [ARGS...]")?
            .parse::<f64>()
            .map_err(|_| "interval must be a positive number of seconds")?;
        let duration = Duration::try_from_secs_f64(seconds)
            .map_err(|_| "interval must be a positive number of seconds")?;
        if duration.is_zero() {
            return Err("interval must be a positive number of seconds".into());
        }
        (duration, &args[2..])
    } else {
        (Duration::from_secs(2), args)
    };
    let args = if args.first().is_some_and(|arg| arg == "--") {
        &args[1..]
    } else if args.first().is_some_and(|arg| arg.starts_with('-')) {
        return Err(format!("unknown option: {}", args[0]));
    } else {
        args
    };
    if args.is_empty() {
        return Err("usage: @watch [-n SEC] COMMAND [ARGS...]".into());
    }
    let command = if args.len() == 1 {
        args[0].clone()
    } else {
        args.iter()
            .map(|arg| {
                shlex::try_quote(arg)
                    .map(|quoted| quoted.into_owned())
                    .map_err(|error| format!("cannot quote command argument: {error}"))
            })
            .collect::<Result<Vec<_>, _>>()?
            .join(" ")
    };
    if command.trim().is_empty() {
        return Err("command must not be empty".into());
    }
    Ok((interval, command))
}

fn is_output_builtin(name: &str) -> bool {
    matches!(
        name,
        "pwd" | "env" | "set" | "history" | "alias" | "config" | "status" | "help" | "jobs"
    )
}

fn list_environment(output: &mut dyn Write) -> io::Result<()> {
    for (name, value) in env::vars_os() {
        writeln!(
            output,
            "{}={}",
            name.to_string_lossy(),
            value.to_string_lossy()
        )?;
    }
    Ok(())
}

fn tokenize_command(source: &str) -> Result<Vec<String>, &'static str> {
    shlex::split(source)
        .map(expand_tokens)
        .ok_or("unmatched quote")
}

fn expand_tokens(tokens: Vec<String>) -> Vec<String> {
    tokens
        .into_iter()
        .map(|token| {
            let expanded = formatting::expand(&env_expand(&token));
            if expanded == "~" || expanded.starts_with("~/") || expanded.starts_with("~\\") {
                if let Some(home) = dirs::home_dir() {
                    if expanded == "~" {
                        return home.to_string_lossy().into_owned();
                    }
                    return home.join(&expanded[2..]).to_string_lossy().into_owned();
                }
            }
            expanded
        })
        .collect()
}

fn env_expand(value: &str) -> String {
    shellexpand(value)
}

fn shellexpand(value: &str) -> String {
    let mut result = value.to_string();
    for (key, val) in env::vars() {
        result = result.replace(&format!("${}", key), &val);
    }
    result
}

fn expand_history(
    command: &str,
    history: &History,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let Some(event) = command.strip_prefix('!') else {
        return Ok(None);
    };
    if event.is_empty() {
        return Ok(None);
    }
    let result = if event == "!" {
        history
            .search("", SearchMode::Substring, 1)?
            .into_iter()
            .next()
            .map(|(_, command)| command)
    } else if event.chars().all(|c| c.is_ascii_digit()) {
        history.get(event.parse()?)?
    } else {
        history
            .search(event, SearchMode::Prefix, 1)?
            .into_iter()
            .next()
            .map(|(_, command)| command)
    };
    result
        .map(Some)
        .ok_or_else(|| format!("history event not found: {command}").into())
}

#[cfg(test)]
mod tests {
    use super::{
        expand_history, is_shell_internal, parse_output_redirections, parse_pipeline_command,
        parse_watch, split_pipeline, stop_child, wait_foreground, ConfigStatus, History,
        PromptHighlighter, SearchMode, Shell,
    };
    use crate::formatting::strip_ansi_sequences;
    use rustyline::highlight::Highlighter;
    use rustyline::history::{History as EditorHistory, SearchDirection};
    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "rash-history-test-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed)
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

    fn test_shell(directory: &TestDirectory) -> Shell {
        test_shell_at(&directory.0)
    }

    fn test_shell_at(directory: &Path) -> Shell {
        Shell {
            cwd: directory.to_path_buf(),
            aliases: HashMap::new(),
            history: History::new(&directory.join("history.sqlite3")),
            prompt: String::new(),
            jobs: Vec::new(),
            config_path: directory.join("config.toml"),
            config_status: ConfigStatus::NotFound,
            startup_path: directory.join("startup.lua"),
            lua_dir: None,
            busybox: None,
            busybox_status: None,
            busybox_applets: HashSet::new(),
            script_depth: 0,
            interrupt: None,
            watch_active: false,
        }
    }

    fn config_output(shell: &mut Shell, args: &[&str]) -> String {
        let mut output = Vec::new();
        let args = args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        shell.execute_config(&args, &mut output).unwrap();
        String::from_utf8(output).unwrap()
    }

    fn history_output(shell: &mut Shell, args: &[&str]) -> String {
        let mut output = Vec::new();
        let args = args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        shell.execute_history(&args, &mut output).unwrap();
        String::from_utf8(output).unwrap()
    }

    #[test]
    fn watch_validates_interval_and_preserves_command_arguments() {
        let args = |values: &[&str]| {
            values
                .iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>()
        };
        let (interval, command) = parse_watch(&args(&["@alias", "hello world"])).unwrap();
        assert_eq!(interval, std::time::Duration::from_secs(2));
        assert_eq!(shlex::split(&command).unwrap(), ["@alias", "hello world"]);
        let (interval, command) = parse_watch(&args(&["-n", "0.125", "@pwd | cat"])).unwrap();
        assert_eq!(interval, std::time::Duration::from_millis(125));
        assert_eq!(command, "@pwd | cat");
        for values in [
            vec![],
            vec!["-n"],
            vec!["-n", "1"],
            vec!["-n", "0", "@pwd"],
            vec!["-n", "-1", "@pwd"],
            vec!["-n", "NaN", "@pwd"],
            vec!["-n", "inf", "@pwd"],
            vec!["-n", "1e-100", "@pwd"],
            vec!["-x", "@pwd"],
            vec![" "],
        ] {
            assert!(parse_watch(&args(&values)).is_err(), "{values:?}");
        }
    }

    #[test]
    fn watch_repeats_and_interrupts_without_recording_each_iteration() {
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let directory = TestDirectory::new();
        let script = directory.0.join("watch script.lua");
        std::fs::write(
            &script,
            "local file = assert(io.open(arg[1], 'ab')); assert(file:write('x')); assert(file:close()); os.exit(7)",
        )
        .unwrap();
        let mut shell = test_shell(&directory);
        shell.watch_active = true;
        assert_eq!(shell.watch(&["@pwd".into()]), 1);
        shell.watch_active = false;
        for (index, (option, minimum)) in [
            ("-n 0.1 ", Duration::from_millis(100)),
            ("", Duration::from_secs(2)),
        ]
        .into_iter()
        .enumerate()
        {
            let output = directory.0.join(format!("watch output {index}.txt"));
            let interrupt = Arc::new(AtomicBool::new(false));
            shell.interrupt = Some(Arc::clone(&interrupt));
            let output_for_thread = output.clone();
            let worker = std::thread::spawn(move || {
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(6) {
                    if std::fs::read(&output_for_thread).is_ok_and(|contents| contents.len() >= 2) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                interrupt.store(true, Ordering::SeqCst);
            });
            let command = format!(
                "@watch {option}@run {} {}",
                shlex::try_quote(script.to_str().unwrap()).unwrap(),
                shlex::try_quote(output.to_str().unwrap()).unwrap()
            );
            let start = Instant::now();
            assert_eq!(shell.execute_line(&command), 130);
            worker.join().unwrap();
            assert!(start.elapsed() >= minimum);
            assert!(std::fs::read(&output).unwrap().len() >= 2);
            let entries = shell.history.search("", SearchMode::Substring, 10).unwrap();
            assert_eq!(entries.len(), index + 1);
            assert_eq!(entries[0].1, command);
        }
    }

    #[test]
    fn busybox_applet_lookup_preserves_shell_internal_commands() {
        assert!(is_shell_internal("exit"));
        assert!(is_shell_internal("cd"));
        assert!(!is_shell_internal("ls"));
        assert!(!is_shell_internal("pwd"));
        assert!(is_shell_internal("status"));
    }

    #[test]
    #[cfg(any(windows, target_os = "linux"))]
    fn status_is_available_in_redirection_and_pipelines() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        let output = directory.0.join("status.txt");
        let quoted = shlex::try_quote(output.to_str().unwrap()).unwrap();
        assert_eq!(shell.execute_line(&format!("@status > {quoted}")), 0);
        let text = std::fs::read_to_string(&output).unwrap();
        assert!(text.contains(&format!("ID: {}", std::process::id())));
        assert!(text.contains(&format!("RASH version: {}", env!("CARGO_PKG_VERSION"))));
        assert!(text.contains(&format!("Compiler: {}", env!("RASH_BUILD_RUSTC"))));
        assert!(text.contains(&format!("Target: {}", env!("RASH_BUILD_TARGET"))));
        assert!(text.contains(&format!(
            "Linker driver (build-time probe): {}",
            env!("RASH_BUILD_LINKER")
        )));
        let version: String = mlua::Lua::new().globals().get("_VERSION").unwrap();
        assert!(text.contains(&format!("Lua runtime: {version} (embedded)")));
        assert!(text.contains("raylib library: "));
        assert!(text.contains("Code (executable pages):"));
        assert!(text.contains("Data (other pages):"));

        let filter = if cfg!(windows) { "findstr" } else { "grep" };
        assert_eq!(
            shell.execute_line(&format!("@status | {filter} Code > {quoted}")),
            0
        );
        assert!(std::fs::read_to_string(&output)
            .unwrap()
            .contains("Code (executable pages):"));
        assert_eq!(shell.execute_line("@status extra"), 1);
    }

    #[test]
    fn set_lists_and_updates_the_session_environment() {
        struct RestoreEnv {
            name: String,
            previous: Option<std::ffi::OsString>,
        }
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                if let Some(value) = &self.previous {
                    std::env::set_var(&self.name, value);
                } else {
                    std::env::remove_var(&self.name);
                }
            }
        }

        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        let name = format!("RASH_SET_TEST_{}", std::process::id());
        let _restore = RestoreEnv {
            previous: std::env::var_os(&name),
            name: name.clone(),
        };
        assert_eq!(
            shell.execute_line(&format!("@set {name}='hello world=ok'")),
            0
        );
        assert_eq!(std::env::var(&name).unwrap(), "hello world=ok");
        assert_eq!(
            super::expand_tokens(vec![format!("${name}")]),
            ["hello world=ok"]
        );

        let mut output = Vec::new();
        Shell::execute_set(&[], &mut output).unwrap();
        assert!(String::from_utf8_lossy(&output).contains(&format!("{name}=hello world=ok\n")));

        let filter = if cfg!(windows) { "findstr" } else { "grep" };
        let output = directory.0.join("set-output.txt");
        let quoted = shlex::try_quote(output.to_str().unwrap()).unwrap();
        assert_eq!(
            shell.execute_line(&format!("@set | {filter} {name} > {quoted}")),
            0
        );
        assert_eq!(
            std::fs::read_to_string(&output)
                .unwrap()
                .replace("\r\n", "\n"),
            format!("{name}=hello world=ok\n")
        );

        let mut child = if cfg!(windows) {
            let mut child = std::process::Command::new("cmd");
            child.args(["/C", &format!("echo %{name}%")]);
            child
        } else {
            let mut child = std::process::Command::new("sh");
            child.args(["-c", &format!("printf '%s' \"${name}\"")]);
            child
        };
        let inherited = child.output().unwrap();
        assert!(inherited.status.success());
        assert_eq!(
            String::from_utf8(inherited.stdout).unwrap().trim(),
            "hello world=ok"
        );

        assert_eq!(shell.execute_line(&format!("@set {name}=")), 0);
        assert_eq!(std::env::var(&name).unwrap(), "");
        assert_eq!(shell.execute_line("@set =value"), 1);
        assert_eq!(shell.execute_line("@set missing-equals"), 1);
        assert_eq!(shell.execute_line(&format!("@set {name}=one extra")), 1);
        assert_eq!(std::env::var(&name).unwrap(), "");
    }

    #[test]
    fn pipeline_parser_respects_quotes_and_escapes() {
        assert!(split_pipeline(r#"echo "a|b" '\|' c\|d"#).unwrap().is_none());
        assert_eq!(
            split_pipeline(r#"echo "a|b"|grep 'a|b'|grep a"#).unwrap(),
            Some(vec![r#"echo "a|b""#, "grep 'a|b'", "grep a"])
        );
        assert!(split_pipeline("| cat").is_err());
        assert!(split_pipeline("cat || cat").is_err());
        assert!(split_pipeline("cat | ").is_err());
        assert!(split_pipeline("cat | 'unterminated").is_err());
        assert!(split_pipeline("echo test # | comment").unwrap().is_none());
        assert!(parse_pipeline_command("@PWD 1 < 2 | cat").is_err());
        let stages = parse_pipeline_command("@PWD '1 < 2' > output | cat")
            .unwrap()
            .unwrap();
        assert_eq!(stages[0].source.trim(), "@PWD '1 < 2'");
        assert_eq!(stages[0].redirects[0].path, "output");
    }

    #[test]
    fn interrupted_chain_does_not_run_later_commands() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        shell.interrupt = Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            true,
        )));
        assert_eq!(
            shell.execute_shell_inner("@alias first=pwd; @alias second=pwd"),
            130
        );
        assert_eq!(shell.aliases.get("first").map(String::as_str), Some("pwd"));
        assert!(!shell.aliases.contains_key("second"));
    }

    #[test]
    fn invalid_configured_aliases_report_errors() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        let config: toml::Value =
            toml::from_str("[aliases]\nempty = ''\nbroken = \"'\"\n").unwrap();
        shell.apply_config(&config);
        assert_eq!(shell.execute_line("empty"), 1);
        assert_eq!(shell.execute_line("empty argument"), 1);
        assert_eq!(shell.execute_line("broken"), 1);
        assert_eq!(shell.execute_line("empty | missing-command"), 1);
    }

    #[test]
    fn prefixed_builtins_and_aliases_dispatch_consistently() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        shell.aliases.insert("pwd".into(), "'".into());
        assert_eq!(shell.execute_line("@pwd"), 0);
        assert_eq!(shell.execute_line("@pwd > output.txt"), 0);
        assert_eq!(
            std::fs::read(directory.0.join("output.txt")).unwrap(),
            format!("{}\n", directory.0.display()).as_bytes()
        );

        shell.aliases.insert("say".into(), "@pwd".into());
        assert_eq!(shell.execute_line("say > output.txt"), 0);
        assert_eq!(
            std::fs::read(directory.0.join("output.txt")).unwrap(),
            format!("{}\n", directory.0.display()).as_bytes()
        );
        assert_eq!(shell.execute_line("say | @cd ."), 1);
    }

    #[test]
    fn output_redirection_parser_respects_quotes_and_reports_bad_syntax() {
        let (command, redirects) =
            parse_output_redirections(r#"echo "a>b" x\>y>>"output file.txt""#).unwrap();
        assert_eq!(shlex::split(&command).unwrap(), ["echo", "a>b", "x>y"]);
        assert_eq!(redirects.len(), 1);
        assert_eq!(redirects[0].path, "output file.txt");
        assert!(redirects[0].append);
        assert!(parse_output_redirections("echo hello >").is_err());
        assert!(parse_output_redirections("echo hello 2>errors.txt").is_err());
        assert!(parse_output_redirections("echo hello >&1").is_err());
        assert!(parse_output_redirections("cat < input.txt").is_err());
        assert!(parse_output_redirections("echo hello > file &").is_err());
        assert!(parse_output_redirections("echo hello # > ignored")
            .unwrap()
            .1
            .is_empty());
    }

    #[test]
    fn pipelines_stream_external_commands_and_output_builtins() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        let input = directory.0.join("input.txt");
        let output = directory.0.join("output.txt");
        let data = "target abcdefghijklmnopqrstuvwxyz\n".repeat(20_000);
        std::fs::write(&input, &data).unwrap();
        let filter = if cfg!(windows) { "findstr" } else { "grep" };
        let file = shlex::try_quote(input.to_str().unwrap()).unwrap();
        let command = format!("{filter} target {file}|{filter} target|{filter} target");
        let stages = parse_pipeline_command(&command).unwrap().unwrap();
        assert_eq!(
            shell.execute_pipeline(stages, Some(std::fs::File::create(&output).unwrap())),
            0
        );
        assert_eq!(
            std::fs::read_to_string(&output)
                .unwrap()
                .replace("\r\n", "\n"),
            data
        );

        shell
            .aliases
            .insert("testalias".into(), "hello | world".into());
        let command = format!("@alias | {filter} hello");
        let stages = parse_pipeline_command(&command).unwrap().unwrap();
        assert_eq!(
            shell.execute_pipeline(stages, Some(std::fs::File::create(&output).unwrap())),
            0
        );
        assert_eq!(
            std::fs::read_to_string(&output)
                .unwrap()
                .replace("\r\n", "\n"),
            "testalias=hello | world\n"
        );

        shell
            .aliases
            .insert("testalias".into(), "echo value".into());
        let command = format!("@alias | {filter} testalias");
        let stages = parse_pipeline_command(&command).unwrap().unwrap();
        assert_eq!(
            shell.execute_pipeline(stages, Some(std::fs::File::create(&output).unwrap())),
            0
        );
        assert!(std::fs::read_to_string(&output)
            .unwrap()
            .contains("testalias=echo value"));

        shell.aliases.insert("filter".into(), filter.into());
        let command = format!("filter target {file} | filter target");
        let stages = parse_pipeline_command(&command).unwrap().unwrap();
        assert_eq!(
            shell.execute_pipeline(stages, Some(std::fs::File::create(&output).unwrap())),
            0
        );
        assert_eq!(
            std::fs::read_to_string(&output)
                .unwrap()
                .replace("\r\n", "\n"),
            data
        );

        let command = format!("{filter} target {file} | {filter} no-such-match");
        let stages = parse_pipeline_command(&command).unwrap().unwrap();
        assert_eq!(
            shell.execute_pipeline(stages, Some(std::fs::File::create(&output).unwrap())),
            1
        );
        assert_eq!(shell.execute_line("cat |"), 1);
        assert_eq!(shell.execute_line("@cd . | cat"), 1);
        assert_eq!(
            shell.execute_line("rash-command-that-does-not-exist | cat"),
            127
        );
    }

    #[test]
    #[cfg(any(unix, windows))]
    fn pipelines_dispatch_busybox_applets() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        #[cfg(windows)]
        let busybox = directory.0.join("fake-busybox.cmd");
        #[cfg(windows)]
        std::fs::write(
            &busybox,
            "@echo off\r\n\
             if \"%1\"==\"--list\" echo cat\r\n\
             if \"%1\"==\"--list\" echo grep\r\n\
             if \"%1\"==\"--list\" echo pwd\r\n\
             if \"%1\"==\"--list\" echo print\r\n\
             if \"%1\"==\"--list\" exit /b 0\r\n\
             if \"%1\"==\"cat\" type \"%2\"\r\n\
             if \"%1\"==\"cat\" exit /b %errorlevel%\r\n\
             if \"%1\"==\"grep\" findstr \"%2\"\r\n\
             if \"%1\"==\"pwd\" exit /b 9\r\n\
             if \"%1\"==\"print\" exit /b 9\r\n\
             exit /b %errorlevel%\r\n",
        )
        .unwrap();
        #[cfg(unix)]
        let busybox = {
            use std::os::unix::fs::PermissionsExt;

            let path = directory.0.join("fake-busybox");
            std::fs::write(
                &path,
                "#!/bin/sh\ncase \"$1\" in\n\
                 --list) printf 'cat\\ngrep\\npwd\\nprint\\n' ;;\n\
                 cat) exec cat \"$2\" ;;\n\
                 grep) exec grep \"$2\" ;;\n\
                 pwd|print) exit 9 ;;\n\
                 esac\n",
            )
            .unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        shell.busybox = Some(busybox.to_string_lossy().into_owned());
        let input = directory.0.join("input.txt");
        let output = directory.0.join("output.txt");
        std::fs::write(&input, "hello world\r\nother\r\n").unwrap();
        let file = shlex::try_quote(input.to_str().unwrap()).unwrap();
        shell.aliases.insert("cat".into(), "'".into());
        assert_eq!(shell.execute_line(&format!("cat {file}")), 1);
        shell.aliases.remove("cat");
        assert_eq!(shell.execute_line(&format!("cat {file}")), 0);
        shell.aliases.insert("pwd".into(), "'".into());
        assert_eq!(shell.execute_line("pwd"), 1);
        shell.aliases.remove("pwd");
        assert_eq!(shell.execute_line("pwd"), 9);
        assert_eq!(shell.execute_line("pwd > pwd.txt"), 9);
        assert_eq!(shell.execute_line("print"), 9);
        assert_eq!(shell.execute_line("@print"), 1);
        assert_eq!(shell.execute_line("@println"), 1);
        assert_eq!(shell.execute_line("@pwd > pwd.txt"), 0);
        assert_eq!(
            std::fs::read(directory.0.join("pwd.txt")).unwrap(),
            format!("{}\n", directory.0.display()).as_bytes()
        );
        shell.aliases.insert("shortcut".into(), "cat".into());
        assert_eq!(shell.execute_line(&format!("shortcut {file}")), 0);
        assert_eq!(
            shell.execute_line(&format!("shortcut {file} | grep hello")),
            0
        );
        let command = format!("cat {file} | grep hello");
        let stages = parse_pipeline_command(&command).unwrap().unwrap();
        assert_eq!(
            shell.execute_pipeline(stages, Some(std::fs::File::create(&output).unwrap())),
            0
        );
        assert_eq!(
            std::fs::read_to_string(output)
                .unwrap()
                .replace("\r\n", "\n"),
            "hello world\n"
        );

        let command = format!("cat {file} | grep hello > 'test file.txt'");
        assert_eq!(shell.execute_line(&command), 0);
        let redirected = directory.0.join("test file.txt");
        assert_eq!(
            std::fs::read_to_string(&redirected)
                .unwrap()
                .replace("\r\n", "\n"),
            "hello world\n"
        );
        assert_eq!(shell.execute_line(&command.replace(" > ", " >> ")), 0);
        assert_eq!(
            std::fs::read_to_string(&redirected)
                .unwrap()
                .replace("\r\n", "\n"),
            "hello world\nhello world\n"
        );
        assert_eq!(shell.execute_line(&command), 0);
        assert_eq!(
            std::fs::read_to_string(&redirected)
                .unwrap()
                .replace("\r\n", "\n"),
            "hello world\n"
        );

        let command = format!("cat {file} > first.txt | grep hello > second.txt");
        assert_eq!(shell.execute_line(&command), 1);
        assert_eq!(
            std::fs::read_to_string(directory.0.join("first.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "hello world\nother\n"
        );
        assert_eq!(
            std::fs::read_to_string(directory.0.join("second.txt")).unwrap(),
            ""
        );
        let command = format!("cat {file} > old.txt > latest.txt");
        assert_eq!(shell.execute_line(&command), 0);
        assert_eq!(
            std::fs::read_to_string(directory.0.join("old.txt")).unwrap(),
            ""
        );
        assert!(std::fs::read_to_string(directory.0.join("latest.txt"))
            .unwrap()
            .contains("hello world"));
        let invalid = directory.0.join("missing").join("result.txt");
        let invalid = shlex::try_quote(invalid.to_str().unwrap()).unwrap();
        let command = format!("cat {file} | grep hello > {invalid}");
        assert_eq!(shell.execute_line(&command), 1);
        let command = format!("cat {file} > untouched.txt >");
        assert_eq!(shell.execute_line(&command), 1);
        assert!(!directory.0.join("untouched.txt").exists());
        assert_eq!(shell.execute_line("@config > config.txt"), 0);
        assert!(std::fs::read_to_string(directory.0.join("config.txt"))
            .unwrap()
            .contains("Shell:"));
    }

    #[test]
    fn alias_lists_configured_and_session_aliases_in_name_order() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        let mut output = Vec::new();
        shell.list_aliases(&mut output).unwrap();
        assert!(output.is_empty());

        let config: toml::Value = toml::from_str("[aliases]\nll = 'ls -l'\n").unwrap();
        shell.apply_config(&config);
        assert_eq!(shell.execute_line("@alias zebra='echo hello world'"), 0);
        assert_eq!(shell.execute_line("@alias aardvark=pwd"), 0);
        assert_eq!(shell.execute_line("@alias"), 0);
        shell.list_aliases(&mut output).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "aardvark=pwd\nll=ls -l\nzebra=echo hello world\n"
        );

        assert_eq!(shell.execute_line("@alias zebra="), 0);
        let mut output = Vec::new();
        shell.list_aliases(&mut output).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "aardvark=pwd\nll=ls -l\n"
        );
    }

    #[test]
    fn config_displays_live_settings_and_sections() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        shell.prompt = "{user}> ".into();
        shell.history.enabled = false;
        shell.history.limit = 42;
        std::fs::write(&shell.startup_path, "print(1)").unwrap();

        let output = config_output(&mut shell, &[]);
        assert!(output.contains(&format!("Version: {}", env!("CARGO_PKG_VERSION"))));
        assert!(output.contains(&format!("Working directory: {}", directory.0.display())));
        assert!(output.contains("Prompt template: \"{user}> \""));
        assert!(output.contains(&format!("File: {} (not found", shell.config_path.display())));
        assert!(output.contains(&format!(
            "Startup script: {} (exists)",
            shell.startup_path.display()
        )));
        assert!(output.contains(&format!("Database: {}", shell.history.path().display())));
        assert!(output.contains("Recording: off"));
        assert!(output.contains("Entry limit: 42"));
        assert!(output.contains("Status: disabled"));

        shell.history.enabled = true;
        shell.history.limit = 0;
        let output = config_output(&mut shell, &["HISTORY"]);
        assert!(output.contains("Recording: on (no entries stored with a zero limit)"));
        assert!(!output.contains("BusyBox:"));
        assert_eq!(shell.execute_line("@config history"), 0);
        assert_eq!(shell.execute_line("@config invalid"), 1);
        assert_eq!(shell.execute_line("@config history extra"), 1);
    }

    #[test]
    fn startup_runs_only_lua_and_config_reports_it() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        shell.history.enabled = false;
        let lua = shell.startup_path.clone();
        let basic = lua.with_extension("bas");
        std::fs::write(&basic, "rash.run('@alias startup_choice=basic')\n").unwrap();
        shell.run_startup();
        assert!(!shell.aliases.contains_key("startup_choice"));
        assert!(basic.is_file());
        std::fs::write(&lua, "rash.run('@alias startup_choice=lua')\n").unwrap();
        shell.run_startup();
        assert_eq!(
            shell.aliases.get("startup_choice").map(String::as_str),
            Some("lua")
        );
        assert!(config_output(&mut shell, &["configuration"]).contains(&lua.display().to_string()));
    }

    #[test]
    fn lua_scripts_dispatch_directly_and_through_run() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        shell.history.enabled = false;
        let script = directory.0.join("example script.LUA");
        std::fs::write(
            &script,
            "assert(arg[1] == 'two words'); rash.run('@alias lua_dispatch=works'); os.exit(7)",
        )
        .unwrap();
        assert_eq!(shell.execute_line("'example script.LUA' 'two words'"), 7);
        assert_eq!(
            shell.execute_line("@run 'example script.LUA' 'two words'"),
            7
        );
        assert_eq!(
            shell.aliases.get("lua_dispatch").map(String::as_str),
            Some("works")
        );
    }

    #[test]
    fn alias_cannot_dispatch_a_basic_file_to_the_os() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        std::fs::write(directory.0.join("old.bas"), "os.exit(7)").unwrap();
        shell.aliases.insert("legacy".into(), "old.bas".into());
        assert_eq!(shell.execute_line("legacy"), 1);
    }

    #[test]
    fn config_reports_load_status_and_busybox_availability() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        shell.load_config();
        assert!(config_output(&mut shell, &["configuration"]).contains("not found; not loaded"));
        std::fs::write(&shell.config_path, "[shell]\nprompt = 'test> '\n").unwrap();
        shell.load_config();
        assert!(config_output(&mut shell, &["configuration"]).contains("(loaded)"));
        assert!(config_output(&mut shell, &["shell"]).contains("test> "));

        std::fs::write(&shell.config_path, "[invalid").unwrap();
        shell.load_config();
        assert!(config_output(&mut shell, &["configuration"]).contains("(invalid; not loaded)"));

        shell.busybox = Some(directory.0.join("missing-busybox").to_string_lossy().into());
        let output = config_output(&mut shell, &["busybox"]);
        assert!(output.contains("Configured executable: "));
        assert!(output.contains("Status: unavailable ("));
        shell.busybox = Some(std::env::current_exe().unwrap().to_string_lossy().into());
        shell.busybox_status = None;
        assert!(config_output(&mut shell, &["busybox"]).contains("Status: available"));
    }

    #[test]
    fn prompt_highlighter_preserves_colors_without_affecting_measured_text() {
        let colored = "\x1b[1;32muser\x1b[0m@host$ ";
        let plain = strip_ansi_sequences(colored);
        let helper = PromptHighlighter {
            colored_prompt: colored.into(),
            completion: Default::default(),
        };

        assert_eq!(plain, "user@host$ ");
        assert_eq!(helper.highlight_prompt(&plain, true), colored);
        assert_eq!(
            helper.highlight_prompt("(search)`': ", false),
            "(search)`': "
        );
    }

    #[test]
    fn output_builtins_handle_arguments_redirection_and_pipelines() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        let mut output = Vec::new();
        let status = shell.pipeline_builtin(&["pwd".into()], &mut output);
        assert_eq!(status, 0);
        let expected = format!("{}\n", directory.0.display());
        assert_eq!(output, expected.as_bytes());
        assert_eq!(shell.execute_line("@pwd > output.txt"), 0);
        assert_eq!(shell.execute_line("@pwd >> output.txt"), 0);
        assert_eq!(
            std::fs::read(directory.0.join("output.txt")).unwrap(),
            expected.repeat(2).as_bytes()
        );
        assert_eq!(shell.execute_line("@pwd | @pwd > pipeline.txt"), 0);
        assert_eq!(
            std::fs::read(directory.0.join("pipeline.txt")).unwrap(),
            expected.as_bytes()
        );
    }

    #[test]
    fn pipeline_builtin_stops_when_its_destination_fails() {
        struct FailingWriter(usize);
        impl std::io::Write for FailingWriter {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                self.0 += 1;
                Err(std::io::Error::other("destination failed"))
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        let mut writer = FailingWriter(0);
        assert_eq!(shell.pipeline_builtin(&["pwd".into()], &mut writer), 1);
        assert_eq!(writer.0, 1);
    }

    #[test]
    fn pipeline_slow_consumer_helper() {
        if std::env::args().any(|arg| arg == "shell::tests::pipeline_slow_consumer_helper") {
            std::thread::sleep(std::time::Duration::from_secs(10));
        }
    }

    #[test]
    fn interrupted_streaming_builtin_stops_a_blocked_pipeline() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        let mut db = rusqlite::Connection::open(shell.history.path()).unwrap();
        db.execute_batch(
            "CREATE TABLE commands (id INTEGER PRIMARY KEY, command TEXT NOT NULL, \
             timestamp TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP, cwd TEXT NOT NULL, status INTEGER);",
        )
        .unwrap();
        let transaction = db.transaction().unwrap();
        for index in 0..1000 {
            transaction
                .execute(
                    "INSERT INTO commands (command, cwd, status) VALUES (?1, 'cwd', 0)",
                    [format!("{index}-{}", "x".repeat(1024))],
                )
                .unwrap();
        }
        transaction.commit().unwrap();
        drop(db);

        let interrupt = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        shell.interrupt = Some(interrupt.clone());
        let signal = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            interrupt.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let executable = std::env::current_exe().unwrap();
        let executable = shlex::try_quote(executable.to_str().unwrap()).unwrap();
        let command =
            format!("@history | {executable} --exact shell::tests::pipeline_slow_consumer_helper");
        let start = std::time::Instant::now();
        assert_eq!(shell.execute_shell_inner(&command), 130);
        signal.join().unwrap();
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn foreground_child_helper() {
        if std::env::var_os("RASH_FOREGROUND_TEST_CHILD").is_some() {
            std::thread::sleep(std::time::Duration::from_secs(3));
        }
    }

    #[test]
    fn job_test_child_helper() {
        if !std::env::args().any(|arg| arg == "shell::tests::job_test_child_helper") {
            return;
        }
        match std::env::var("RASH_JOB_TEST_MODE").as_deref() {
            Ok("sleep") => std::thread::sleep(std::time::Duration::from_secs(30)),
            Ok("fail") => std::process::exit(7),
            Ok("completion") => println!("RASH_PTY_ALIAS_EXECUTED"),
            _ => {}
        }
    }

    struct JobTestShell(Shell);

    impl Drop for JobTestShell {
        fn drop(&mut self) {
            for child in &mut self.0.jobs {
                if let Err(error) = stop_child(child) {
                    eprintln!("could not clean up test job {}: {error}", child.id());
                }
            }
        }
    }

    fn add_test_job(shell: &mut Shell, mode: &str) -> u32 {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "shell::tests::job_test_child_helper"])
            .env("RASH_JOB_TEST_MODE", mode)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        shell.jobs.push(child);
        pid
    }

    #[test]
    fn job_commands_validate_ids_without_affecting_tracked_jobs() {
        let directory = TestDirectory::new();
        let mut guard = JobTestShell(test_shell(&directory));
        let shell = &mut guard.0;
        let pid = add_test_job(shell, "sleep");
        let unknown = if pid == u32::MAX { pid - 1 } else { u32::MAX };

        assert_eq!(shell.execute_shell_inner("@kill"), 2);
        assert_eq!(shell.execute_shell_inner("@kill not-a-pid"), 2);
        assert_eq!(shell.execute_shell_inner("@kill 0"), 2);
        assert_eq!(shell.execute_shell_inner(&format!("@kill {pid} extra")), 2);
        assert_eq!(shell.execute_shell_inner(&format!("@kill {unknown}")), 1);
        assert_eq!(shell.execute_shell_inner("@wait -1"), 2);
        assert_eq!(shell.execute_shell_inner(&format!("@wait {pid} {pid}")), 2);
        assert_eq!(
            shell.execute_shell_inner(&format!("@wait {pid} {unknown}")),
            1
        );
        assert_eq!(shell.jobs.len(), 1);
        assert!(shell.jobs[0].try_wait().unwrap().is_none());
    }

    #[test]
    fn kill_and_wait_report_job_outcomes() {
        let directory = TestDirectory::new();
        let mut guard = JobTestShell(test_shell(&directory));
        let shell = &mut guard.0;
        let pid = add_test_job(shell, "sleep");

        assert_eq!(shell.execute_line(&format!("@KILL {pid}")), 0);
        assert_ne!(shell.execute_line(&format!("@WAIT {pid}")), 0);
        assert!(shell.jobs.is_empty());
        assert_eq!(shell.execute_shell_inner(&format!("@kill {pid}")), 1);

        let finished = add_test_job(shell, "success");
        assert!(shell.jobs[0].wait().unwrap().success());
        assert_eq!(shell.execute_shell_inner(&format!("@kill {finished}")), 1);
        assert_eq!(shell.execute_shell_inner(&format!("@wait {finished}")), 0);
        assert!(shell.jobs.is_empty());
    }

    #[test]
    fn wait_selects_jobs_and_preserves_failures() {
        let directory = TestDirectory::new();
        let mut guard = JobTestShell(test_shell(&directory));
        let shell = &mut guard.0;
        let remaining = add_test_job(shell, "sleep");
        let success = add_test_job(shell, "success");
        let failure = add_test_job(shell, "fail");

        assert_eq!(
            shell.execute_shell_inner(&format!("@wait {failure} {success}")),
            7
        );
        assert_eq!(shell.jobs.len(), 1);
        assert_eq!(shell.jobs[0].id(), remaining);

        let mut output = Vec::new();
        let tokens = vec!["jobs".to_string()];
        shell
            .execute_output_builtin(&tokens, &mut output)
            .unwrap()
            .unwrap();
        assert_eq!(String::from_utf8(output).unwrap(), "1\n");

        let mut output = Vec::new();
        let tokens = vec!["jobs".to_string(), "-l".to_string()];
        shell
            .execute_output_builtin(&tokens, &mut output)
            .unwrap()
            .unwrap();
        assert_eq!(String::from_utf8(output).unwrap(), format!("{remaining}\n"));

        assert_eq!(shell.execute_shell_inner(&format!("@kill {remaining}")), 0);
        assert_ne!(shell.execute_shell_inner("@wait"), 0);
        assert!(shell.jobs.is_empty());

        add_test_job(shell, "fail");
        add_test_job(shell, "success");
        assert_eq!(shell.execute_shell_inner("@wait"), 7);
        assert!(shell.jobs.is_empty());
        assert_eq!(shell.execute_shell_inner("@wait"), 0);
    }

    #[test]
    fn interrupted_wait_retains_current_and_unselected_jobs() {
        let directory = TestDirectory::new();
        let mut guard = JobTestShell(test_shell(&directory));
        let shell = &mut guard.0;
        add_test_job(shell, "success");
        assert!(shell.jobs[0].wait().unwrap().success());
        let first = add_test_job(shell, "sleep");
        let second = add_test_job(shell, "sleep");
        let interrupt = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        shell.interrupt = Some(interrupt.clone());

        assert_eq!(shell.execute_shell_inner("@wait"), 130);
        assert_eq!(shell.execute_shell_inner(&format!("@wait {second}")), 130);
        assert_eq!(
            shell.jobs.iter().map(|job| job.id()).collect::<Vec<_>>(),
            vec![first, second]
        );

        interrupt.store(false, Ordering::SeqCst);
        assert_eq!(shell.execute_shell_inner(&format!("@kill {first}")), 0);
        assert_eq!(shell.execute_shell_inner(&format!("@kill {second}")), 0);
        assert_ne!(shell.execute_shell_inner("@wait"), 0);
        assert!(shell.jobs.is_empty());
    }

    #[test]
    fn background_jobs_can_be_listed_and_waited_for() {
        let directory = TestDirectory::new();
        let mut guard = JobTestShell(test_shell(&directory));
        let shell = &mut guard.0;
        let executable = std::env::current_exe().unwrap();
        let helper = "shell::tests::job_test_child_helper";
        let listed = std::process::Command::new(&executable)
            .args(["--list", "--exact", helper])
            .output()
            .unwrap();
        assert!(listed.status.success());
        assert!(String::from_utf8(listed.stdout)
            .unwrap()
            .contains(&format!("{helper}: test")));
        let executable = shlex::try_quote(executable.to_str().unwrap()).unwrap();

        assert_eq!(
            shell.execute_line(&format!("{executable} --exact {helper} &")),
            0
        );
        let pid = shell.jobs[0].id();
        let output = directory.0.join("jobs.txt");
        let quoted = shlex::try_quote(output.to_str().unwrap()).unwrap();
        assert_eq!(shell.execute_line(&format!("@jobs -l > {quoted}")), 0);
        assert_eq!(
            std::fs::read_to_string(&output).unwrap(),
            format!("{pid}\n")
        );
        assert_eq!(shell.execute_line(&format!("@wait {pid}")), 0);
        assert!(shell.jobs.is_empty());
    }

    #[test]
    fn interactive_repl_helper() {
        if std::env::var_os("RASH_REPL_TEST_CHILD").is_none()
            || !std::env::args().any(|arg| arg == "shell::tests::interactive_repl_helper")
        {
            return;
        }
        let directory = PathBuf::from(std::env::var_os("RASH_REPL_TEST_DIR").unwrap());
        let mut shell = test_shell_at(&directory);
        shell.load_config();
        shell.prompt = "\x1b[32mRASH-PTY> \x1b[0m".into();
        shell.history.enabled = false;
        let executable = std::env::current_exe().unwrap();
        let executable = shlex::try_quote(executable.to_str().unwrap()).unwrap();
        shell.aliases.insert(
            "rash_unique_alias".into(),
            format!("{executable} --exact shell::tests::job_test_child_helper --nocapture"),
        );
        assert_eq!(shell.repl(), 0);
    }

    #[test]
    fn foreground_wait_can_be_interrupted() {
        use std::process::{Command, Stdio};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "shell::tests::foreground_child_helper"])
            .env("RASH_FOREGROUND_TEST_CHILD", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let interrupt = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&interrupt);
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            signal.store(true, Ordering::SeqCst);
        });
        let start = Instant::now();
        let result = wait_foreground(&mut child, Some(&interrupt)).unwrap();
        stop_child(&mut child).unwrap();
        thread.join().unwrap();
        assert!(result.is_none());
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[cfg(any(unix, windows))]
    struct TestPty {
        child: Box<dyn portable_pty::Child + Send + Sync>,
        _master: Box<dyn portable_pty::MasterPty + Send>,
        writer: Box<dyn std::io::Write + Send>,
        output: std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>,
        pending: String,
        transcript: String,
    }

    #[cfg(any(unix, windows))]
    impl TestPty {
        fn new(directory: &TestDirectory) -> Self {
            Self::with_size(directory, portable_pty::PtySize::default())
        }

        fn with_size(directory: &TestDirectory, size: portable_pty::PtySize) -> Self {
            Self::with_size_and_path(directory, size, std::ffi::OsStr::new(""))
        }

        fn with_size_and_path(
            directory: &TestDirectory,
            size: portable_pty::PtySize,
            path: &std::ffi::OsStr,
        ) -> Self {
            use std::io::Read;

            let pair = portable_pty::native_pty_system()
                .openpty(size)
                .expect("open test pseudo-terminal");
            let mut reader = pair.master.try_clone_reader().unwrap();
            let writer = pair.master.take_writer().unwrap();
            let mut command = portable_pty::CommandBuilder::new(std::env::current_exe().unwrap());
            command.args([
                "--exact",
                "shell::tests::interactive_repl_helper",
                "--nocapture",
            ]);
            command.env("RASH_REPL_TEST_CHILD", "1");
            command.env("RASH_REPL_TEST_DIR", &directory.0);
            command.env("RASH_JOB_TEST_MODE", "completion");
            command.env("TERM", "xterm-256color");
            command.env("PATH", path);
            let child = pair.slave.spawn_command(command).unwrap();
            drop(pair.slave);
            let (sender, output) = std::sync::mpsc::channel();
            let terminal = Self {
                child,
                _master: pair.master,
                writer,
                output,
                pending: String::new(),
                transcript: String::new(),
            };
            std::thread::spawn(move || {
                let mut buffer = [0; 4096];
                loop {
                    match reader.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(length) => {
                            if sender.send(Ok(buffer[..length].to_vec())).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            let _ = sender.send(Err(error));
                            break;
                        }
                    }
                }
            });
            terminal
        }

        fn send(&mut self, input: &[u8]) {
            self.writer.write_all(input).unwrap();
            self.writer.flush().unwrap();
        }

        fn expect(&mut self, text: &str) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            loop {
                if let Some(position) = self.pending.find(text) {
                    self.pending.drain(..position + text.len());
                    return;
                }
                let chunk = self
                    .output
                    .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                    .unwrap_or_else(|error| {
                        panic!(
                            "waiting for {text:?}: {error}; output: {:?}",
                            self.transcript
                        )
                    })
                    .unwrap_or_else(|error| {
                        panic!(
                            "reading pseudo-terminal: {error}; output: {:?}",
                            self.transcript
                        )
                    });
                let chunk = String::from_utf8_lossy(&chunk);
                self.pending.push_str(&chunk);
                self.transcript.push_str(&chunk);
                // ConPTY may wait for a cursor-position reply before emitting output.
                while let Some(position) = self.pending.find("\x1b[6n") {
                    self.pending.replace_range(position..position + 4, "");
                    self.send(b"\x1b[1;1R");
                }
            }
        }

        fn expect_success(&mut self) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            loop {
                if let Some(status) = self.child.try_wait().unwrap() {
                    assert!(status.success(), "{status}; output: {:?}", self.transcript);
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "pseudo-terminal child did not exit; output: {:?}",
                    self.transcript
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }

    #[cfg(any(unix, windows))]
    impl Drop for TestPty {
        fn drop(&mut self) {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => {}
                Err(error) => eprintln!("could not query test terminal child: {error}"),
            }
            if let Err(error) = self.child.kill() {
                eprintln!("could not stop test terminal child: {error}");
            }
            if let Err(error) = self.child.wait() {
                eprintln!("could not wait for test terminal child: {error}");
            }
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn interactive_repl_recovers_from_ctrl_c_and_completes_commands_and_paths() {
        let directory = TestDirectory::new();
        let folder = directory.0.join("folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(
            folder.join("map file.lua"),
            "print('RASH_PTY_PATH_EXECUTED')",
        )
        .unwrap();
        std::fs::write(
            folder.join("cancel.lua"),
            "print('RASH_PTY_CANCELED_EXECUTED')",
        )
        .unwrap();
        let mut terminal = TestPty::new(&directory);
        terminal.expect("RASH-PTY>");
        terminal.send(b"@run folder/cancel.lua");
        terminal.expect("folder/cancel.lua");
        terminal.send(b"\x03");
        terminal.expect("RASH-PTY>");

        terminal.send(b"@run folder/ma\t\r");
        terminal.expect("RASH_PTY_PATH_EXECUTED");
        terminal.expect("RASH-PTY>");
        terminal.send(b"rash_unique_a\t\r");
        terminal.expect("RASH_PTY_ALIAS_EXECUTED");
        terminal.expect("RASH-PTY>");
        terminal.send(b"\x04");
        terminal.expect("test result: ok.");
        terminal.expect_success();
        assert!(!terminal.transcript.contains("RASH_PTY_CANCELED_EXECUTED"));
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn interactive_repl_completes_configured_lua_commands() {
        let directory = TestDirectory::new();
        let scripts = directory.0.join("scripts folder");
        std::fs::create_dir(&scripts).unwrap();
        std::fs::write(
            directory.0.join("config.toml"),
            "[shell]\nlua_dir = 'scripts folder'\n",
        )
        .unwrap();
        std::fs::write(
            scripts.join("rash_luadir_unique script.lua"),
            "print('RASH_PTY_LUA_DIR_EXECUTED')",
        )
        .unwrap();
        let mut terminal = TestPty::new(&directory);
        terminal.expect("RASH-PTY>");
        terminal.send(b"rash_luadir_uni\t\r");
        terminal.expect("RASH_PTY_LUA_DIR_EXECUTED");
        terminal.expect("RASH-PTY>");
        terminal.send(b"\x04");
        terminal.expect("test result: ok.");
        terminal.expect_success();
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn interactive_tab_prefers_lua_directory_to_path() {
        let directory = TestDirectory::new();
        let scripts = directory.0.join("scripts");
        let bin = directory.0.join("bin");
        std::fs::create_dir(&scripts).unwrap();
        std::fs::create_dir(&bin).unwrap();
        std::fs::write(
            directory.0.join("config.toml"),
            "[shell]\nlua_dir = 'scripts'\n",
        )
        .unwrap();
        std::fs::write(
            scripts.join("rash_priority_z.lua"),
            "print('RASH_PTY_LUA_PRIORITY')",
        )
        .unwrap();
        #[cfg(windows)]
        std::fs::write(
            bin.join("rash_priority_a.cmd"),
            "@echo off\r\necho RASH_PTY_PATH_PRIORITY\r\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = bin.join("rash_priority_a");
            std::fs::write(&path, "#!/bin/sh\nprintf 'RASH_PTY_PATH_PRIORITY\\n'\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut terminal = TestPty::with_size_and_path(
            &directory,
            portable_pty::PtySize::default(),
            bin.as_os_str(),
        );
        terminal.expect("RASH-PTY>");
        terminal.send(b"rash_priority_\t\r");
        terminal.expect("RASH_PTY_LUA_PRIORITY");
        terminal.expect("RASH-PTY>");
        terminal.send(b"rash_priority_\t\t\r");
        terminal.expect("RASH_PTY_PATH_PRIORITY");
        terminal.expect("RASH-PTY>");
        terminal.send(b"\x04");
        terminal.expect("test result: ok.");
        terminal.expect_success();
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn game_of_life_uses_terminal_dimensions() {
        let directory = TestDirectory::new();
        let mut terminal = TestPty::with_size(
            &directory,
            portable_pty::PtySize {
                rows: 40,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            },
        );
        terminal.expect("RASH-PTY>");
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join("game_of_life.lua");
        let pattern = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join("life_files")
            .join("20cQuadratic.rle");
        let script = shlex::try_quote(script.to_str().unwrap()).unwrap();
        let pattern = shlex::try_quote(pattern.to_str().unwrap()).unwrap();
        for (arguments, total) in [
            ("-g 0 -p 0".to_string(), 4440),
            ("-g 0 -p 0 -w 30".to_string(), 1110),
            ("-g 0 -p 0 -H 7".to_string(), 840),
            (format!("{pattern} -g 0"), 4320),
        ] {
            terminal.send(format!("@run {script} {arguments}\r").as_bytes());
            terminal.expect(&format!("Total cells: {total}"));
            terminal.expect("RASH-PTY>");
        }
        terminal
            ._master
            .resize(portable_pty::PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        terminal.send(format!("@run {script} {pattern} -g 0\r").as_bytes());
        terminal.expect("Total cells: 3201");
        terminal.expect("RASH-PTY>");
        terminal.send(b"\x04");
        terminal.expect("test result: ok.");
        terminal.expect_success();
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn analog_clock_refreshes_and_stops_with_ctrl_c() {
        let directory = TestDirectory::new();
        let mut terminal = TestPty::with_size(
            &directory,
            portable_pty::PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
        );
        terminal.expect("RASH-PTY>");
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join("analog_clock.lua");
        let script = shlex::try_quote(script.to_str().unwrap()).unwrap();
        terminal.send(format!("@run {script}\r").as_bytes());
        terminal.expect("Ctrl+C to exit");
        terminal.expect("Ctrl+C to exit");
        terminal.send(b"\x03");
        terminal.expect("RASH-PTY>");
        terminal.send(b"@alias clock-stopped=ok; @alias\r");
        terminal.expect("clock-stopped=ok");
        terminal.expect("RASH-PTY>");
        terminal.send(b"\x04");
        terminal.expect("test result: ok.");
        terminal.expect_success();
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn watch_runs_repeatedly_and_stops_on_ctrl_c() {
        let directory = TestDirectory::new();
        let mut terminal = TestPty::new(&directory);
        terminal.expect("RASH-PTY>");
        terminal.send(b"@alias rash_watch_tick=ok\r");
        terminal.expect("RASH-PTY>");
        terminal.send(b"@watch -n 0.1 @alias\r");
        terminal.expect("rash_watch_tick=ok");
        terminal.expect("rash_watch_tick=ok");
        terminal.expect("rash_watch_tick=ok");
        terminal.send(b"\x03");
        terminal.expect("RASH-PTY>");
        terminal.send(b"@watch -n 0.1 '@alias chain_a=1; @alias'\r");
        terminal.expect("chain_a=1");
        terminal.expect("chain_a=1");
        terminal.expect("chain_a=1");
        terminal.send(b"\x03");
        terminal.expect("RASH-PTY>");
        terminal.send(b"@alias watch-stopped=ok; @alias\r");
        terminal.expect("watch-stopped=ok");
        terminal.expect("RASH-PTY>");
        terminal.send(b"\x04");
        terminal.expect("test result: ok.");
        terminal.expect_success();
    }

    #[test]
    fn history_records_displays_searches_and_replays() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        assert_eq!(shell.execute_line("@alias value=pwd"), 0);
        assert_eq!(shell.execute_line("@alias other=pwd"), 0);
        shell.history.add("literal 100%_\\path", "cwd", 0).unwrap();

        let output = history_output(&mut shell, &[]);
        assert_eq!(
            output,
            "1 @alias value=pwd\n2 @alias other=pwd\n3 literal 100%_\\path\n"
        );
        for mode in ["search", "prefix"] {
            assert_eq!(
                history_output(&mut shell, &[mode, "@alias"]),
                "1 @alias value=pwd\n2 @alias other=pwd\n"
            );
        }
        assert_eq!(
            history_output(&mut shell, &["fuzzy", "alias"]),
            "1 @alias value=pwd\n2 @alias other=pwd\n"
        );
        assert!(history_output(&mut shell, &["search", "100%_\\"]).contains("literal 100%_\\path"));
        assert!(!history_output(&mut shell, &["search", "100%X"]).contains("literal"));
        assert!(history_output(&mut shell, &["prefix", "@alias v"]).contains("@alias value=pwd"));
        assert!(history_output(&mut shell, &["fuzzy", "a v p"]).contains("@alias value=pwd"));
        assert_eq!(
            expand_history("!!", &shell.history).unwrap().unwrap(),
            "literal 100%_\\path"
        );
        assert_eq!(
            expand_history("!@alias", &shell.history).unwrap().unwrap(),
            "@alias other=pwd"
        );
        assert_eq!(
            expand_history("!@alias v", &shell.history)
                .unwrap()
                .unwrap(),
            "@alias value=pwd"
        );

        let first = shell
            .history
            .search("@alias value", SearchMode::Prefix, 1)
            .unwrap()[0]
            .0;
        assert_eq!(
            expand_history(&format!("!{first}"), &shell.history)
                .unwrap()
                .unwrap(),
            "@alias value=pwd"
        );
        assert!(expand_history("!missing", &shell.history).is_err());
        assert_eq!(shell.execute_line(&format!("!{first}")), 0);
        assert_eq!(
            expand_history("!!", &shell.history).unwrap().unwrap(),
            "@alias value=pwd"
        );

        let reopened = test_shell(&directory);
        assert!(
            reopened
                .history
                .search("", SearchMode::Substring, 100)
                .unwrap()
                .len()
                >= 3
        );
    }

    #[test]
    fn history_off_clear_import_export_and_limits_work() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        shell.history.limit = 2;
        for command in ["first", "second", "third"] {
            shell.history.add(command, "cwd", 0).unwrap();
        }
        assert_eq!(history_output(&mut shell, &[]).lines().count(), 2);
        let export = directory.0.join("export.txt");
        history_output(&mut shell, &["export", export.to_str().unwrap()]);
        assert_eq!(std::fs::read_to_string(&export).unwrap(), "second\nthird\n");
        assert_eq!(shell.execute_line("@history off"), 0);
        shell.history.add("secret", "cwd", 0).unwrap();
        assert!(!history_output(&mut shell, &[]).contains("secret"));
        assert_eq!(shell.execute_line("@history clear"), 0);
        assert!(history_output(&mut shell, &[]).is_empty());
        history_output(&mut shell, &["on"]);
        history_output(&mut shell, &["import", export.to_str().unwrap()]);
        assert!(history_output(&mut shell, &[]).contains("second"));
        assert!(history_output(&mut shell, &[]).contains("third"));
        assert_eq!(shell.execute_line("@history clear"), 0);
        assert!(history_output(&mut shell, &[]).is_empty());
        shell.history.add("retained until clear", "cwd", 0).unwrap();
        assert_eq!(shell.execute_line("@history clear;"), 0);
        assert!(history_output(&mut shell, &[]).is_empty());
    }

    #[test]
    fn history_keeps_latest_exact_duplicates_with_their_metadata() {
        let directory = TestDirectory::new();
        let path = directory.0.join("history.sqlite3");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE commands (id INTEGER PRIMARY KEY, command TEXT NOT NULL COLLATE NOCASE, \
             timestamp TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP, cwd TEXT NOT NULL, status INTEGER);",
        )
        .unwrap();
        for (command, cwd, status) in [
            ("old", "first", 1),
            ("repeat\n雪", "before", 2),
            ("old", "latest", 3),
            ("Repeat\n雪", "case", 4),
            ("repeat\n雪 ", "space", 5),
        ] {
            db.execute(
                "INSERT INTO commands (command, cwd, status) VALUES (?1, ?2, ?3)",
                rusqlite::params![command, cwd, status],
            )
            .unwrap();
        }
        drop(db);

        let history = History::new(&path);
        history.add("repeat\n雪", "new", 6).unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        let mut statement = db
            .prepare("SELECT command, cwd, status FROM commands ORDER BY id")
            .unwrap();
        let entries = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i32>(2)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            entries,
            [
                ("old".into(), "latest".into(), 3),
                ("Repeat\n雪".into(), "case".into(), 4),
                ("repeat\n雪 ".into(), "space".into(), 5),
                ("repeat\n雪".into(), "new".into(), 6),
            ]
        );
    }

    #[test]
    fn failed_history_insert_does_not_remove_existing_duplicates() {
        let directory = TestDirectory::new();
        let path = directory.0.join("history.sqlite3");
        let history = History::new(&path);
        history.add("first", "cwd", 0).unwrap();
        history.add("second", "cwd", 0).unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TRIGGER reject_first BEFORE INSERT ON commands \
             WHEN NEW.command = 'first' BEGIN SELECT RAISE(FAIL, 'rejected'); END;",
        )
        .unwrap();
        drop(db);

        assert!(history.add("first", "cwd", 0).is_err());
        let commands = history
            .search("", SearchMode::Substring, 10)
            .unwrap()
            .into_iter()
            .map(|(_, command)| command)
            .collect::<Vec<_>>();
        assert_eq!(commands, ["second", "first"]);
    }

    #[test]
    fn history_import_preserves_limits_deduplication_and_committed_entries() {
        let directory = TestDirectory::new();
        let path = directory.0.join("history.sqlite3");
        let mut history = History::new(&path);
        history.limit = 0;
        history.import("ignored\n", "cwd").unwrap();
        assert!(!path.exists());

        history.limit = 2;
        history
            .import("first\nfirst\n\nsecond\nthird\n", "cwd")
            .unwrap();
        let commands = history
            .search("", SearchMode::Substring, 10)
            .unwrap()
            .into_iter()
            .map(|(_, command)| command)
            .collect::<Vec<_>>();
        assert_eq!(commands, ["third", "second"]);

        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TRIGGER reject_import BEFORE INSERT ON commands \
             WHEN NEW.command = 'reject' BEGIN SELECT RAISE(FAIL, 'rejected'); END;",
        )
        .unwrap();
        drop(db);
        assert!(history.import("accepted\nreject\nnever\n", "cwd").is_err());
        let commands = history
            .search("", SearchMode::Substring, 10)
            .unwrap()
            .into_iter()
            .map(|(_, command)| command)
            .collect::<Vec<_>>();
        assert_eq!(commands, ["accepted", "third"]);
    }

    #[test]
    fn existing_history_schema_with_session_id_is_supported() {
        let directory = TestDirectory::new();
        let history = History::new(&directory.0.join("history.sqlite3"));
        let db = rusqlite::Connection::open(directory.0.join("history.sqlite3")).unwrap();
        db.execute_batch(
            "CREATE TABLE commands (id INTEGER PRIMARY KEY, command TEXT NOT NULL, \
             timestamp TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP, cwd TEXT NOT NULL, \
             status INTEGER, session_id TEXT NOT NULL);",
        )
        .unwrap();
        drop(db);
        history.add("pwd", "cwd", 0).unwrap();
        assert_eq!(
            history.search("", SearchMode::Substring, 1).unwrap()[0].1,
            "pwd"
        );
    }

    #[test]
    fn editor_loads_persisted_history_in_chronological_order() {
        let directory = TestDirectory::new();
        let shell = test_shell(&directory);
        shell.history.add("first", "cwd", 0).unwrap();
        shell.history.add("second", "cwd", 0).unwrap();
        let mut editor =
            rustyline::Editor::<PromptHighlighter, rustyline::history::DefaultHistory>::new()
                .unwrap();
        shell.sync_editor_history(&mut editor).unwrap();
        let entries = editor.history();
        assert_eq!(
            entries
                .get(0, SearchDirection::Forward)
                .unwrap()
                .unwrap()
                .entry,
            "first"
        );
        assert_eq!(
            entries
                .get(1, SearchDirection::Forward)
                .unwrap()
                .unwrap()
                .entry,
            "second"
        );
    }

    #[test]
    fn history_database_errors_are_reported() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        shell.history = History::new(&directory.0);
        assert_eq!(shell.execute_line("@history"), 1);
        assert!(shell.history.add("command", "cwd", 0).is_err());
    }

    #[test]
    fn completed_local_lua_script_can_be_executed() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        std::fs::write(directory.0.join("example script.lua"), "os.exit(7)").unwrap();
        assert_eq!(shell.execute_line("'example script.lua'"), 7);
    }

    #[test]
    fn completed_nested_script_path_can_be_executed() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        let folder = directory.0.join("nested folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("example script.lua"), "os.exit(7)").unwrap();
        let line = "@run 'nested folder/exa";
        let (start, candidates) = shell.completion_state().complete(line, line.len());
        assert_eq!(candidates.len(), 1);
        let command = format!("{}{}", &line[..start], candidates[0].replacement);
        assert_eq!(shell.execute_line(&command), 7);
    }

    #[test]
    fn scripts_run_shell_commands_in_the_current_shell() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        std::fs::write(
            directory.0.join("outer.lua"),
            "assert(rash.run('@alias outer=pwd') == 0)\nos.exit(rash.run(\"@run 'nested script.lua'\"))\n",
        )
        .unwrap();
        std::fs::write(
            directory.0.join("nested script.lua"),
            "assert(rash.run('@alias nested=pwd') == 0)\n",
        )
        .unwrap();
        assert_eq!(shell.execute_script(&directory.0.join("outer.lua"), &[]), 0);
        assert_eq!(shell.aliases.get("outer").map(String::as_str), Some("pwd"));
        assert_eq!(shell.aliases.get("nested").map(String::as_str), Some("pwd"));
        assert_eq!(shell.script_depth, 0);
    }

    #[test]
    fn recursive_scripts_report_failure_without_overflowing() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        let script = directory.0.join("recursive.lua");
        std::fs::write(&script, "os.exit(rash.run('@run recursive.lua'))\n").unwrap();
        assert_eq!(shell.execute_script(&script, &[]), 1);
        assert_eq!(shell.script_depth, 0);
    }

    #[cfg(windows)]
    #[test]
    fn run_quicksort_with_quoted_windows_path() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        shell.cwd = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(
            shell.execute_line(r#"@run "examples\\\\\\\\quicksort.lua" 5"#),
            0
        );
    }

    #[cfg(windows)]
    #[test]
    fn run_game_of_life_with_quoted_windows_path() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        shell.cwd = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(
            shell.execute_line(r#"@run "examples\\\\game_of_life.lua" -w 2 -H 2 -p 0 -g 0"#),
            0
        );
    }

    #[cfg(windows)]
    #[test]
    fn run_bsp_dungeon_with_quoted_windows_path() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        shell.cwd = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(
            shell.execute_line(r#"@run "examples\\\\bsp_dungeon.lua" -W 5 -H 5 -s 1"#),
            0
        );
    }

    #[test]
    fn configured_aliases_are_available_for_completion() {
        let directory = TestDirectory::new();
        let mut shell = test_shell(&directory);
        let config: toml::Value = toml::from_str("[aliases]\nshortcut = 'pwd'\n").unwrap();
        shell.apply_config(&config);
        let (_, candidates) = shell.completion_state().complete("sho", 3);
        assert!(candidates
            .iter()
            .any(|candidate| candidate.replacement == "shortcut"));
    }
}
