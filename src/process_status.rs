use std::io::{self, Write};
use std::path::Path;

#[derive(Debug, Default, PartialEq, Eq)]
struct ResidentMemory {
    code: u64,
    data: u64,
}

pub fn write_status(cwd: &Path, args: &[String], output: &mut dyn Write) -> io::Result<()> {
    if !args.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: @status",
        ));
    }
    let executable = std::env::current_exe()?;
    let lua_version: String = mlua::Lua::new()
        .globals()
        .get("_VERSION")
        .map_err(|error| io::Error::other(format!("cannot read Lua version: {error}")))?;
    let memory = match resident_memory() {
        Ok(memory) => Some(memory),
        Err(error) if error.kind() == io::ErrorKind::Unsupported => None,
        Err(error) => return Err(error),
    };
    writeln!(output, "Process:")?;
    writeln!(output, "  ID: {}", std::process::id())?;
    writeln!(output, "  Executable: {}", executable.display())?;
    writeln!(
        output,
        "  Platform: {} ({})",
        std::env::consts::OS,
        std::env::consts::ARCH
    )?;
    writeln!(output, "  Working directory: {}", cwd.display())?;
    writeln!(output, "Application:")?;
    writeln!(output, "  RASH version: {}", env!("CARGO_PKG_VERSION"))?;
    writeln!(output, "Build:")?;
    writeln!(output, "  Compiler: {}", env!("RASH_BUILD_RUSTC"))?;
    writeln!(output, "  Target: {}", env!("RASH_BUILD_TARGET"))?;
    writeln!(
        output,
        "  Linker driver (build-time probe): {}",
        env!("RASH_BUILD_LINKER")
    )?;
    writeln!(output, "Scripting:")?;
    writeln!(output, "  Lua runtime: {lua_version} (embedded)")?;
    writeln!(
        output,
        "  raylib library: {}",
        crate::gfx::library_description()
    )?;
    writeln!(output, "  Lua state: fresh per invocation")?;
    writeln!(output, "  Native C module loading: disabled")?;
    writeln!(output, "  Script sandbox: none")?;
    if let Some(memory) = memory {
        writeln!(output, "Resident memory (sampled):")?;
        for (name, bytes) in [
            ("Code (executable pages)", memory.code),
            ("Data (other pages)", memory.data),
            ("Total", memory.code + memory.data),
        ] {
            writeln!(
                output,
                "  {name}: {:.2} MiB ({bytes} bytes)",
                bytes as f64 / 1_048_576.0
            )?;
        }
    } else {
        writeln!(output, "Resident memory: unavailable on this platform")?;
    }
    Ok(())
}

