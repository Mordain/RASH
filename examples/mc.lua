-- A small Midnight Commander style two-panel file manager.
-- Usage: mc.lua [--editor COMMAND] [LEFT_DIR [RIGHT_DIR]] [-h|--help]
--
-- The editor is --editor, else the MC_EDITOR environment variable, else
-- BusyBox vi. File operations use BusyBox cp, mv, mkdir and rm. When raylib is
-- installed, images open in iv.lua, found beside this script.

local windows = package.config:sub(1, 1) == "\\"
local separator = windows and "\\" or "/"

local function print_help()
    print("Usage: mc.lua [--editor COMMAND] [LEFT_DIR [RIGHT_DIR]]")
    print("Two-panel file manager; requires BusyBox and an interactive terminal.")
    print("")
    print("Options:")
    print("  -h, --help        Show this help and exit")
    print("  --editor COMMAND  Editor command (default: MC_EDITOR or BusyBox vi)")
    print("")
    print("Both panels start in the current directory unless directories are given.")
    print("If only LEFT_DIR is given, both panels start there.")
    print("")
    print("Keys:")
    print("  Tab                  Switch panels")
    print("  Arrows, PgUp/PgDn    Move selection; Home/End jump to first/last")
    print("  Enter, Backspace     Open directory, go to parent")
    print("  g                    Go to a path")
    print("  F1                   Sort by name, extension, size, time or unsorted")
    print("                       n/e/s/t/u select; uppercase or r reverses")
    print("  F3, F4               View, edit")
    print("                       Viewer: arrows/PgUp/PgDn scroll, x toggles hex")
    print("  Enter, F3 on images  View with iv.lua, if raylib is installed")
    print("  F5, F6               Copy, move to the other panel")
    print("  Shift-F6             Rename in the current directory")
    print("  F7, F8               Create directory, delete")
    print("  F10, q, Ctrl+C       Quit")
    print("  Digits 1, 3-8, 0 also select the corresponding function keys.")
    print("  In prompts, Left/Right and Home/End move; Backspace/Delete edit.")
    print("  Ctrl+U clears the input and Esc cancels.")
end

