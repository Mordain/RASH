use crate::services::{Services, Value as ServiceValue};
use mlua::{
    Error, Function, HookTriggers, Lua, LuaSerdeExt, MetaMethod, MultiValue, UserData,
    UserDataMethods, Value, Variadic, VmState,
};
use num_bigint::BigInt;
use num_integer::Integer;
use num_traits::{ToPrimitive, Zero};
use rustyline::{error::ReadlineError, DefaultEditor};
use std::cell::{Cell, RefCell};
use std::fmt;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Clone)]
struct LuaBigInt(BigInt);

fn bigint(value: Value) -> mlua::Result<BigInt> {
    match value {
        Value::Integer(value) => Ok(BigInt::from(value)),
        Value::String(value) => value
            .to_str()?
            .parse()
            .map_err(|_| Error::RuntimeError("invalid integer".into())),
        Value::UserData(value) => Ok(value.borrow::<LuaBigInt>()?.0.clone()),
        _ => Err(Error::RuntimeError(
            "expected an integer, integer string, or bigint".into(),
        )),
    }
}

impl UserData for LuaBigInt {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::ToString, |_, value, ()| Ok(value.0.to_string()));
        methods.add_meta_method(MetaMethod::Unm, |_, value, ()| Ok(LuaBigInt(-&value.0)));
        methods.add_meta_function(MetaMethod::Add, |_, (left, right): (Value, Value)| {
            Ok(LuaBigInt(bigint(left)? + bigint(right)?))
        });
        methods.add_meta_function(MetaMethod::Sub, |_, (left, right): (Value, Value)| {
            Ok(LuaBigInt(bigint(left)? - bigint(right)?))
        });
        methods.add_meta_function(MetaMethod::Mul, |_, (left, right): (Value, Value)| {
            Ok(LuaBigInt(bigint(left)? * bigint(right)?))
        });
        methods.add_meta_function(MetaMethod::IDiv, |_, (left, right): (Value, Value)| {
            let divisor = bigint(right)?;
            if divisor.is_zero() {
                return Err(Error::RuntimeError("division by zero".into()));
            }
            Ok(LuaBigInt(bigint(left)?.div_floor(&divisor)))
        });
        methods.add_meta_function(MetaMethod::Mod, |_, (left, right): (Value, Value)| {
            let divisor = bigint(right)?;
            if divisor.is_zero() {
                return Err(Error::RuntimeError("division by zero".into()));
            }
            Ok(LuaBigInt(bigint(left)?.mod_floor(&divisor)))
        });
        methods.add_meta_function(MetaMethod::Eq, |_, (left, right): (Value, Value)| {
            Ok(bigint(left)? == bigint(right)?)
        });
        methods.add_meta_function(MetaMethod::Lt, |_, (left, right): (Value, Value)| {
            Ok(bigint(left)? < bigint(right)?)
        });
        methods.add_meta_function(MetaMethod::Le, |_, (left, right): (Value, Value)| {
            Ok(bigint(left)? <= bigint(right)?)
        });
    }
}

fn from_lua(value: Value, allow_arg_zero: bool) -> mlua::Result<ServiceValue> {
    match value {
        Value::Nil => Ok(ServiceValue::Null),
        Value::Boolean(value) => Ok(ServiceValue::Bool(value)),
        Value::Integer(value) if value.unsigned_abs() <= 9_007_199_254_740_991 => {
            Ok(ServiceValue::Number(value as f64))
        }
        Value::Integer(value) => Ok(ServiceValue::BigInteger(Rc::new(BigInt::from(value)))),
        Value::Number(value) => Ok(ServiceValue::Number(value)),
        Value::String(value) => Ok(ServiceValue::String(value.to_str()?.to_owned())),
        Value::Table(value) => {
            let length = value.raw_len();
            for entry in value.clone().pairs::<Value, Value>() {
                let (key, _) = entry?;
                match key {
                    Value::Integer(0) if allow_arg_zero => {}
                    Value::Integer(index) if index > 0 && index as usize <= length => {}
                    _ => return Err(Error::RuntimeError("expected an array table".into())),
                }
            }
            let values = (1..=value.raw_len())
                .map(|index| {
                    let value = value.raw_get(index)?;
                    if matches!(value, Value::Nil) {
                        return Err(Error::RuntimeError(
                            "array tables cannot contain nil".into(),
                        ));
                    }
                    from_lua(value, false)
                })
                .collect::<mlua::Result<Vec<_>>>()?;
            Ok(ServiceValue::Array(Rc::new(values)))
        }
        Value::UserData(value) => Ok(ServiceValue::BigInteger(Rc::new(
            value.borrow::<LuaBigInt>()?.0.clone(),
        ))),
        _ => Err(Error::RuntimeError("unsupported argument type".into())),
    }
}

