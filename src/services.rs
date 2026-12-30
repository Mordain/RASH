use num_bigint::BigInt;
use num_traits::{FromPrimitive, Signed, ToPrimitive, Zero};
use rand::{rngs::StdRng, Rng, SeedableRng};
use regex::Regex;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub(crate) enum Value {
    Null,
    Bool(bool),
    Number(f64),
    BigInteger(Rc<BigInt>),
    String(String),
    Array(Rc<Vec<Value>>),
    Object(Rc<HashMap<String, Value>>),
}

impl Value {
    pub(crate) fn display(&self) -> String {
        match self {
            Value::Null => "NULL".to_string(),
            Value::Bool(v) => if *v { "True" } else { "False" }.to_string(),
            Value::Number(v) => {
                if v.fract() == 0.0 && v.is_finite() {
                    format!("{:.0}", v)
                } else {
                    v.to_string()
                }
            }
            Value::BigInteger(v) => v.to_string(),
            Value::String(v) => v.clone(),
            Value::Array(v) => format!(
                "[{}]",
                v.iter().map(Value::display).collect::<Vec<_>>().join(", ")
            ),
            Value::Object(v) => {
                let mut items = v
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v.display()))
                    .collect::<Vec<_>>();
                items.sort();
                format!("{{{}}}", items.join(", "))
            }
        }
    }

    pub(crate) fn truthy(&self) -> bool {
        match self {
            Value::Bool(v) => *v,
            Value::Null => false,
            Value::Number(v) => *v != 0.0,
            Value::BigInteger(v) => !v.is_zero(),
            Value::String(v) => !v.is_empty(),
            Value::Array(v) => !v.is_empty(),
            Value::Object(v) => !v.is_empty(),
        }
    }

    pub(crate) fn number(&self) -> f64 {
        match self {
            Value::Number(v) => *v,
            Value::BigInteger(v) => v.to_f64().unwrap_or_else(|| {
                if v.is_negative() {
                    f64::NEG_INFINITY
                } else {
                    f64::INFINITY
                }
            }),
            Value::String(v) => v.parse::<f64>().unwrap_or(0.0),
            Value::Bool(true) => 1.0,
            Value::Bool(false) => 0.0,
            _ => 0.0,
        }
    }

    pub(crate) fn float_number(&self) -> Result<f64, String> {
        let value = numeric_value(self)?;
        let result = value.number();
        if result.is_finite() {
            Ok(result)
        } else if matches!(value, Value::BigInteger(_)) {
            Err("integer is too large for floating-point arithmetic".into())
        } else {
            Err("number is out of range".into())
        }
    }
}

pub(crate) const MAX_EXACT_INTEGER: f64 = 9_007_199_254_740_991.0;
pub(crate) const MAX_CACHED_REGEXES: usize = 16;

pub(crate) fn number(value: f64) -> Value {
    Value::Number(value)
}

pub(crate) fn integer(value: BigInt) -> Value {
    if let Some(small) = value.to_i64() {
        if (small as f64).abs() <= MAX_EXACT_INTEGER {
            return number(small as f64);
        }
    }
    Value::BigInteger(Rc::new(value))
}

pub(crate) fn numeric_value(value: &Value) -> Result<Value, String> {
    match value {
        Value::Number(value) if value.is_finite() => Ok(number(*value)),
        Value::BigInteger(_) => Ok(value.clone()),
        Value::Bool(value) => Ok(number(if *value { 1.0 } else { 0.0 })),
        Value::String(text) => {
            if let Ok(value) = text.parse::<BigInt>() {
                Ok(integer(value))
            } else {
                let value = text
                    .parse::<f64>()
                    .map_err(|_| format!("not a number: {text}"))?;
                if value.is_finite() {
                    Ok(number(value))
                } else {
                    Err("number is out of range".into())
                }
            }
        }
        _ => Err("expected a number".into()),
    }
}

pub(crate) fn integral_value(value: &Value) -> Result<BigInt, String> {
    match numeric_value(value)? {
        Value::BigInteger(value) => Ok(value.as_ref().clone()),
        Value::Number(value) if value.fract() == 0.0 => {
            BigInt::from_f64(value).ok_or_else(|| "integer is out of range".into())
        }
        _ => Err("expected an integer".into()),
    }
}

pub(crate) fn sleep_duration(value: &Value) -> Result<Duration, String> {
    let seconds = value.float_number()?.max(0.0);
    Duration::try_from_secs_f64(seconds).map_err(|error| format!("invalid sleep duration: {error}"))
}