local editor = os.getenv("MC_EDITOR")
local directories = {}
local index = 1
while index <= #arg do
    if arg[index] == "--editor" then
        editor = arg[index + 1]
        if not editor then
            io.stderr:write("mc: --editor requires a command\n")
            os.exit(1)
        end
        index = index + 2
    elseif arg[index] == "-h" or arg[index] == "--help" then
        print_help()
        return
    else
        directories[#directories + 1] = arg[index]
        index = index + 1
    end
end

if not (rash.read_key and rash.read_dir and rash.write) then
    io.stderr:write("mc: this RASH build is too old; rebuild it with cargo build --release\n")
    os.exit(1)
end

local busybox = rash.which("busybox")
if not busybox then
    io.stderr:write("mc: BusyBox was not found on PATH\n")
    os.exit(1)
end

if not rash.terminal_size() then
    io.stderr:write("mc: an interactive terminal is required\n")
    os.exit(1)
end
rash.enable_ansi()

local ENTER_SCREEN = "\27[?1049h\27[?25l"
local LEAVE_SCREEN = "\27[0m\27[?7h\27[?25h\27[?1049l"
local NORMAL, PANEL, ACTIVE_TITLE, CURSOR, DIRECTORY, BAR =
    "\27[0m", "\27[0;37;44m", "\27[0;30;46m", "\27[0;30;46m", "\27[0;1;97;44m", "\27[0;30;47m"

local panels = {}
local active = 1
local message = ""

local function join(directory, name)
    if directory:sub(-1) == "/" or directory:sub(-1) == separator then
        return directory .. name
    end
    return directory .. separator .. name
end

local function parent_of(path)
    local parent, name = path:match(windows and "^(.*)[\\/]([^\\/]+)[\\/]?$" or "^(.*)/([^/]+)/?$")
    if not name then return nil end
    if parent == "" or (windows and parent:match("^%a:$")) then
        parent = parent .. separator
    end
    -- A UNC share root has no parent directory.
    if windows and parent:match("^\\\\[^\\]*$") then return nil end
    return parent, name
end

local function select_name(panel, name)
    for i, entry in ipairs(panel.entries) do
        if entry.name == name then
            panel.cursor = i
            return
        end
    end
end

local SORT_KEYS = { n = "name", e = "extension", s = "size", t = "time", u = "unsorted" }

local function extension(name)
    return (name:match("^.+%.([^.]*)$") or ""):lower()
end

-- Directories stay first except in unsorted order, which is the system's own.
local function sort_entries(entries, order, reverse)
    if order == "unsorted" then
        if reverse then
            for i = 1, #entries // 2 do
                entries[i], entries[#entries - i + 1] = entries[#entries - i + 1], entries[i]
            end
        end
        return
    end
    table.sort(entries, function(a, b)
        if a.dir ~= b.dir then return a.dir end
        if reverse then a, b = b, a end
        local left, right
        if order == "time" then
            left, right = a.mtime or 0, b.mtime or 0
        elseif order == "size" and not a.dir then
            left, right = a.size, b.size
        elseif order == "extension" and not a.dir then
            left, right = extension(a.name), extension(b.name)
        end
        if left ~= right then return left < right end
        left, right = a.name:lower(), b.name:lower()
        if left ~= right then return left < right end
        return a.name < b.name
    end)
end

local function load(panel, path, select)
    local ok, absolute, entries = pcall(rash.read_dir, path)
    if not ok then
        message = tostring(absolute):match("cannot read [^\n]*") or tostring(absolute)
        return false
    end
    sort_entries(entries, panel.sort, panel.reverse)
    if parent_of(absolute) then
        table.insert(entries, 1, { name = "..", dir = true, size = 0 })
    end
    local changed = panel.path ~= absolute
    panel.path, panel.entries = absolute, entries
    if changed then panel.cursor, panel.top = 1, 1 end
    panel.cursor = math.max(1, math.min(panel.cursor, #entries))
    if select then select_name(panel, select) end
    return true
end

local function reload()
    for _, panel in ipairs(panels) do
        local current = panel.entries[panel.cursor]
        local path = panel.path
        -- Fall back to the nearest ancestor if the directory was removed or moved.
        while path and not load(panel, path, current and current.name) do
            path = parent_of(path)
        end
    end
end

-- Pads or truncates to a column count, hiding control characters in names.
local function fit(text, width, keep_end)
    text = text:gsub("%c", "?")
    local length = utf8.len(text)
    if not length then
        text = text:gsub("[\128-\255]", "?")
        length = #text
    end
    if length <= width then return text .. string.rep(" ", width - length) end
    if width < 1 then return "" end
    if keep_end then
        return "~" .. text:sub(utf8.offset(text, length - width + 2))
    end
    return text:sub(1, utf8.offset(text, width) - 1) .. "~"
end

local function human_size(entry)
    if entry.dir then return entry.link and "<LINK>" or "<DIR>" end
    local size, units, unit = entry.size, { "B", "K", "M", "G", "T" }, 1
    while size >= 10000 and unit < #units do
        size, unit = size // 1024, unit + 1
    end
    return size .. units[unit]
end

local function screen_size()
    local width, height = rash.terminal_size()
    return math.max(width, 30), math.max(height, 8)
end

local function page_rows()
    local _, height = screen_size()
    return height - 5
end

local function draw()
    local width, height = screen_size()
    local rows = height - 5
    local widths = { width // 2, width - width // 2 }
    local out = {}
    local function at(row, column)
        out[#out + 1] = "\27[" .. row .. ";" .. column .. "H"
    end

    local column = 1
    for side, panel in ipairs(panels) do
        local inner = widths[side] - 2
        if panel.cursor < panel.top then panel.top = panel.cursor end
        if panel.cursor >= panel.top + rows then panel.top = panel.cursor - rows + 1 end

        at(1, column)
        out[#out + 1] = PANEL .. "+" .. (side == active and ACTIVE_TITLE or PANEL)
            .. fit(panel.path, inner, true) .. PANEL .. "+"
        for row = 1, rows do
            local i = panel.top + row - 1
            local entry = panel.entries[i]
            local style, line = PANEL, string.rep(" ", inner)
            if entry then
                local size = human_size(entry)
                local name = (entry.dir and "/" or " ") .. entry.name
                line = fit(name, inner - 7) .. fit(string.format("%6s", size), 7)
                if side == active and i == panel.cursor then
                    style = CURSOR
                elseif entry.dir then
                    style = DIRECTORY
                end
            end
            at(row + 1, column)
            out[#out + 1] = PANEL .. "|" .. style .. line .. PANEL .. "|"
        end
        at(rows + 2, column)
        local label = ""
        if panel.sort ~= "name" or panel.reverse then
            label = "- " .. panel.sort .. (panel.reverse and " reversed " or " ")
        end
        out[#out + 1] = PANEL .. "+" .. label:sub(1, inner) .. string.rep("-", inner - #label) .. "+"
        column = column + widths[side]
    end

    at(height - 2, 1)
    out[#out + 1] = NORMAL .. fit(message, width)
    at(height - 1, 1)
    out[#out + 1] = NORMAL .. fit("Tab panel  Enter open  Backspace up  g go to  Shift-F6 rename  q quit", width)
    at(height, 1)
    out[#out + 1] = BAR .. fit(" F1 Sort  F3 View  F4 Edit  F5 Copy  F6 Move  F7 Mkdir  F8 Delete  F10 Quit", width - 1)
        .. NORMAL
    rash.write(table.concat(out))
end

local function status_line(text)
    local width, height = screen_size()
    rash.write("\27[" .. (height - 2) .. ";1H" .. NORMAL .. fit(text, width, true))
end

-- Reads a line on the status row; returns nil when cancelled.
local function prompt(label, initial)
    local text = initial or ""
    local cursor, first = utf8.len(text), 0
    local function byte_at(position)
        return utf8.offset(text, position + 1) or #text + 1
    end
    while true do
        local length = utf8.len(text)
        local width = screen_size()
        local available = math.max(1, width - utf8.len(label))
        first = math.max(0, math.min(first, cursor))
        first = math.max(first, cursor - available + 1)
        first = math.min(first, math.max(0, length - available + 1))
        local cursor_byte = byte_at(cursor)
        local last = math.min(length, first + available - 1)
        status_line(label .. text:sub(byte_at(first), cursor_byte - 1)
            .. "_" .. text:sub(cursor_byte, byte_at(last) - 1))
        local key = rash.read_key()
        if key == "enter" then return text end
        if key == "escape" or key == "ctrl-c" then return nil end
        if key == "ctrl-u" then
            text, cursor = "", 0
        elseif key == "left" then
            cursor = math.max(0, cursor - 1)
        elseif key == "right" then
            cursor = math.min(length, cursor + 1)
        elseif key == "home" then
            cursor = 0
        elseif key == "end" then
            cursor = length
        elseif key == "backspace" and cursor > 0 then
            text = text:sub(1, byte_at(cursor - 1) - 1) .. text:sub(cursor_byte)
            cursor = cursor - 1
        elseif key == "delete" and cursor < length then
            text = text:sub(1, cursor_byte - 1) .. text:sub(byte_at(cursor + 1))
        elseif utf8.len(key) == 1 then
            text = text:sub(1, cursor_byte - 1) .. key .. text:sub(cursor_byte)
            cursor = cursor + 1
        end
    end
end

local function confirm(question)
    status_line(question .. " [y/N]")
    local key
    repeat key = rash.read_key() until key ~= "resize"
    return key:lower() == "y"
end

local function choose_sort()
    status_line("Sort: n)ame e)xt s)ize t)ime u)nsorted r)everse, Shift=reversed, Esc cancel")
    local key
    repeat key = rash.read_key() until key ~= "resize"
    local panel = panels[active]
    local order = #key == 1 and SORT_KEYS[key:lower()]
    if order then
        panel.sort, panel.reverse = order, key ~= key:lower()
    elseif key == "r" or key == "R" then
        panel.reverse = not panel.reverse
    else
        return
    end
    local current = panel.entries[panel.cursor]
    load(panel, panel.path, current and current.name)
end

local function pause()
    rash.write("\r\nPress any key to continue...")
    repeat until rash.read_key() ~= "resize"
end

-- BusyBox on Windows can turn characters outside the system code page into "?",
-- a wildcard that matches other files, so such paths are refused.
local function unsafe_for_busybox(arguments)
    if not windows then return false end
    for _, argument in ipairs(arguments) do
        if argument:find("[\128-\255]") then
            message = "Refused: BusyBox cannot safely handle non-ASCII paths on Windows"
            return true
        end
    end
    return false
end

local function run_busybox(description, arguments)
    if unsafe_for_busybox(arguments) then return false end
    status_line(description)
    local _, height = screen_size()
    rash.write("\27[" .. (height - 1) .. ";1H\27[J")
    local status = rash.exec(busybox, arguments)
    if status ~= 0 then
        pause()
        message = description .. " failed (status " .. status .. ")"
    end
    rash.write("\27[2J")
    return status == 0
end

local function selected()
    local panel = panels[active]
    local entry = panel.entries[panel.cursor]
    if not entry or entry.name == ".." then
        message = "Select a file or directory first"
        return nil
    end
    return entry, join(panel.path, entry.name)
end

local function comparable(path)
    if windows then path = path:gsub("/", "\\"):lower() end
    return join(path, "")
end

local function transfer(verb, arguments)
    local entry, source = selected()
    if not entry then return end
    local destination = panels[3 - active].path
    if comparable(destination) == comparable(panels[active].path) then
        message = "Both panels show the same directory"
        return
    end
    if entry.dir and comparable(destination):sub(1, #comparable(source)) == comparable(source) then
        message = "Cannot " .. verb:lower() .. " a directory into itself"
        return
    end

    local existing
    local ok, _, entries = pcall(rash.read_dir, destination)
    if not ok then
        message = "Cannot read the destination directory"
        return
    end
    for _, other in ipairs(entries) do
        if other.name == entry.name or (windows and other.name:lower() == entry.name:lower()) then
            existing = other
        end
    end
    if existing and (existing.dir ~= entry.dir or existing.link or entry.link) then
        message = "Destination exists with a different type or is a link"
        return
    end

    local question = verb .. " " .. entry.name .. " to " .. destination .. "?"
    if existing then question = "OVERWRITE " .. entry.name .. " in " .. destination .. "?" end
    if not confirm(question) then return end

    local command = { table.unpack(arguments) }
    command[#command + 1] = source
    command[#command + 1] = destination
    if unsafe_for_busybox(command) then return end
    if run_busybox(verb .. " " .. entry.name, command) then
        message = verb .. " complete: " .. entry.name
    end
    reload()
end

local function rename()
    local entry, source = selected()
    if not entry then return end
    local panel = panels[active]
    local name = prompt("Rename to: ", entry.name)
    if not name or name == "" or name == entry.name then return end
    if name == "." or name == ".." or name:find("/", 1, true)
        or (windows and (name:find("\\", 1, true) or name:find(":", 1, true))) then
        message = "Enter a name in the current directory"
        return
    end
    local destination = join(panel.path, name)
    if unsafe_for_busybox({ source, destination }) then return end

    local ok, _, entries = pcall(rash.read_dir, panel.path)
    if not ok then
        message = "Cannot read the current directory"
        return
    end
    local existing
    for _, other in ipairs(entries) do
        if other.name == name then
            existing = other
            break
        elseif windows and not existing and other.name:lower() == name:lower() then
            existing = other
        end
    end
    local case_only = windows and existing and existing.name == entry.name
        and entry.name:lower() == name:lower()
    local force = case_only
    if existing and not case_only then
        if existing.dir or entry.dir or existing.link or entry.link then
            message = "Cannot overwrite: directory or link involved"
            return
        end
        if not confirm("OVERWRITE " .. name .. "?") then return end
        force = true
    end

    local renamed = run_busybox("Rename " .. entry.name, {
        "mv", force and "-fT" or "-nT", "--", source, destination,
    })
    reload()
    if not renamed then return end
    local source_exists, destination_exists = false, false
    for _, other in ipairs(panel.entries) do
        if other.name == entry.name then source_exists = true end
        if other.name == name then destination_exists = true end
    end
    if (source_exists and not case_only) or not destination_exists then
        message = "Rename failed: destination exists or file changed"
        return
    end
    select_name(panel, name)
    message = "Renamed: " .. name
end

local function make_directory()
    local name = prompt("New directory: ")
    if not name or name == "" then return end
    local panel = panels[active]
    local path = name
    local absolute = name:sub(1, 1) == "/" or (windows and (name:match("^%a:") or name:sub(1, 1) == "\\"))
    if not absolute then path = join(panel.path, name) end
    if run_busybox("Create " .. name, { "mkdir", "--", path }) then
        message = "Created " .. name
        reload()
        select_name(panel, name)
    end
end

local function delete()
    local entry, path = selected()
    if not entry then return end
    local kind = entry.link and "link" or entry.dir and "directory and all its contents" or "file"
    if not confirm("Delete " .. kind .. " " .. entry.name .. "?") then return end
    if run_busybox("Delete " .. entry.name, { "rm", "-rf", "--", path }) then
        message = "Deleted " .. entry.name
    end
    reload()
end

-- An existing path is used whole; otherwise split on spaces, honouring "quotes".
local function editor_command(path)
    if not editor or editor == "" then
        return busybox, { "vi", path }
    end
    if pcall(rash.file_info, editor) then return editor, { path } end
    local words, word, quoted = {}, nil, false
    for character in editor:gmatch(".") do
        if character == '"' then
            quoted, word = not quoted, word or ""
        elseif character == " " and not quoted then
            if word then words[#words + 1], word = word, nil end
        else
            word = (word or "") .. character
        end
    end
    if word then words[#words + 1] = word end
    local program = table.remove(words, 1) or ""
    words[#words + 1] = path
    return rash.which(program) or program, words
end

-- F3 viewer -----------------------------------------------------------------

local VIEW_LIMIT = 1048576

local function which_any(names)
    for name in names:gmatch("%S+") do
        local found = rash.which(name)
        if found then return found end
    end
end

-- Runs a converter through BusyBox sh and captures its output. In a script,
-- "$B" is BusyBox, "$F" the file and "$P" an external program. Values are passed
-- as arguments, so file names are never interpreted as shell text.
local function capture(script, file, program)
    local temporary = os.getenv("TEMP") or os.getenv("TMPDIR") or "/tmp"
    local output = join(temporary, "rash-mc-view-" .. os.time() .. "-" .. rash.random(1, 1000000000))
    local wrapper = 'B=$1; F=$2; P=$3; { ' .. script .. '; } </dev/null 2>/dev/null | "$B" head -c '
        .. VIEW_LIMIT .. ' >"$0"'
    local ran = pcall(rash.exec, busybox, { "sh", "-c", wrapper, output, busybox, file, program or "" })
    local handle = ran and io.open(output, "rb")
    local data = handle and handle:read("a") or ""
    if handle then handle:close() end
    os.remove(output)
    return data
end

local XML_TEXT = [=[ | "$B" sed -e 's/<\/w:p>/\n/g' -e 's/<\/a:p>/\n/g' -e 's/<\/text:[ph]>/\n/g' ]=]
    .. [=[-e 's/<\/si>/\n/g' -e 's/<\/p>/\n/g' -e 's/<[^>]*>//g' -e 's/&lt;/</g' -e 's/&gt;/>/g' ]=]
    .. [=[-e 's/&quot;/"/g' -e "s/&apos;/'/g" -e 's/&amp;/\&/g']=]

-- Candidates are tried in order; the first one that produces output wins.
local function converters(header, name)
    local list = {}
    local function add(label, script, programs)
        local program
        if programs then
            program = which_any(programs)
            if not program then return end
        end
        list[#list + 1] = { label = label, script = script, program = program }
    end
    local function starts(magic) return header:sub(1, #magic) == magic end
    local extension = name:lower():match("%.([^%.]+)$") or ""
    local function is(extensions) return (" " .. extensions .. " "):find(" " .. extension .. " ", 1, true) end

    local hex = { label = "hex dump", script = '"$B" hexdump -C -n 65536 "$F"' }
    local text = { label = "text", script = '"$B" cat "$F"' }

    local function metadata()
        add("exiftool", '"$P" "$F"', "exiftool")
        add("mediainfo", '"$P" "$F"', "mediainfo")
        add("ffprobe", '"$P" -v error -show_format -show_streams "$F"', "ffprobe")
    end
    local function other_archivers()
        add("7-Zip listing", '"$P" l -p "$F"', "7z 7za 7zz")
        add("unrar listing", '"$P" l -p- "$F"', "unrar")
        add("tar listing", '"$P" -tvf "$F"', "bsdtar tar")
    end

    if starts("PK\3\4") or starts("PK\5\6") then
        if is("docx odt epub") then add("pandoc", '"$P" -t plain "$F"', "pandoc") end
        local entry = ({
            docx = "word/document.xml", pptx = "ppt/slides/*.xml", xlsx = "xl/sharedStrings.xml",
            odt = "content.xml", ods = "content.xml", odp = "content.xml",
        })[extension]
        if extension == "epub" then entry = "*htm*" end
        if entry then add("document text", '"$B" unzip -p "$F" \'' .. entry .. "'" .. XML_TEXT) end
        add("zip listing", '"$B" unzip -l "$F"')
        other_archivers()
    elseif starts("\31\139") then
        add("tar.gz listing", '"$B" tar -tzvf "$F"')
        add("gzip contents", '"$B" zcat "$F"')
    elseif starts("BZh") then
        add("tar.bz2 listing", '"$B" tar -tjvf "$F"')
        add("bzip2 contents", '"$B" bzcat "$F"')
    elseif starts("\253\55zXZ\0") then
        add("tar.xz listing", '"$B" tar -tJvf "$F"')
        add("xz contents", '"$B" xzcat "$F"')
    elseif starts("\40\181\47\253") then
        add("zstd contents", '"$P" -dc "$F"', "zstd")
        other_archivers()
    elseif header:sub(258, 262) == "ustar" or extension == "tar" then
        add("tar listing", '"$B" tar -tvf "$F"')
    elseif starts("7z\188\175\39\28") or starts("Rar!") or is("iso cab lzh") then
        other_archivers()
    elseif starts("!<arch>") then
        add("ar listing", '"$B" ar -tv "$F"')
    elseif starts("\237\171\238\219") then
        add("rpm listing", '"$B" rpm2cpio "$F" | "$B" cpio -tv')
    elseif starts("07070") then
        add("cpio listing", '"$B" cpio -tv <"$F"')
    elseif starts("%PDF") then
        add("pdftotext", '"$P" -layout "$F" -', "pdftotext")
        add("mutool", '"$P" draw -F txt "$F"', "mutool")
        metadata()
        add("printable strings", '"$B" strings "$F"')
    elseif starts("\208\207\17\224") then
        add("antiword", '"$P" "$F"', "antiword")
        add("catdoc", '"$P" "$F"', "catdoc")
        add("xls2csv", '"$P" "$F"', "xls2csv")
        add("printable strings", '"$B" strings "$F"')
    elseif starts("\137PNG") or starts("\255\216\255") or starts("GIF8") or header:sub(9, 12) == "WEBP"
        or starts("II*\0") or starts("MM\0*") or (starts("BM") and is("bmp dib")) or is("ico heic avif") then
        local width, height = screen_size()
        add("chafa picture", '"$P" --format=symbols --colors=none --animate=off --size='
            .. width .. "x" .. (height - 2) .. ' "$F"', "chafa")
        metadata()
        add("ImageMagick", '"$P" identify -verbose "$F"', "magick")
    elseif starts("ID3") or starts("fLaC") or starts("OggS") or starts("RIFF") or header:sub(5, 8) == "ftyp"
        or starts("\26\69\223\163") or is("mp3 aac wma wmv flv ts mpg mpeg") and header:find("\0", 1, true) then
        metadata()
    elseif starts("SQLite format 3\0") then
        add("sqlite3 dump", '"$P" -readonly "$F" .dump', "sqlite3")
    elseif starts("MZ") or starts("\127ELF") or starts("\207\250\237\254") then
        add("objdump headers", '"$P" -x "$F"', "objdump llvm-objdump")
        add("printable strings", '"$B" strings "$F"')
    elseif starts("\202\254\186\190") then
        add("javap", '"$P" -v "$F"', "javap")
    elseif is("cer crt der pem") then
        add("certificate", '"$P" x509 -in "$F" -noout -text', "openssl")
    end

    local utf16 = starts("\255\254") or starts("\254\255")
    if #list == 0 and (utf16 or not header:find("\0", 1, true)) then
        if extension == "json" then add("jq", '"$P" . "$F"', "jq") end
        if is("xml svg xsd xsl") then add("xmllint", '"$P" --format "$F"', "xmllint") end
        list[#list + 1] = text
    end
    list[#list + 1] = hex
    return list, hex
end

local function decode_utf16(data)
    local format = data:sub(1, 2) == "\255\254" and "<I2" or ">I2"
    local out, high = {}, nil
    for position = 3, #data - 1, 2 do
        local unit = string.unpack(format, data, position)
        if unit >= 0xd800 and unit < 0xdc00 then
            high = unit
        elseif unit >= 0xdc00 and unit < 0xe000 then
            if high then out[#out + 1] = utf8.char(0x10000 + (high - 0xd800) * 1024 + unit - 0xdc00) end
            high = nil
        else
            out[#out + 1] = utf8.char(unit)
        end
    end
    return table.concat(out)
end

-- Makes any bytes safe to print: no escape sequences, control characters or
-- text-direction overrides, and always valid UTF-8.
local function sanitize(data)
    if data:sub(1, 2) == "\255\254" or data:sub(1, 2) == "\254\255" then
        data = decode_utf16(data)
    end
    data = data:gsub("^\239\187\191", ""):gsub("\r\n", "\n"):gsub("\r", "\n")
    data = data:gsub("\27%[[0-?]*[ -/]*[@-~]", "")
    local lines = {}
    for line in (data .. "\n"):gmatch("([^\n]*)\n") do
        if line:find("[^\32-\126]") then
            line = line:gsub("[^\8]\8", "")
            if not utf8.len(line) then -- treat other encodings as Latin-1
                line = line:gsub("[\128-\255]", function(byte) return utf8.char(byte:byte()) end)
            end
            local out, column = {}, 0
            for _, code in utf8.codes(line, true) do
                if code == 9 then
                    local spaces = 4 - column % 4
                    out[#out + 1], column = string.rep(" ", spaces), column + spaces
                else
                    local unsafe = code < 32 or (code >= 127 and code < 160)
                        or (code >= 0x200e and code <= 0x200f) or (code >= 0x2028 and code <= 0x202e)
                        or (code >= 0x2066 and code <= 0x2069)
                    out[#out + 1], column = unsafe and "." or utf8.char(code), column + 1
                end
            end
            line = table.concat(out)
        end
        lines[#lines + 1] = line
    end
    if #lines > 1 and lines[#lines] == "" then lines[#lines] = nil end
    return lines
end

local function wrap(lines, width)
    local wrapped = {}
    for _, line in ipairs(lines) do
        local start = 1
        repeat
            local stop = utf8.offset(line, width + 1, start)
            if stop and stop <= #line then
                wrapped[#wrapped + 1] = line:sub(start, stop - 1)
                start = stop
            else
                wrapped[#wrapped + 1] = line:sub(start)
                start = nil
            end
        until not start
    end
    return wrapped
end

local function pager(title, label, lines, raw)
    local top, hex, shown, shown_width = 1, false, nil, nil
    local hex_lines
    rash.write("\27[?7l" .. PANEL .. "\27[2J")
    while true do
        local width, height = screen_size()
        local rows = height - 2
        if width ~= shown_width then
            shown, shown_width = wrap(hex and hex_lines or lines, width), width
        end
        top = math.max(1, math.min(top, #shown - rows + 1))
        local out = {
            "\27[1;1H" .. BAR .. fit(" " .. title .. "  [" .. (hex and "hex dump" or label) .. "]  "
                .. top .. "-" .. math.min(top + rows - 1, #shown) .. "/" .. #shown, width) .. PANEL,
        }
        for row = 1, rows do
            out[#out + 1] = "\27[" .. (row + 1) .. ";1H" .. (shown[top + row - 1] or "") .. "\27[K"
        end
        out[#out + 1] = "\27[" .. height .. ";1H" .. BAR
            .. fit(" Arrows PgUp PgDn Home End scroll   x hex   q/F3 back", width - 1) .. NORMAL
        rash.write(table.concat(out))

        local key = rash.read_key()
        if key == "q" or key == "escape" or key == "f3" or key == "3" or key == "f10"
            or key == "backspace" or key == "ctrl-c" then
            break
        elseif key == "up" then
            top = top - 1
        elseif key == "down" or key == "enter" then
            top = top + 1
        elseif key == "pageup" then
            top = top - rows
        elseif key == "pagedown" or key == " " then
            top = top + rows
        elseif key == "home" then
            top = 1
        elseif key == "end" then
            top = #shown
        elseif key == "x" and raw then
            hex_lines = hex_lines or sanitize(raw())
            hex, top, shown_width = not hex, 1, nil
        elseif key == "resize" then
            rash.write(PANEL .. "\27[2J")
        end
    end
    rash.write("\27[?7h" .. NORMAL .. "\27[2J")
end

local viewer = (arg[0]:match("^(.*[/\\])") or "") .. "iv.lua"
local image_extensions

-- Opens the selected image in iv.lua, ahead of any other action on it. Returns
-- false when the selection is not an image or raylib is not installed.
local function view_image()
    local panel = panels[active]
    local entry = panel.entries[panel.cursor]
    if not entry or entry.dir then return false end
    if not (rash.gfx and rash.gfx.available and rash.gfx.available()) then return false end
    if image_extensions == nil then
        local chunk = loadfile(viewer)
        local ok, extensions = pcall(chunk or error, "--list-extensions")
        image_extensions = ok and extensions or false
    end
    if not image_extensions or not image_extensions[extension(entry.name)] then return false end
    local path = join(panel.path, entry.name)
    -- Devices and pipes could block forever.
    if not windows and rash.exec(busybox, { "test", "-f", path }) ~= 0 then return false end

    status_line("Viewing " .. entry.name .. " (Esc closes the image window)")
    local _, height = screen_size()
    rash.write("\27[" .. (height - 1) .. ";1H\27[J")
    local ok, status = pcall(rash.exec, rash.executable, { viewer, path })
    if not ok or status ~= 0 then
        pause()
        message = "Image viewer failed: " .. entry.name
    end
    rash.write("\27[2J")
    return true
end

local function view()
    local entry, path = selected()
    if not entry or unsafe_for_busybox({ path }) then return end
    if entry.dir then
        pager(path, "directory listing", sanitize(capture('"$B" ls -la "$F"', path)))
        return
    end
    -- Devices and pipes could block forever.
    if rash.exec(busybox, { "test", "-f", path }) ~= 0 then
        message = "Not a regular file"
        return
    end
    local handle, failure = io.open(path, "rb")
    if not handle then
        message = "Cannot open: " .. failure
        return
    end
    local header = handle:read(4096) or ""
    handle:close()

    status_line("Loading " .. entry.name .. "...")
    local candidates, hex = converters(header, entry.name)
    local label, data = "empty file", ""
    if header ~= "" then
        for _, candidate in ipairs(candidates) do
            data = capture(candidate.script, path, candidate.program)
            if data:find("%S") or candidate.label == "text" then
                label = candidate.label
                break
            end
        end
    end
    if #data >= VIEW_LIMIT then label = label .. ", truncated" end
    pager(entry.name, label, sanitize(data), function() return capture(hex.script, path) end)
end

local function edit()
    local entry, path = selected()
    if not entry then return end
    if entry.dir then
        message = "Cannot edit a directory"
        return
    end
    local program, arguments = editor_command(path)
    if program == busybox and unsafe_for_busybox(arguments) then return end
    rash.write(LEAVE_SCREEN)
    local ok, status = pcall(rash.exec, program, arguments)
    rash.write(ENTER_SCREEN .. "\27[2J")
    if not ok then
        message = "Cannot start editor: " .. program
    elseif status ~= 0 then
        message = "Editor exited with status " .. status
    end
    reload()
end

local function open()
    local panel = panels[active]
    local entry = panel.entries[panel.cursor]
    if not entry or not entry.dir then return end
    if entry.name == ".." then
        local parent, name = parent_of(panel.path)
        load(panel, parent, name)
    else
        load(panel, join(panel.path, entry.name))
    end
end

local function main()
    for side = 1, 2 do
        panels[side] = { entries = {}, cursor = 1, top = 1, sort = "name", reverse = false }
        local start = directories[side] or directories[1] or "."
        if not load(panels[side], start) then error(message, 0) end
    end
    rash.write(ENTER_SCREEN .. "\27[2J")
    while true do
        draw()
        local key = rash.read_key()
        local panel = panels[active]
        if key ~= "resize" then message = "" end
        -- Digits mirror the function keys for terminals that reserve them.
        if key == "q" or key == "f10" or key == "0" or key == "ctrl-c" then
            return
        elseif key == "tab" then
            active = 3 - active
        elseif key == "up" then
            panel.cursor = math.max(1, panel.cursor - 1)
        elseif key == "down" then
            panel.cursor = math.min(#panel.entries, panel.cursor + 1)
        elseif key == "pageup" then
            panel.cursor = math.max(1, panel.cursor - page_rows())
        elseif key == "pagedown" then
            panel.cursor = math.max(1, math.min(#panel.entries, panel.cursor + page_rows()))
        elseif key == "home" then
            panel.cursor = 1
        elseif key == "end" then
            panel.cursor = math.max(1, #panel.entries)
        elseif key == "enter" then
            if not view_image() then open() end
        elseif key == "backspace" then
            local parent, name = parent_of(panel.path)
            if parent then load(panel, parent, name) end
        elseif key == "g" then
            local path = prompt("Go to: ")
            if path and path ~= "" then
                if windows and path:match("^%a:$") then path = path .. separator end
                local absolute = path:match("^[\\/]") or (windows and path:match("^%a:"))
                load(panel, absolute and path or join(panel.path, path))
            end
        elseif key == "f1" or key == "1" then
            choose_sort()
        elseif key == "f3" or key == "3" then
            if not view_image() then view() end
        elseif key == "f4" or key == "4" then
            edit()
        elseif key == "f5" or key == "5" then
            transfer("Copy", { "cp", "-r", "-f", "--" })
        elseif key == "f6" or key == "6" then
            transfer("Move", { "mv", "-f", "--" })
        elseif key == "shift-f6" then
            rename()
        elseif key == "f7" or key == "7" then
            make_directory()
        elseif key == "f8" or key == "8" or key == "delete" then
            delete()
        elseif key == "resize" then
            rash.write("\27[2J")
        end
    end
end

local ok, failure = pcall(main)
rash.write(LEAVE_SCREEN)
if not ok then error(failure, 0) end
