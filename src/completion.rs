use rustyline::completion::Pair;
use std::collections::BTreeSet;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

const BUILTINS: &[&str] = &[
    "alias", "cd", "config", "env", "exit", "help", "history", "jobs", "kill", "pwd", "run", "set",
    "status", "unset", "wait", "watch",
];

#[derive(Default)]
pub struct CompletionState {
    pub cwd: PathBuf,
    pub aliases: Vec<String>,
    pub applets: Vec<String>,
    lua_dir: Option<PathBuf>,
    path: Option<OsString>,
    env_names: Vec<String>,
    #[cfg(windows)]
    extensions: Vec<String>,
}

impl CompletionState {
    pub fn new(
        cwd: PathBuf,
        aliases: Vec<String>,
        applets: Vec<String>,
        lua_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            cwd,
            aliases,
            applets,
            lua_dir,
            path: env::var_os("PATH"),
            env_names: env::vars_os()
                .filter_map(|(name, _)| name.into_string().ok())
                .collect(),
            #[cfg(windows)]
            extensions: env::var("PATHEXT")
                .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
                .split(';')
                .map(|extension| extension.trim_start_matches('.').to_ascii_lowercase())
                .collect(),
        }
    }

    pub fn complete(&self, line: &str, pos: usize) -> (usize, Vec<Pair>) {
        let before = &line[..pos];
        let start = word_start(before);
        let raw = &before[start..];
        let mut candidates = BTreeSet::new();

        if let Some((offset, prefix)) = environment_prefix(raw) {
            for name in &self.env_names {
                if starts_with(name, prefix, cfg!(windows)) {
                    candidates.insert(format!("${name}"));
                }
            }
            return (start + offset, pairs(candidates));
        }

        let word = decode_word(raw);
        let previous = before[..start].trim_end();
        let command_position = previous.is_empty()
            || previous.ends_with('|')
            || previous.ends_with('&')
            || previous.ends_with(';');
        let mut lua_candidates = BTreeSet::new();
        let mut path_candidates = BTreeSet::new();

        if command_position && !word.contains('/') && !word.contains('\\') {
            for name in BUILTINS {
                let name = format!("@{name}");
                if starts_with(&name, &word, true) {
                    candidates.insert(name);
                }
            }
            for name in self
                .aliases
                .iter()
                .map(String::as_str)
                .chain(self.applets.iter().map(String::as_str))
            {
                if starts_with(name, &word, true) {
                    candidates.insert(name.to_string());
                }
            }
            self.lua_commands(&word, &mut lua_candidates);
            self.path_commands(&word, &mut path_candidates);
        }
        self.path_candidates(&word, &mut candidates);
        if lua_candidates.is_empty() {
            candidates.extend(path_candidates);
            return (start, pairs(candidates));
        }
        let mut seen = BTreeSet::new();
        let ordered = [candidates, lua_candidates, path_candidates]
            .into_iter()
            .flatten()
            .filter(|candidate| seen.insert(candidate.clone()))
            .map(|candidate| Pair {
                display: candidate.clone(),
                replacement: candidate,
            })
            .collect();
        (start, ordered)
    }

    fn lua_commands(&self, prefix: &str, candidates: &mut BTreeSet<String>) {
        let Some(directory) = &self.lua_dir else {
            return;
        };
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                return;
            }
            Err(error) => {
                eprintln!(
                    "rash: cannot read Lua completion directory {}: {error}",
                    directory.display()
                );
                return;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    eprintln!(
                        "rash: cannot read Lua completion entry in {}: {error}",
                        directory.display()
                    );
                    continue;
                }
            };
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name.starts_with('@')
                || (name.starts_with('.') && !prefix.starts_with('.'))
                || !starts_with(&name, prefix, cfg!(windows))
                || !Path::new(&name)
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("lua"))
            {
                continue;
            }
            match entry.metadata() {
                Ok(metadata) if metadata.is_file() => insert_quoted(&name, candidates),
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    eprintln!("rash: cannot inspect {}: {error}", entry.path().display());
                }
            }
        }
    }

    fn path_commands(&self, prefix: &str, candidates: &mut BTreeSet<String>) {
        let Some(path) = &self.path else {
            return;
        };

        for directory in env::split_paths(path) {
            let directory = if directory.as_os_str().is_empty() {
                &self.cwd
            } else {
                &directory
            };
            let entries = match fs::read_dir(directory) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    eprintln!(
                        "rash: cannot read PATH directory {}: {error}",
                        directory.display()
                    );
                    continue;
                }
            };
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        eprintln!(
                            "rash: cannot read PATH entry in {}: {error}",
                            directory.display()
                        );
                        continue;
                    }
                };
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if !starts_with(&name, prefix, cfg!(windows)) {
                    continue;
                }
                let metadata = match entry.metadata() {
                    Ok(metadata) => metadata,
                    Err(error) => {
                        eprintln!("rash: cannot inspect {}: {error}", entry.path().display());
                        continue;
                    }
                };
                if !metadata.is_file() {
                    continue;
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if metadata.permissions().mode() & 0o111 == 0 {
                        continue;
                    }
                }
                #[cfg(windows)]
                {
                    let Some(extension) = entry
                        .path()
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .map(str::to_ascii_lowercase)
                    else {
                        continue;
                    };
                    if !self.extensions.contains(&extension) {
                        continue;
                    }
                    if let Some(stem) = Path::new(&name).file_stem().and_then(|stem| stem.to_str())
                    {
                        if starts_with(stem, prefix, true) {
                            insert_quoted(stem, candidates);
                        }
                    }
                }
                insert_quoted(&name, candidates);
            }
        }
    }

    fn path_candidates(&self, word: &str, candidates: &mut BTreeSet<String>) {
        let separator = word.rfind(|ch| ch == '/' || (cfg!(windows) && ch == '\\'));
        let (directory, prefix) = match separator {
            Some(index) => word.split_at(index + 1),
            None => ("", word),
        };
        let path = if directory == "~/" || (cfg!(windows) && directory == "~\\") {
            match dirs::home_dir() {
                Some(home) => home,
                None => return,
            }
        } else if directory.starts_with("~/") || (cfg!(windows) && directory.starts_with("~\\")) {
            match dirs::home_dir() {
                Some(home) => home.join(&directory[2..]),
                None => return,
            }
        } else {
            let path = Path::new(directory);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                self.cwd.join(path)
            }
        };
        let entries = match fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                return
            }
            Err(error) => {
                eprintln!(
                    "rash: cannot read completion directory {}: {error}",
                    path.display()
                );
                return;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    eprintln!(
                        "rash: cannot read completion entry in {}: {error}",
                        path.display()
                    );
                    continue;
                }
            };
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !starts_with(&name, prefix, cfg!(windows))
                || (name.starts_with('.') && !prefix.starts_with('.'))
            {
                continue;
            }
            #[cfg(windows)]
            let display_directory = completion_directory(directory);
            #[cfg(not(windows))]
            let display_directory = directory;
            let mut candidate = format!("{display_directory}{name}");
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => {
                    candidate.push('/');
                }
                Ok(kind) if kind.is_symlink() => match entry.metadata() {
                    Ok(metadata) if metadata.is_dir() => candidate.push('/'),
                    Ok(_) => {}
                    Err(error) => {
                        eprintln!("rash: cannot inspect {}: {error}", entry.path().display());
                        continue;
                    }
                },
                Ok(_) => {}
                Err(error) => {
                    eprintln!("rash: cannot inspect {}: {error}", entry.path().display());
                    continue;
                }
            }
            insert_quoted(&candidate, candidates);
        }
    }
}