pub(crate) fn array(values: Vec<Value>) -> Value {
    Value::Array(Rc::new(values))
}

pub(crate) fn object(values: HashMap<String, Value>) -> Value {
    Value::Object(Rc::new(values))
}

pub(crate) struct Services {
    rng: StdRng,
    children: HashMap<u32, Child>,
    regex_cache: VecDeque<Regex>,
    interrupt: Option<Arc<AtomicBool>>,
}

impl Services {
    pub(crate) fn new(interrupt: Option<Arc<AtomicBool>>) -> Self {
        Self {
            rng: StdRng::from_entropy(),
            children: HashMap::new(),
            regex_cache: VecDeque::new(),
            interrupt,
        }
    }

    pub(crate) fn interrupted(&self) -> bool {
        self.interrupt
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    pub(crate) fn sleep(&self, duration: Duration) -> Result<(), String> {
        if self.interrupt.is_none() {
            thread::sleep(duration);
            return Ok(());
        }
        let start = Instant::now();
        loop {
            if self.interrupted() {
                return Err("interrupted".into());
            }
            let remaining = duration.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Ok(());
            }
            thread::sleep(remaining.min(Duration::from_millis(25)));
        }
    }

    pub(crate) fn call(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        match name {
            "MATCH" => {
                let pattern = args.first().map(Value::display).unwrap_or_default();
                let text = args.get(1).map(Value::display).unwrap_or_default();
                let regex = match self
                    .regex_cache
                    .iter()
                    .position(|regex| regex.as_str() == pattern)
                {
                    Some(index) => self.regex_cache.remove(index).expect("valid cache index"),
                    None => Regex::new(&pattern)
                        .map_err(|error| format!("invalid regular expression: {error}"))?,
                };
                let matched = regex.is_match(&text);
                if self.regex_cache.len() == MAX_CACHED_REGEXES {
                    self.regex_cache.pop_front();
                }
                self.regex_cache.push_back(regex);
                Ok(Value::Bool(matched))
            }
            "SLEEP" => {
                let duration = sleep_duration(args.first().ok_or("SLEEP requires seconds")?)?;
                self.sleep(duration)?;
                Ok(Value::Null)
            }
            "SPAWN" => {
                let command = args
                    .first()
                    .map(Value::display)
                    .ok_or("SPAWN requires a command")?;
                let mut child = Command::new(&command);
                child.args(args[1..].iter().map(Value::display));
                child
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let child = child
                    .spawn()
                    .map_err(|e| format!("cannot spawn {command}: {e}"))?;
                let pid = child.id();
                self.children.insert(pid, child);
                Ok(number(pid as f64))
            }
            "TERMINATE" => {
                let pid = match args {
                    [Value::Number(pid)]
                        if pid.is_finite()
                            && pid.fract() == 0.0
                            && *pid > 0.0
                            && *pid <= u32::MAX as f64 =>
                    {
                        *pid as u32
                    }
                    _ => return Err("TERMINATE requires a child process ID".into()),
                };
                let child = self
                    .children
                    .get_mut(&pid)
                    .ok_or("TERMINATE requires a process started by this interpreter")?;
                if child
                    .try_wait()
                    .map_err(|e| format!("cannot query process {pid}: {e}"))?
                    .is_none()
                {
                    child
                        .kill()
                        .map_err(|e| format!("cannot terminate process {pid}: {e}"))?;
                    child
                        .wait()
                        .map_err(|e| format!("cannot wait for process {pid}: {e}"))?;
                }
                self.children.remove(&pid);
                Ok(Value::Null)
            }
            "WHICH" => {
                let command = args.first().ok_or("WHICH requires a command")?.display();
                Ok(find_executable(&command).map_or(Value::Null, |path| {
                    Value::String(path.to_string_lossy().into_owned())
                }))
            }
            "LISTFILES" => {
                let directory = args
                    .first()
                    .map(Value::display)
                    .unwrap_or_else(|| ".".into());
                let recursive = args.get(1).map(Value::truthy).unwrap_or(false);
                let mut result = Vec::new();
                collect_files(Path::new(&directory), recursive, &mut result)?;
                Ok(array(result.into_iter().map(Value::String).collect()))
            }
            "FILEINFO" => {
                let path = args.first().ok_or("FILEINFO requires a path")?.display();
                let metadata = fs::symlink_metadata(&path)
                    .map_err(|error| format!("cannot inspect {path}: {error}"))?;
                let mut map = HashMap::new();
                map.insert(
                    "name".into(),
                    Value::String(
                        Path::new(&path)
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                    ),
                );
                map.insert("path".into(), Value::String(path.clone()));
                map.insert("size".into(), integer(BigInt::from(metadata.len())));
                map.insert(
                    "attributes".into(),
                    Value::String(file_attributes(Path::new(&path), &metadata).join(",")),
                );
                let modified = metadata.modified().map_err(|error| {
                    format!("cannot read modification time for {path}: {error}")
                })?;
                let local: chrono::DateTime<chrono::Local> = modified.into();
                map.insert("modified".into(), Value::String(local.to_rfc3339()));
                Ok(object(map))
            }
            "SEED_RANDOM" => match args {
                [Value::Number(seed)] if seed.is_finite() && seed.fract() == 0.0 => {
                    self.rng = StdRng::seed_from_u64(*seed as i64 as u64);
                    Ok(Value::Null)
                }
                _ => Err("SEED_RANDOM requires an integer seed".into()),
            },
            "RANDOM" => match args {
                [] => Ok(number(self.rng.gen::<f64>())),
                [min, max] => {
                    let min = integral_value(min).ok().and_then(|value| value.to_i64());
                    let max = integral_value(max).ok().and_then(|value| value.to_i64());
                    match (min, max) {
                        (Some(min), Some(max)) if min <= max => {
                            Ok(integer(BigInt::from(self.rng.gen_range(min..=max))))
                        }
                        _ => {
                            Err("RANDOM requires two integer bounds with minimum <= maximum".into())
                        }
                    }
                }
                _ => Err("RANDOM requires two integer bounds with minimum <= maximum".into()),
            },
            "TIMER" => {
                static START: OnceLock<Instant> = OnceLock::new();
                Ok(number(
                    START.get_or_init(Instant::now).elapsed().as_secs_f64(),
                ))
            }
            "PARSE_OPTIONS" => parse_options(args),
            "ENABLE_ANSI" => enable_ansi().map(Value::Bool),
            _ => Err(format!("unknown shared service: {name}")),
        }
    }
}