#[derive(Debug)]
struct ScriptExit(i32);

impl fmt::Display for ScriptExit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "script exited with status {}", self.0)
    }
}

impl std::error::Error for ScriptExit {}

fn into_lua(lua: &Lua, value: ServiceValue) -> mlua::Result<Value> {
    match value {
        ServiceValue::Null => Ok(Value::Nil),
        ServiceValue::Bool(value) => Ok(Value::Boolean(value)),
        ServiceValue::Number(value)
            if value.is_finite()
                && value.fract() == 0.0
                && value.abs() <= 9_007_199_254_740_991.0 =>
        {
            Ok(Value::Integer(value as i64))
        }
        ServiceValue::Number(value) => Ok(Value::Number(value)),
        ServiceValue::BigInteger(value) => match value.to_i64() {
            Some(value) => Ok(Value::Integer(value)),
            None => Ok(Value::UserData(
                lua.create_userdata(LuaBigInt(value.as_ref().clone()))?,
            )),
        },
        ServiceValue::String(value) => Ok(Value::String(lua.create_string(&value)?)),
        ServiceValue::Array(values) => {
            let table = lua.create_table_with_capacity(values.len(), 0)?;
            for (index, value) in values.iter().enumerate() {
                table.raw_set(index + 1, into_lua(lua, value.clone())?)?;
            }
            Ok(Value::Table(table))
        }
        ServiceValue::Object(values) => {
            let table = lua.create_table_with_capacity(0, values.len())?;
            for (key, value) in values.iter() {
                table.raw_set(key.as_str(), into_lua(lua, value.clone())?)?;
            }
            Ok(Value::Table(table))
        }
    }
}

fn json_to_lua(lua: &Lua, value: serde_json::Value) -> mlua::Result<Value> {
    match value {
        serde_json::Value::Null => Ok(lua.null()),
        serde_json::Value::Bool(value) => Ok(Value::Boolean(value)),
        serde_json::Value::Number(value) => {
            if let Some(value) = value.as_i64() {
                Ok(Value::Integer(value))
            } else {
                let text = value.to_string();
                if !text.contains(['.', 'e', 'E']) {
                    let value = text.parse::<BigInt>().map_err(Error::external)?;
                    Ok(Value::UserData(lua.create_userdata(LuaBigInt(value))?))
                } else {
                    let value = value
                        .as_f64()
                        .filter(|value| value.is_finite())
                        .ok_or_else(|| {
                            Error::RuntimeError(
                                "JSON number is outside Lua's floating-point range".into(),
                            )
                        })?;
                    Ok(Value::Number(value))
                }
            }
        }
        serde_json::Value::String(value) => Ok(Value::String(lua.create_string(&value)?)),
        serde_json::Value::Array(values) => {
            let table = lua.create_table_with_capacity(values.len(), 0)?;
            table.set_metatable(Some(lua.array_metatable()))?;
            for (index, value) in values.into_iter().enumerate() {
                table.raw_set(index + 1, json_to_lua(lua, value)?)?;
            }
            Ok(Value::Table(table))
        }
        serde_json::Value::Object(values) => {
            let table = lua.create_table_with_capacity(0, values.len())?;
            for (key, value) in values {
                table.raw_set(key, json_to_lua(lua, value)?)?;
            }
            Ok(Value::Table(table))
        }
    }
}

fn read_dir(lua: &Lua, directory: String) -> mlua::Result<(String, mlua::Table)> {
    let fail = |error: io::Error| Error::RuntimeError(format!("cannot read {directory}: {error}"));
    let path = std::path::absolute(&directory).map_err(fail)?;
    let entries = lua.create_table()?;
    for entry in std::fs::read_dir(&path).map_err(fail)? {
        let entry = entry.map_err(fail)?;
        let link = entry.file_type().map_err(fail)?.is_symlink();
        // Entries that cannot be inspected (locked or broken links) stay listed.
        let metadata = if link {
            std::fs::metadata(entry.path())
        } else {
            entry.metadata()
        }
        .ok();
        let item = lua.create_table()?;
        item.set("name", entry.file_name().to_string_lossy().as_ref())?;
        item.set("dir", metadata.as_ref().is_some_and(|data| data.is_dir()))?;
        item.set("link", link)?;
        let mtime = metadata
            .as_ref()
            .and_then(|data| data.modified().ok())
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0.0, |age| age.as_secs_f64());
        item.set("mtime", mtime)?;
        item.set("size", metadata.map_or(0, |data| data.len()))?;
        entries.push(item)?;
    }
    Ok((path.to_string_lossy().into_owned(), entries))
}