#[cfg(windows)]
fn resident_memory() -> io::Result<ResidentMemory> {
    use std::ffi::c_void;
    use std::mem::{size_of, MaybeUninit};
    use windows_sys::Win32::System::Memory::{
        VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_EXECUTE, PAGE_EXECUTE_READ,
        PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        QueryWorkingSetEx, PSAPI_WORKING_SET_EX_BLOCK, PSAPI_WORKING_SET_EX_INFORMATION,
    };
    use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // These APIs inspect only the current process and initialize the supplied structures.
    unsafe {
        let mut info = MaybeUninit::<SYSTEM_INFO>::uninit();
        GetSystemInfo(info.as_mut_ptr());
        let info = info.assume_init();
        let page_size = info.dwPageSize as usize;
        if page_size == 0 {
            return Err(io::Error::other("Windows reported a zero page size"));
        }
        let limit = info.lpMaximumApplicationAddress as usize;
        let process = GetCurrentProcess();
        let mut entries = vec![
            PSAPI_WORKING_SET_EX_INFORMATION {
                VirtualAddress: std::ptr::null_mut(),
                VirtualAttributes: PSAPI_WORKING_SET_EX_BLOCK { Flags: 0 },
            };
            1024
        ];
        let mut memory = ResidentMemory::default();
        let mut address = 0usize;
        while address <= limit {
            let mut region = MaybeUninit::<MEMORY_BASIC_INFORMATION>::uninit();
            if VirtualQuery(
                address as *const c_void,
                region.as_mut_ptr(),
                size_of::<MEMORY_BASIC_INFORMATION>(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let region = region.assume_init();
            let end = (region.BaseAddress as usize)
                .checked_add(region.RegionSize)
                .filter(|end| *end > address)
                .ok_or_else(|| io::Error::other("invalid Windows memory region"))?;
            if region.State == MEM_COMMIT {
                let executable = region.Protect
                    & (PAGE_EXECUTE
                        | PAGE_EXECUTE_READ
                        | PAGE_EXECUTE_READWRITE
                        | PAGE_EXECUTE_WRITECOPY)
                    != 0;
                let mut page = address;
                while page < end {
                    let count = ((end - page) / page_size).min(entries.len());
                    if count == 0 {
                        return Err(io::Error::other("unaligned Windows memory region"));
                    }
                    for (index, entry) in entries[..count].iter_mut().enumerate() {
                        entry.VirtualAddress = (page + index * page_size) as *mut c_void;
                        entry.VirtualAttributes = PSAPI_WORKING_SET_EX_BLOCK { Flags: 0 };
                    }
                    if QueryWorkingSetEx(
                        process,
                        entries.as_mut_ptr().cast(),
                        (count * size_of::<PSAPI_WORKING_SET_EX_INFORMATION>()) as u32,
                    ) == 0
                    {
                        return Err(io::Error::last_os_error());
                    }
                    let resident = entries[..count]
                        .iter()
                        .filter(|entry| entry.VirtualAttributes.Flags & 1 != 0)
                        .count() as u64
                        * page_size as u64;
                    if executable {
                        memory.code += resident;
                    } else {
                        memory.data += resident;
                    }
                    page += count * page_size;
                }
            }
            address = end;
        }
        Ok(memory)
    }
}

#[cfg(target_os = "linux")]
fn resident_memory() -> io::Result<ResidentMemory> {
    parse_smaps(&std::fs::read_to_string("/proc/self/smaps")?)
}

#[cfg(any(test, target_os = "linux"))]
fn parse_smaps(text: &str) -> io::Result<ResidentMemory> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid process memory map");
    let mut memory = ResidentMemory::default();
    let mut executable = None;
    let mut found = false;
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let Some(first) = fields.next() else {
            continue;
        };
        if let Some((start, end)) = first.split_once('-') {
            if start.bytes().all(|ch| ch.is_ascii_hexdigit())
                && end.bytes().all(|ch| ch.is_ascii_hexdigit())
            {
                let permissions = fields.next().ok_or_else(invalid)?.as_bytes();
                if permissions.len() < 4 {
                    return Err(invalid());
                }
                executable = Some(permissions[2] == b'x');
            }
        } else if first == "Rss:" {
            let value = fields
                .next()
                .and_then(|value| value.parse::<u64>().ok())
                .and_then(|value| value.checked_mul(1024))
                .ok_or_else(invalid)?;
            if fields.next() != Some("kB") {
                return Err(invalid());
            }
            match executable.ok_or_else(invalid)? {
                true => memory.code = memory.code.checked_add(value).ok_or_else(invalid)?,
                false => memory.data = memory.data.checked_add(value).ok_or_else(invalid)?,
            }
            found = true;
        }
    }
    if found {
        Ok(memory)
    } else {
        Err(invalid())
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn resident_memory() -> io::Result<ResidentMemory> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "resident code/data memory is not supported on this platform",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smaps_counts_resident_executable_and_other_pages() {
        let text = "\
1000-2000 r-xp 00000000 00:00 0\n\
Size: 64 kB\n\
Rss: 8 kB\n\
2000-3000 rw-p 00000000 00:00 0\n\
Rss: 12 kB\n\
3000-4000 r--p 00000000 00:00 0\n\
Rss: 4 kB\n";
        assert_eq!(
            parse_smaps(text).unwrap(),
            ResidentMemory {
                code: 8 * 1024,
                data: 16 * 1024
            }
        );
        assert!(parse_smaps("1000-2000 r-xp\nRss: invalid kB\n").is_err());
        assert!(parse_smaps("").is_err());
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn process_status_reports_resident_memory() {
        let memory = resident_memory().unwrap();
        assert!(memory.code > 0);
        assert!(memory.data > 0);
        let mut output = Vec::new();
        write_status(Path::new("."), &[], &mut output).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains(&format!("ID: {}", std::process::id())));
        assert!(output.contains("Code (executable pages):"));
        assert!(output.contains("Data (other pages):"));
        assert!(write_status(Path::new("."), &["extra".into()], &mut Vec::new()).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn sampled_memory_agrees_with_windows_working_set() {
        use std::mem::{size_of, MaybeUninit};
        use windows_sys::Win32::System::ProcessStatus::{
            K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        let memory = resident_memory().unwrap();
        let mut counters = MaybeUninit::<PROCESS_MEMORY_COUNTERS>::zeroed();
        let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        // The API initializes the supplied counters for the current process.
        let ok =
            unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), counters.as_mut_ptr(), size) };
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
        let working_set = unsafe { counters.assume_init() }.WorkingSetSize as u64;
        let sampled = memory.code + memory.data;
        let tolerance = (working_set / 3).max(4 * 1024 * 1024);
        assert!(
            sampled.abs_diff(working_set) <= tolerance,
            "sampled {sampled} bytes; Windows working set {working_set} bytes"
        );
    }
}