fn parse_options(args: &[Value]) -> Result<Value, String> {
    let [Value::Array(arguments), Value::Array(specifications)] = args else {
        return Err("PARSE_OPTIONS requires an argument array and option specifications".into());
    };
    let mut result = HashMap::new();
    let mut names = HashMap::new();
    for specification in specifications.iter() {
        let Value::Array(fields) = specification else {
            return Err("invalid option specification".into());
        };
        let [Value::String(name), Value::String(short), Value::String(long), Value::String(kind), default, ..] =
            fields.as_slice()
        else {
            return Err("invalid option specification".into());
        };
        if !matches!(kind.as_str(), "int" | "str" | "flag") {
            return Err(format!("unsupported option type: {kind}"));
        }
        if result.insert(name.clone(), default.clone()).is_some() {
            return Err(format!("duplicate option name: {name}"));
        }
        for spelling in [short, long] {
            if !spelling.starts_with('-') || names.insert(spelling.clone(), (name, kind)).is_some()
            {
                return Err(format!("invalid or duplicate option: {spelling}"));
            }
        }
    }
    let mut index = 0;
    while index < arguments.len() {
        let Value::String(argument) = &arguments[index] else {
            return Err("option arguments must be strings".into());
        };
        let (spelling, inline_value) = argument
            .split_once('=')
            .map_or((argument.as_str(), None), |(key, value)| (key, Some(value)));
        let (name, kind) = names
            .get(spelling)
            .ok_or_else(|| format!("unknown option: {spelling}"))?;
        let value = if kind.as_str() == "flag" {
            if inline_value.is_some() {
                return Err(format!("{spelling} does not accept a value"));
            }
            Value::Bool(true)
        } else {
            let text = if let Some(value) = inline_value {
                value
            } else {
                index += 1;
                match arguments.get(index) {
                    Some(Value::String(value)) => value,
                    _ => return Err(format!("{spelling} requires a value")),
                }
            };
            if kind.as_str() == "int" {
                let value = text
                    .parse::<i64>()
                    .map_err(|_| format!("{spelling} requires an integer"))?;
                integer(BigInt::from(value))
            } else {
                Value::String(text.to_string())
            }
        };
        result.insert((*name).clone(), value);
        index += 1;
    }
    Ok(object(result))
}