fn source_text(source: &str) -> &str {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    if source.starts_with("#!") {
        source.find('\n').map_or("", |index| &source[index..])
    } else {
        source
    }
}

pub fn read_script(path: &Path) -> Result<String, String> {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bas"))
    {
        return Err(format!(
            "rash: BASIC scripts are no longer supported: {}",
            path.display()
        ));
    }
    std::fs::read_to_string(path)
        .map_err(|error| format!("rash: cannot read {}: {error}", path.display()))
}

pub fn check(source: &str, name: &str) -> mlua::Result<()> {
    Lua::new()
        .load(source_text(source))
        .set_name(format!("@{name}"))
        .into_function()
        .map(|_| ())
}

pub fn execute(
    source: &str,
    name: &str,
    args: &[String],
    shell_command: &mut dyn FnMut(&str) -> i32,
    interrupt: Option<Arc<AtomicBool>>,
) -> i32 {
    with_runtime(name, args, shell_command, interrupt, |lua, _, _| {
        lua.load(source_text(source))
            .set_name(format!("@{name}"))
            .exec()
    })
}

pub fn repl(shell_command: &mut dyn FnMut(&str) -> i32, interrupt: Arc<AtomicBool>) -> i32 {
    let mut editor = match DefaultEditor::new() {
        Ok(editor) => editor,
        Err(error) => {
            eprintln!("rash: cannot initialize line editor: {error}");
            return 1;
        }
    };
    with_runtime(
        "<repl>",
        &[],
        shell_command,
        Some(interrupt),
        |lua, exit_status, interrupt| {
            let mut input = String::new();
            loop {
                let prompt = if input.is_empty() { "lua> " } else { "...> " };
                match editor.readline(prompt) {
                    Ok(line) => {
                        if interrupt.is_some_and(|flag| flag.swap(false, Ordering::SeqCst)) {
                            input.clear();
                            eprintln!("Interrupted");
                            continue;
                        }
                        if !input.is_empty() {
                            input.push('\n');
                        }
                        input.push_str(&line);
                    }
                    Err(ReadlineError::Interrupted) => {
                        if let Some(flag) = interrupt {
                            flag.store(false, Ordering::SeqCst);
                        }
                        input.clear();
                        continue;
                    }
                    Err(ReadlineError::Eof) => {
                        if !input.is_empty() {
                            compile_repl_input(lua, &input)?;
                        }
                        return Ok(());
                    }
                    Err(error) => {
                        return Err(Error::external(io::Error::other(format!(
                            "rash: cannot read input: {error}"
                        ))));
                    }
                }

                if input.trim().is_empty() {
                    input.clear();
                    continue;
                }
                let compiled = compile_repl_input(lua, &input);
                if compiled.as_ref().is_err_and(incomplete_input) {
                    continue;
                }
                if let Err(error) = editor.add_history_entry(input.as_str()) {
                    eprintln!("rash: cannot add Lua input to history: {error}");
                }
                input.clear();
                let result = compiled.and_then(|function| {
                    let values = function.call::<MultiValue>(())?;
                    if !values.is_empty()
                        && exit_status.get().is_none()
                        && !interrupt.is_some_and(|flag| flag.load(Ordering::SeqCst))
                    {
                        lua.globals().get::<Function>("print")?.call::<()>(values)?;
                    }
                    Ok(())
                });
                if let Some(status) = exit_status.get() {
                    return Err(Error::external(ScriptExit(status)));
                }
                if interrupt.is_some_and(|flag| flag.swap(false, Ordering::SeqCst)) {
                    eprintln!("Interrupted");
                } else if let Err(error) = result {
                    eprintln!("{error}");
                }
            }
        },
    )
}