#[cfg(windows)]
fn completion_directory(directory: &str) -> String {
    if directory.starts_with(r"\\?\") || directory.starts_with(r"\\.\") {
        return directory.to_string();
    }

    let path = directory.replace('\\', "/");
    let unc = path.starts_with("//");
    let mut result = String::with_capacity(path.len());
    for ch in path.chars() {
        if ch != '/' || !result.ends_with('/') || (unc && result.len() == 1) {
            result.push(ch);
        }
    }
    result
}

fn insert_quoted(value: &str, candidates: &mut BTreeSet<String>) {
    match shlex::try_quote(value) {
        Ok(quoted) => {
            candidates.insert(quoted.into_owned());
        }
        Err(error) => eprintln!("rash: cannot quote completion: {error}"),
    }
}

fn pairs(candidates: BTreeSet<String>) -> Vec<Pair> {
    candidates
        .into_iter()
        .map(|candidate| Pair {
            display: candidate.clone(),
            replacement: candidate,
        })
        .collect()
}

fn starts_with(value: &str, prefix: &str, insensitive: bool) -> bool {
    if insensitive {
        value.to_lowercase().starts_with(&prefix.to_lowercase())
    } else {
        value.starts_with(prefix)
    }
}

fn word_start(input: &str) -> usize {
    let mut start = 0;
    let mut quote = None;
    let mut chars = input.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if ch == '\\' && quote != Some('\'') {
            let escapes = if cfg!(windows) {
                quote == Some('"') && chars.peek().is_some_and(|(_, next)| *next == '"')
            } else {
                true
            };
            if escapes {
                chars.next();
                continue;
            }
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            }
        } else if ch == '\'' || ch == '"' {
            quote = Some(ch);
        } else if ch.is_whitespace() || matches!(ch, '|' | '&' | '<' | '>' | ';') {
            start = index + ch.len_utf8();
        }
    }
    start
}