#[cfg(unix)]
pub(crate) fn terminal_size() -> io::Result<Option<(u16, u16)>> {
    use std::os::fd::AsRawFd;

    let stdout = io::stdout();
    if !stdout.is_terminal() {
        return Ok(None);
    }
    let mut size = std::mem::MaybeUninit::<libc::winsize>::zeroed();
    // TIOCGWINSZ writes a winsize to the supplied pointer.
    if unsafe { libc::ioctl(stdout.as_raw_fd(), libc::TIOCGWINSZ, size.as_mut_ptr()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let size = unsafe { size.assume_init() };
    Ok((size.ws_col > 0 && size.ws_row > 0).then_some((size.ws_col, size.ws_row)))
}

#[cfg(windows)]
pub(crate) fn terminal_size() -> io::Result<Option<(u16, u16)>> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Console::{
        GetConsoleScreenBufferInfo, CONSOLE_SCREEN_BUFFER_INFO,
    };

    let stdout = io::stdout();
    if !stdout.is_terminal() {
        return Ok(None);
    }
    let mut info = std::mem::MaybeUninit::<CONSOLE_SCREEN_BUFFER_INFO>::uninit();
    // The standard output handle remains owned by the process.
    if unsafe { GetConsoleScreenBufferInfo(stdout.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let info = unsafe { info.assume_init() };
    let width = i32::from(info.srWindow.Right) - i32::from(info.srWindow.Left) + 1;
    let height = i32::from(info.srWindow.Bottom) - i32::from(info.srWindow.Top) + 1;
    match (u16::try_from(width), u16::try_from(height)) {
        (Ok(width), Ok(height)) if width > 0 && height > 0 => Ok(Some((width, height))),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid console window dimensions",
        )),
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn terminal_size() -> io::Result<Option<(u16, u16)>> {
    Ok(None)
}

#[cfg(windows)]
fn enable_ansi() -> Result<bool, String> {
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        STD_OUTPUT_HANDLE,
    };

    if !io::stdout().is_terminal() {
        return Ok(false);
    }
    // The console handle remains owned by the process.
    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        if GetConsoleMode(handle, &mut mode) == 0
            || SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) == 0
        {
            return Err(format!(
                "cannot enable ANSI output: {}",
                io::Error::last_os_error()
            ));
        }
    }
    Ok(true)
}

#[cfg(not(windows))]
fn enable_ansi() -> Result<bool, String> {
    Ok(io::stdout().is_terminal())
}

pub(crate) fn collect_files(
    directory: &Path,
    recursive: bool,
    result: &mut Vec<String>,
) -> Result<(), String> {
    let entries = fs::read_dir(directory)
        .map_err(|error| format!("cannot read {}: {error}", directory.display()))?;
    for entry in entries {
        let entry = entry
            .map_err(|error| format!("cannot read entry in {}: {error}", directory.display()))?;
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|error| format!("cannot inspect {}: {error}", path.display()))?;
        if kind.is_file() {
            result.push(path.to_string_lossy().into_owned());
        } else if kind.is_symlink() {
            let metadata = fs::metadata(&path)
                .map_err(|error| format!("cannot inspect {}: {error}", path.display()))?;
            if metadata.is_file() {
                result.push(path.to_string_lossy().into_owned());
            }
        } else if recursive && kind.is_dir() {
            collect_files(&path, true, result)?;
        }
    }
    Ok(())
}

fn file_attributes(path: &Path, metadata: &fs::Metadata) -> Vec<&'static str> {
    let mut attributes = Vec::new();
    #[cfg(windows)]
    let hidden = {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x2 != 0
    };
    #[cfg(not(windows))]
    let hidden = path
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with('.'));
    if hidden {
        attributes.push("hidden");
    }
    if metadata.permissions().readonly() {
        attributes.push("read-only");
    }
    if is_executable(path, metadata) {
        attributes.push("executable");
    }
    if metadata.file_type().is_symlink() {
        attributes.push("symlink");
    }
    if metadata.is_dir() {
        attributes.push("directory");
    }
    if attributes.is_empty() {
        attributes.push("normal");
    }
    attributes
}

#[cfg(unix)]
fn is_executable(_path: &Path, metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
}