fn compile_repl_input(lua: &Lua, input: &str) -> mlua::Result<Function> {
    let expression = input.strip_prefix('=').unwrap_or(input);
    let expression = lua
        .load(format!("return {expression}"))
        .set_name("=stdin")
        .into_function();
    let expression_error = match expression {
        Ok(function) => return Ok(function),
        Err(error) if input.starts_with('=') => return Err(error),
        Err(error) => error,
    };
    match lua.load(input).set_name("=stdin").into_function() {
        Err(error) if !incomplete_input(&error) && incomplete_input(&expression_error) => {
            Err(expression_error)
        }
        result => result,
    }
}

fn incomplete_input(error: &Error) -> bool {
    matches!(
        error,
        Error::SyntaxError {
            incomplete_input: true,
            ..
        }
    )
}

fn with_runtime(
    name: &str,
    args: &[String],
    shell_command: &mut dyn FnMut(&str) -> i32,
    interrupt: Option<Arc<AtomicBool>>,
    run: impl FnOnce(&Lua, &Cell<Option<i32>>, Option<&AtomicBool>) -> mlua::Result<()>,
) -> i32 {
    let lua = Lua::new();
    let exit_status = Rc::new(Cell::new(None));
    if let Some(flag) = interrupt.clone() {
        if let Err(error) = lua.set_global_hook(
            HookTriggers::new().every_nth_instruction(1000),
            move |_, _| {
                if flag.load(Ordering::SeqCst) {
                    Err(Error::RuntimeError("interrupted".into()))
                } else {
                    Ok(VmState::Continue)
                }
            },
        ) {
            eprintln!("rash: cannot install Lua interrupt hook: {error}");
            return 1;
        }
    }

    let services = RefCell::new(Services::new(interrupt.clone()));
    let result = lua.scope(|scope| {
        let globals = lua.globals();
        let arguments = lua.create_table_with_capacity(args.len() + 1, 0)?;
        arguments.raw_set(0, name)?;
        for (index, arg) in args.iter().enumerate() {
            arguments.raw_set(index + 1, arg.as_str())?;
        }
        globals.set("arg", arguments)?;

        let exit = Rc::clone(&exit_status);
        let os: mlua::Table = globals.get("os")?;
        os.set(
            "exit",
            lua.create_function(move |lua, code: Option<Value>| -> mlua::Result<()> {
                let code = match code {
                    None | Some(Value::Nil) | Some(Value::Boolean(true)) => 0,
                    Some(Value::Boolean(false)) => 1,
                    Some(Value::Integer(code)) => i32::try_from(code)
                        .map_err(|_| Error::RuntimeError("exit status out of range".into()))?,
                    _ => return Err(Error::RuntimeError("exit status must be an integer".into())),
                };
                exit.set(Some(code));
                lua.set_global_hook(HookTriggers::new().every_nth_instruction(1), move |_, _| {
                    Err(Error::external(ScriptExit(code)))
                })?;
                Err(Error::external(ScriptExit(code)))
            })?,
        )?;

        let rash = lua.create_table()?;
        rash.set("null", lua.null())?;
        if let Ok(executable) = std::env::current_exe() {
            rash.set("executable", executable.to_string_lossy())?;
        }
        rash.set(
            "terminal_size",
            lua.create_function(|_, ()| {
                let size = crate::services::terminal_size().map_err(Error::external)?;
                Ok(match size {
                    Some((width, height)) => (Some(width), Some(height)),
                    None => (None, None),
                })
            })?,
        )?;
        rash.set(
            "read_key",
            lua.create_function(|_, ()| {
                crate::terminal_input::read_key().map_err(Error::external)
            })?,
        )?;
        rash.set(
            "write",
            lua.create_function(|_, text: String| {
                let mut stdout = io::stdout().lock();
                stdout
                    .write_all(text.as_bytes())
                    .and_then(|()| stdout.flush())
                    .map_err(Error::external)
            })?,
        )?;
        rash.set("read_dir", lua.create_function(read_dir)?)?;
        rash.set(
            "run",
            scope.create_function_mut(|_, command: String| Ok(shell_command(&command)))?,
        )?;
        let process_interrupt = interrupt.clone();
        rash.set(
            "exec",
            lua.create_function(move |_, args: Variadic<Value>| {
                let [Value::String(program), Value::Table(arguments)] = args.as_slice() else {
                    return Err(Error::RuntimeError(
                        "rash.exec requires a program and argument array".into(),
                    ));
                };
                let ServiceValue::Array(arguments) =
                    from_lua(Value::Table(arguments.clone()), false)?
                else {
                    unreachable!();
                };
                let arguments = arguments
                    .iter()
                    .map(|value| match value {
                        ServiceValue::String(value) => Ok(value.as_str()),
                        _ => Err(Error::RuntimeError(
                            "rash.exec arguments must be strings".into(),
                        )),
                    })
                    .collect::<mlua::Result<Vec<_>>>()?;
                let mut command = Command::new(program.to_str()?.as_ref());
                command.args(arguments);
                crate::shell::run_foreground(command, process_interrupt.as_deref())
                    .map_err(Error::external)
            })?,
        )?;
        rash.set(
            "bigint",
            lua.create_function(|_, value: Value| Ok(LuaBigInt(bigint(value)?)))?,
        )?;
        rash.set(
            "json_encode",
            lua.create_function(|lua, value: Value| {
                let value: serde_json::Value = lua.from_value(value)?;
                serde_json::to_string(&value).map_err(Error::external)
            })?,
        )?;
        rash.set(
            "json_decode",
            lua.create_function(|lua, text: String| {
                let value: serde_json::Value =
                    serde_json::from_str(&text).map_err(Error::external)?;
                json_to_lua(lua, value)
            })?,
        )?;
        for (name, builtin) in [
            ("match", "MATCH"),
            ("list_files", "LISTFILES"),
            ("file_info", "FILEINFO"),
            ("which", "WHICH"),
            ("spawn", "SPAWN"),
            ("terminate", "TERMINATE"),
            ("seed_random", "SEED_RANDOM"),
            ("random", "RANDOM"),
            ("timer", "TIMER"),
            ("sleep", "SLEEP"),
            ("enable_ansi", "ENABLE_ANSI"),
            ("parse_options", "PARSE_OPTIONS"),
        ] {
            let services = &services;
            rash.set(
                name,
                scope.create_function(move |lua, args: Variadic<Value>| {
                    let args = args
                        .into_iter()
                        .enumerate()
                        .map(|(index, value)| {
                            from_lua(value, builtin == "PARSE_OPTIONS" && index == 0)
                        })
                        .collect::<mlua::Result<Vec<_>>>()?;
                    let value = services
                        .borrow_mut()
                        .call(builtin, &args)
                        .map_err(Error::RuntimeError)?;
                    into_lua(lua, value)
                })?,
            )?;
        }
        rash.set("gfx", crate::gfx::create(&lua, interrupt.clone())?)?;
        globals.set("rash", rash)?;
        run(&lua, &exit_status, interrupt.as_deref())
    });
    if interrupt
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::SeqCst))
    {
        eprintln!("Interrupted");
        return 130;
    }
    match result {
        Ok(()) if exit_status.get().is_some() => {
            eprintln!("rash: Lua script caught os.exit and continued");
            1
        }
        Ok(()) => 0,
        Err(error) => {
            if let Some(exit) = error
                .chain()
                .find_map(|cause| cause.downcast_ref::<ScriptExit>())
            {
                return exit.0;
            }
            eprintln!("{error}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{check, execute};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn lua_arguments_shell_commands_and_helpers_work() {
        let mut commands = Vec::new();
        let mut shell = |command: &str| {
            commands.push(command.to_string());
            7
        };
        let source = r#"
assert(_VERSION == "Lua 5.4")
assert(arg[0] == "example.lua" and arg[1] == "hello world" and arg[2] == "-x")
assert(rash.run("test command") == 7)
for _ = 1, 3 do
    assert(rash.match("^ab+$", "abbb"))
    assert(not rash.match("^ab+$", "ac"))
end
local ok, err = pcall(rash.match, "[", "text")
assert(not ok and tostring(err):find("invalid regular expression", 1, true))
assert(rash.match("^ab+$", "abbb"))
assert(rash.json_decode(rash.json_encode({1, 2}))[2] == 2)
local j = rash.json_decode('{"empty":[],"none":null,"n":42}')
assert(j.n == 42 and j.none == rash.null and rash.json_encode(j.empty) == "[]")
local large = rash.json_decode('9223372036854775808')
assert(tostring(large) == "9223372036854775808")
assert(not pcall(rash.json_encode, large))
"#;
        assert_eq!(
            execute(
                source,
                "example.lua",
                &["hello world".into(), "-x".into()],
                &mut shell,
                None
            ),
            0
        );
        assert_eq!(commands, ["test command"]);
        assert_eq!(
            execute(
                r#"local o = rash.parse_options(arg, {{"flag","-f","--flag","flag",false}})
                   assert(o.flag)"#,
                "options.lua",
                &["-f".into()],
                &mut |_| 0,
                None
            ),
            0
        );
        assert_eq!(
            execute(
                r#"rash.parse_options({bad = "value"}, {})"#,
                "invalid.lua",
                &[],
                &mut |_| 0,
                None
            ),
            1
        );
    }

    #[test]
    fn bigint_preserves_precision_and_reports_invalid_division() {
        assert_eq!(
            execute(
                r#"local a = rash.bigint("9007199254740993000")
                   assert(tostring(a * 2 + 1) == "18014398509481986001")
                   assert(tostring(rash.bigint(-7) // 3) == "-3")"#,
                "bigint.lua",
                &[],
                &mut |_| 0,
                None
            ),
            0
        );
        assert_eq!(
            execute(
                "return rash.bigint(1) // 0",
                "bigint.lua",
                &[],
                &mut |_| 0,
                None
            ),
            1
        );
    }

    #[test]
    fn lua_exit_stops_the_script_without_exiting_the_shell() {
        let mut called = false;
        let mut shell = |_: &str| {
            called = true;
            0
        };
        assert_eq!(
            execute(
                r#"pcall(os.exit, 7); rash.run("must not run")"#,
                "exit.lua",
                &[],
                &mut shell,
                None
            ),
            7
        );
        assert!(!called);
        assert_eq!(
            execute("os.exit(false)", "exit.lua", &[], &mut |_| 0, None),
            1
        );
        assert_eq!(execute("os.exit()", "exit.lua", &[], &mut |_| 0, None), 0);
    }

    #[test]
    fn lua_exec_child_helper() {
        if std::env::args().any(|arg| arg == "lua::tests::lua_exec_child_helper") {
            std::thread::sleep(Duration::from_secs(5));
        }
    }

    #[test]
    fn lua_spawn_and_terminate_keep_child_ownership() {
        let executable = std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let source = r#"
local pid = rash.spawn(arg[1], "--exact", "lua::tests::lua_exec_child_helper")
rash.terminate(pid)
local ok, err = pcall(rash.terminate, pid)
assert(not ok and tostring(err):find("started by this interpreter", 1, true))
assert(not pcall(rash.terminate, 0))
"#;
        assert_eq!(
            execute(source, "child.lua", &[executable], &mut |_| 0, None),
            0
        );
    }

    #[test]
    fn lua_loops_sleep_and_children_can_be_interrupted() {
        let executable = std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        for source in [
            "while true do end",
            "rash.sleep(10)",
            r#"rash.exec(arg[1], {"--exact", "lua::tests::lua_exec_child_helper"})"#,
        ] {
            let flag = Arc::new(AtomicBool::new(false));
            let signal = Arc::clone(&flag);
            let thread = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(40));
                signal.store(true, Ordering::SeqCst);
            });
            let started = std::time::Instant::now();
            let status = execute(
                source,
                "interrupt.lua",
                std::slice::from_ref(&executable),
                &mut |_| 0,
                Some(flag),
            );
            thread.join().unwrap();
            assert_eq!(status, 130);
            assert!(started.elapsed() < Duration::from_secs(4));
        }
    }

    #[test]
    fn lua_check_handles_shebang_without_executing_code() {
        assert!(check(
            "\u{feff}#!/usr/bin/env rash\nerror('not executed')",
            "test.lua"
        )
        .is_ok());
        assert!(check("if then", "test.lua").is_err());
    }

    #[test]
    fn migrated_startup_example_dispatches_its_shell_commands() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join("startup.lua");
        let source = std::fs::read_to_string(path).unwrap();
        let mut commands = Vec::new();
        let mut shell = |command: &str| {
            commands.push(command.to_string());
            0
        };
        assert_eq!(execute(&source, "startup.lua", &[], &mut shell, None), 0);
        assert_eq!(
            commands,
            [
                "@run examples/quicksort.lua 50",
                "@run examples/pi_digits.lua 75",
                "@run examples/bsp_dungeon.lua -W 78 -H 30",
                "@run examples/sieve.lua 100",
                "@status",
                "@config",
            ]
        );
    }
}