fn decode_word(raw: &str) -> String {
    let mut output = String::new();
    let mut quote = None;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && quote != Some('\'') {
            let escape = if cfg!(windows) {
                quote == Some('"') && chars.peek() == Some(&'"')
            } else if quote == Some('"') {
                matches!(chars.peek(), Some('"' | '\\' | '$' | '`'))
            } else {
                true
            };
            if escape {
                if let Some(next) = chars.next() {
                    output.push(next);
                } else {
                    output.push(ch);
                }
                continue;
            }
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            } else {
                output.push(ch);
            }
        } else if ch == '\'' || ch == '"' {
            quote = Some(ch);
        } else {
            output.push(ch);
        }
    }
    output
}

fn environment_prefix(raw: &str) -> Option<(usize, &str)> {
    let mut quote = None;
    let mut index = None;
    let mut chars = raw.char_indices().peekable();
    while let Some((offset, ch)) = chars.next() {
        if ch == '\\' && quote != Some('\'') {
            let escapes = if cfg!(windows) {
                quote == Some('"') && chars.peek().is_some_and(|(_, next)| *next == '"')
            } else {
                true
            };
            if escapes {
                chars.next();
                continue;
            }
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            } else if ch == '$' && active != '\'' {
                index = Some(offset);
            }
        } else if ch == '\'' || ch == '"' {
            quote = Some(ch);
        } else if ch == '$' {
            index = Some(offset);
        }
    }
    let index = index?;
    let prefix = &raw[index + 1..];
    if prefix.chars().all(|ch| ch.is_alphanumeric() || ch == '_') {
        Some((index, prefix))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
            let path = env::temp_dir().join(format!(
                "rash-completion-test-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn state(&self) -> CompletionState {
            CompletionState {
                cwd: self.0.clone(),
                aliases: vec!["shortcut".into()],
                applets: vec!["ls".into()],
                env_names: vec!["RASH_TEST_VARIABLE".into()],
                ..CompletionState::default()
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn replacements(state: &CompletionState, line: &str) -> (usize, Vec<String>) {
        let (start, candidates) = state.complete(line, line.len());
        (
            start,
            candidates
                .into_iter()
                .map(|pair| pair.replacement)
                .collect(),
        )
    }

    #[test]
    fn completes_commands_aliases_and_applets() {
        let fixture = Fixture::new();
        let state = fixture.state();
        assert!(replacements(&state, "@his").1.contains(&"@history".into()));
        assert!(replacements(&state, "@stat").1.contains(&"@status".into()));
        assert!(replacements(&state, "@wat").1.contains(&"@watch".into()));
        assert!(!replacements(&state, "@print").1.contains(&"@print".into()));
        assert!(!replacements(&state, "@print")
            .1
            .contains(&"@println".into()));
        assert!(replacements(&state, "shor").1.contains(&"shortcut".into()));
        assert!(replacements(&state, "l").1.contains(&"ls".into()));
        let line = "echo x | @his";
        let (start, candidates) = replacements(&state, line);
        assert_eq!(&line[start..], "@his");
        assert!(candidates.contains(&"@history".into()));
        assert!(!replacements(&state, "his").1.contains(&"@history".into()));
    }

    #[test]
    fn completes_environment_names_without_replacing_the_rest_of_the_word() {
        let fixture = Fixture::new();
        let state = fixture.state();
        let line = "print prefix$RASH_TEST_";
        let (start, candidates) = replacements(&state, line);
        assert_eq!(&line[start..], "$RASH_TEST_");
        assert_eq!(candidates, ["$RASH_TEST_VARIABLE"]);
        assert!(!replacements(&state, "print '$RASH_TEST_")
            .1
            .contains(&"$RASH_TEST_VARIABLE".into()));
    }

    #[test]
    fn completes_and_quotes_files_and_directories() {
        let fixture = Fixture::new();
        let state = fixture.state();
        let folder = fixture.0.join("folder space");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("map file.lua"), "os.exit(0)").unwrap();

        let line = "run \"folder space";
        let (start, candidates) = replacements(&state, line);
        assert_eq!(start, 4);
        assert_eq!(candidates.len(), 1);
        let selected = format!("{}{}", &line[..start], candidates[0]);
        assert_eq!(shlex::split(&selected).unwrap(), ["run", "folder space/"]);

        let line = format!("run \"folder space{}map", std::path::MAIN_SEPARATOR);
        let (start, candidates) = replacements(&state, &line);
        assert_eq!(candidates.len(), 1);
        let selected = format!("{}{}", &line[..start], candidates[0]);
        assert_eq!(
            shlex::split(&selected).unwrap(),
            ["run", "folder space/map file.lua"]
        );
    }

    #[test]
    fn completes_lua_directory_commands_without_changing_path_completion() {
        let fixture = Fixture::new();
        let mut state = fixture.state();
        let lua_dir = fixture.0.join("script folder");
        fs::create_dir(&lua_dir).unwrap();
        fs::write(lua_dir.join("map file.lua"), "").unwrap();
        fs::write(lua_dir.join("map.extra.LuA"), "").unwrap();
        fs::write(lua_dir.join("map-data.txt"), "").unwrap();
        fs::create_dir(lua_dir.join("map-directory.lua")).unwrap();
        fs::write(lua_dir.join(".hidden.lua"), "").unwrap();
        fs::write(lua_dir.join("@map.lua"), "").unwrap();
        state.lua_dir = Some(lua_dir);

        let (_, candidates) = replacements(&state, "map");
        assert_eq!(candidates.len(), 2);
        assert!(candidates.contains(&"map.extra.LuA".into()));
        assert!(candidates
            .iter()
            .any(|candidate| shlex::split(candidate).unwrap() == ["map file.lua"]));
        let (start, candidates) = replacements(&state, "@pwd | 'map f");
        assert_eq!(candidates.len(), 1);
        let selected = format!("{}{}", &"@pwd | 'map f"[..start], candidates[0]);
        assert_eq!(
            shlex::split(&selected).unwrap(),
            ["@pwd", "|", "map file.lua"]
        );
        assert!(replacements(&state, "@run map").1.is_empty());
        assert!(replacements(&state, "command map").1.is_empty());
        assert!(replacements(&state, "./map").1.is_empty());
        assert!(replacements(&state, "@map").1.is_empty());
        assert!(replacements(&state, ".hid")
            .1
            .contains(&".hidden.lua".into()));

        fs::write(fixture.0.join("map.extra.LuA"), "").unwrap();
        assert_eq!(replacements(&state, "map.extra").1, vec!["map.extra.LuA"]);
        state.lua_dir = Some(fixture.0.join("missing"));
        assert_eq!(replacements(&state, "map").1, vec!["map.extra.LuA"]);
    }

    #[test]
    fn lua_directory_completions_precede_path_and_are_deduplicated() {
        let fixture = Fixture::new();
        let mut state = fixture.state();
        let lua_dir = fixture.0.join("scripts");
        let bin = fixture.0.join("bin");
        fs::create_dir(&lua_dir).unwrap();
        fs::create_dir(&bin).unwrap();
        for name in ["rank-dup.lua", "rank-y.lua", "rank-z.lua"] {
            fs::write(lua_dir.join(name), "").unwrap();
        }
        fs::write(fixture.0.join("rank-dup.lua"), "").unwrap();
        let executable = bin.join(if cfg!(windows) {
            "rank-a.exe"
        } else {
            "rank-a"
        });
        fs::write(&executable, "").unwrap();
        fs::write(bin.join("rank-dup.lua"), "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for path in [&executable, &bin.join("rank-dup.lua")] {
                fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        #[cfg(windows)]
        {
            state.extensions = vec!["exe".into(), "lua".into()];
        }
        state.lua_dir = Some(lua_dir);
        state.path = Some(env::join_paths([&bin]).unwrap());
        let candidates = replacements(&state, "rank-").1;
        assert_eq!(
            &candidates[..3],
            ["rank-dup.lua", "rank-y.lua", "rank-z.lua"]
        );
        assert!(candidates.iter().position(|name| name == "rank-a").unwrap() >= 3);
        assert_eq!(
            candidates
                .iter()
                .filter(|name| *name == "rank-dup.lua")
                .count(),
            1
        );
        assert_eq!(replacements(&state, "@pwd | rank-").1, candidates);

        state.lua_dir = None;
        let candidates = replacements(&state, "rank-").1;
        assert_eq!(candidates[0], "rank-a");
    }

    #[cfg(windows)]
    #[test]
    fn normalizes_windows_separators_and_keeps_unc_and_device_roots() {
        assert_eq!(completion_directory(r"folder\\\\nested\"), "folder/nested/");
        assert_eq!(
            completion_directory(r"C:\Users\\someone\"),
            "C:/Users/someone/"
        );
        assert_eq!(
            completion_directory(r"\\server\share\\folder\"),
            "//server/share/folder/"
        );
        assert_eq!(completion_directory(r"\\?\C:\long\"), r"\\?\C:\long\");
    }

    #[cfg(windows)]
    #[test]
    fn completes_existing_backslash_paths_with_forward_slashes() {
        let fixture = Fixture::new();
        let state = fixture.state();
        let folder = fixture.0.join("folder");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("map file.lua"), "os.exit(0)").unwrap();

        for line in [r"run folder\ma", r"run folder\\\\ma", "run folder/ma"] {
            let (start, candidates) = replacements(&state, line);
            assert_eq!(candidates.len(), 1);
            let selected = format!("{}{}", &line[..start], candidates[0]);
            assert_eq!(
                shlex::split(&selected).unwrap(),
                ["run", "folder/map file.lua"]
            );
            assert!(!candidates[0].contains('\\'));
        }
    }

    #[test]
    fn completes_path_executables_without_suggesting_non_executables() {
        let fixture = Fixture::new();
        let mut state = fixture.state();
        let bin = fixture.0.join("bin");
        fs::create_dir(&bin).unwrap();
        let executable = bin.join(if cfg!(windows) {
            "unique-tool.exe"
        } else {
            "unique-tool"
        });
        fs::write(&executable, "").unwrap();
        fs::write(bin.join("unique-file.txt"), "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        }
        state.path = Some(env::join_paths([&bin]).unwrap());
        #[cfg(windows)]
        {
            state.extensions = vec!["exe".into()];
        }
        let (_, candidates) = replacements(&state, "unique-");
        assert!(candidates.contains(&"unique-tool".into()));
        assert!(!candidates.iter().any(|name| name.contains("unique-file")));
    }
}