#[cfg(windows)]
fn is_executable(path: &Path, metadata: &fs::Metadata) -> bool {
    metadata.is_file()
        && path.extension().is_some_and(|extension| {
            let extension = format!(".{}", extension.to_string_lossy()).to_ascii_uppercase();
            std::env::var("PATHEXT")
                .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
                .split(';')
                .any(|candidate| candidate.eq_ignore_ascii_case(&extension))
        })
}

#[cfg(not(any(unix, windows)))]
fn is_executable(_path: &Path, metadata: &fs::Metadata) -> bool {
    metadata.is_file()
}

pub(crate) fn find_executable(command: &str) -> Option<PathBuf> {
    if command.is_empty() {
        return None;
    }
    let path = Path::new(command);
    let directories: Vec<PathBuf> = if path.components().count() > 1 || path.is_absolute() {
        vec![PathBuf::new()]
    } else {
        std::env::var_os("PATH")
            .map(|paths| std::env::split_paths(&paths).collect())
            .unwrap_or_default()
    };
    #[cfg(windows)]
    let extensions: Vec<String> = if path.extension().is_some() {
        vec![String::new()]
    } else {
        std::iter::once(String::new())
            .chain(
                std::env::var("PATHEXT")
                    .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
                    .split(';')
                    .map(str::to_string)
                    .collect::<Vec<_>>(),
            )
            .collect()
    };
    #[cfg(not(windows))]
    let extensions = [String::new()];
    for directory in directories {
        for extension in &extensions {
            let candidate = directory.join(format!("{command}{extension}"));
            if let Ok(metadata) = fs::metadata(&candidate) {
                if is_executable(&candidate, &metadata) {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{Services, Value, MAX_CACHED_REGEXES};

    #[test]
    fn regex_cache_is_bounded_and_evicts_least_recently_used() {
        let mut services = Services::new(None);
        for index in 0..MAX_CACHED_REGEXES {
            let pattern = format!("pattern{index}");
            let result = services.call(
                "MATCH",
                &[Value::String(pattern.clone()), Value::String(pattern)],
            );
            assert!(matches!(result, Ok(Value::Bool(true))));
        }
        services
            .call(
                "MATCH",
                &[
                    Value::String("pattern0".into()),
                    Value::String("pattern0".into()),
                ],
            )
            .unwrap();
        services
            .call(
                "MATCH",
                &[Value::String("new".into()), Value::String("new".into())],
            )
            .unwrap();
        assert_eq!(services.regex_cache.len(), MAX_CACHED_REGEXES);
        assert!(services
            .regex_cache
            .iter()
            .any(|regex| regex.as_str() == "pattern0"));
        assert!(!services
            .regex_cache
            .iter()
            .any(|regex| regex.as_str() == "pattern1"));
        assert!(services
            .call(
                "MATCH",
                &[Value::String("[".into()), Value::String("text".into())]
            )
            .is_err());
        assert_eq!(services.regex_cache.len(), MAX_CACHED_REGEXES);
    }

    #[test]
    fn random_state_is_independent_between_interpreters() {
        let mut first = Services::new(None);
        let mut second = Services::new(None);
        for services in [&mut first, &mut second] {
            services
                .call("SEED_RANDOM", &[Value::Number(42.0)])
                .unwrap();
        }
        let bounds = [Value::Number(-10.0), Value::Number(10.0)];
        let first_draw = first.call("RANDOM", &bounds).unwrap().number();
        let second_draw = first.call("RANDOM", &bounds).unwrap().number();
        assert_eq!(second.call("RANDOM", &bounds).unwrap().number(), first_draw);
        assert_eq!(
            second.call("RANDOM", &bounds).unwrap().number(),
            second_draw
        );
    }

    #[test]
    fn child_ownership_is_independent_between_interpreters() {
        let mut owner = Services::new(None);
        let mut other = Services::new(None);
        let executable = std::env::current_exe().unwrap();
        let pid = owner
            .call(
                "SPAWN",
                &[
                    Value::String(executable.to_string_lossy().into_owned()),
                    Value::String("--exact".into()),
                    Value::String("lua::tests::lua_exec_child_helper".into()),
                ],
            )
            .unwrap();
        let rejected = other.call("TERMINATE", std::slice::from_ref(&pid));
        let cleanup = owner.call("TERMINATE", &[pid]);
        assert!(cleanup.is_ok(), "{cleanup:?}");
        assert!(matches!(rejected, Err(error) if error.contains("started by this interpreter")));
    }
}
