-- Image viewer drawn with raylib.
--
-- Usage: iv.lua FILE-or-DIRECTORY
--        iv.lua --help

local gfx = assert(rash and rash.gfx, "this example must be run by RASH")

local WIDTH, HEIGHT = 1024, 768
local windows = package.config:sub(1, 1) == "\\"

-- Converters used, in this order, for files RASH cannot decode itself. Each
-- writes a PNG (or TIFF) that is then loaded normally.
local RAW = "3fr arw cr2 cr3 crw dcr dng erf kdc mef mos mrw nef nrw orf pef raf raw rw2 rwl sr2 srf srw x3f"
local TOOLS = {
    { name = "rsvg-convert", formats = "svg svgz", args = function(input, output)
        return { "-o", output, input }
    end },
    { name = "djxl", formats = "jxl", args = function(input, output)
        return { input, output }
    end },
    { name = "heif-dec", formats = "heic heif avif", args = function(input, output)
        return { input, output }
    end },
    { name = "heif-convert", formats = "heic heif avif", args = function(input, output)
        return { input, output }
    end },
    { name = "dcraw_emu", formats = RAW, extension = ".tiff", args = function(input, output)
        return { "-T", "-Z", output, input }
    end },
    -- "magick" only: Windows has an unrelated system program called "convert".
    { name = "magick", formats = "avif heic heif jxl jp2 j2k jpc jpx psd psb xcf pcx sgi rgb ras sun "
        .. "xbm xpm fits dpx cin miff pict pct wbmp mng jng svg svgz " .. RAW,
        args = function(input, output)
            return { input .. "[0]", "PNG:" .. output }
        end },
    { name = "inkscape", formats = "svg svgz", args = function(input, output)
        return { "--export-type=png", "--export-filename=" .. output, input }
    end },
    { name = "ffmpeg", formats = "apng avif jp2 j2k jpc jpx jls jxl pcx sgi rgb ras sun xbm xpm xwd "
        .. "psd dpx fits pic txd", args = function(input, output)
            return { "-nostdin", "-v", "error", "-protocol_whitelist", "file,pipe",
                "-i", input, "-frames:v", "1", "-y", output }
        end },
}

local function words(text)
    local set = {}
    for word in text:gmatch("%S+") do
        set[word] = true
    end
    return set
end

local function sorted_keys(set)
    local keys = {}
    for key in pairs(set) do
        keys[#keys + 1] = key
    end
    table.sort(keys)
    return keys
end

for _, tool in ipairs(TOOLS) do
    local path = rash.which(tool.name)
    -- Never run a program found relative to the current directory.
    if path and (path:match("^%a:[\\/]") or path:match("^[\\/]")) then
        tool.path = path
    end
    tool.set = words(tool.formats)
end

local formats = gfx.image_formats()
local supported = {}
for _, list in ipairs { formats.builtin, formats.system } do
    for _, extension in ipairs(list) do
        supported[extension] = true
    end
end
for _, tool in ipairs(TOOLS) do
    if tool.path then
        for extension in pairs(tool.set) do
            supported[extension] = true
        end
    end
end

-- mc.lua loads this file to ask which extensions can be viewed.
if ... == "--list-extensions" then
    return supported
end

local function wrap(list)
    local lines, line = {}, "   "
    for _, word in ipairs(list) do
        if #line + #word > 76 then
            lines[#lines + 1], line = line, "   "
        end
        line = line .. " " .. word
    end
    lines[#lines + 1] = line
    return table.concat(lines, "\n")
end

local function usage()
    print([[
Usage: iv.lua FILE-or-DIRECTORY
       iv.lua -h | --help

Keys:
    Left/Right, Space   previous/next image in the same directory
    Mouse wheel         zoom around the pointer
    Drag                move the image
    F                   fit to the window
    1                   actual size
    Escape              quit

Only the first frame of animations and multi-page files is shown.
Viewing needs raylib 5 (see the README).

Supported formats, by file extension:
]])
    print("Built into RASH:\n" .. wrap(formats.builtin))
    if #formats.system > 0 then
        print("\nWindows codecs installed on this computer:\n" .. wrap(formats.system))
    end
    print("\nExternal programs, used when the above cannot read a file:")
    for _, tool in ipairs(TOOLS) do
        print(string.format("  %s (%s)\n%s", tool.name,
            tool.path and "found" or "not found on PATH", wrap(sorted_keys(tool.set))))
    end
end

local target
for _, argument in ipairs(arg) do
    if argument == "-h" or argument == "--help" then
        usage()
        return
    end
end
if #arg ~= 1 then
    io.stderr:write("Usage: iv.lua FILE-or-DIRECTORY (--help lists keys and formats)\n")
    os.exit(1)
end
target = arg[1]

local function extension_of(name)
    return (name:match("%.([^./\\]+)$") or ""):lower()
end

local function temporary_file(extension)
    if windows then
        return string.format("%s\\rash-iv-%d%s", os.getenv("TEMP") or ".",
            rash.random(100000000, 999999999), extension)
    end
    return os.tmpname() .. extension
end

local function load_image(path)
    local ok, result = pcall(gfx.load_image, path)
    if ok then
        return result
    end
    local extension = extension_of(path)
    for _, tool in ipairs(TOOLS) do
        if tool.path and tool.set[extension] then
            local output = temporary_file(tool.extension or ".png")
            local ran, status = pcall(rash.exec, tool.path, tool.args(path, output))
            local loaded, image
            if ran and status == 0 then
                loaded, image = pcall(gfx.load_image, output)
            end
            os.remove(output)
            if not windows then
                os.remove((output:gsub("%.%a+$", "")))
            end
            if loaded then
                return image, tool.name
            end
        end
    end
    return nil, nil, tostring(result):match("^[^\n]*"):gsub("^runtime error: ", "")
end

-- Find the images beside the requested file (or inside the directory).
local directory, wanted
local is_directory, absolute = pcall(rash.read_dir, target)
if is_directory then
    directory = target
else
    directory, wanted = target:match("^(.*[/\\])([^/\\]*)$")
    if not directory then
        directory, wanted = ".", target
    end
end

local root, entries = rash.read_dir(directory)
local separator = windows and "\\" or "/"
if not root:match("[/\\]$") then
    root = root .. separator
end
local files = {}
for _, entry in ipairs(entries) do
    local same = wanted and (entry.name == wanted or windows and entry.name:lower() == wanted:lower())
    if not entry.dir and (same or supported[extension_of(entry.name)]) then
        files[#files + 1] = entry.name
        if same then
            wanted = entry.name
        end
    end
end
table.sort(files, function(a, b)
    return a:lower() < b:lower()
end)

local index = 1
if wanted then
    index = nil
    for i, name in ipairs(files) do
        if name == wanted then
            index = i
        end
    end
    if not index then
        io.stderr:write("iv: no such file: " .. target .. "\n")
        os.exit(1)
    end
elseif #files == 0 then
    io.stderr:write("iv: no supported images in " .. target .. "\n")
    os.exit(1)
end

local image, converter, failure
local scale, x, y = 1, 0, 0
local drag_x, drag_y

local function fit_scale()
    return math.min(WIDTH / image.width, HEIGHT / image.height)
end

local function centre(new_scale)
    scale = new_scale
    x = (WIDTH - image.width * scale) / 2
    y = (HEIGHT - image.height * scale) / 2
end

local function show(new_index)
    index = new_index
    image = nil
    collectgarbage() -- release the previous image's pixels first
    image, converter, failure = load_image(root .. files[index])
    if image then
        centre(math.min(1, fit_scale()))
    end
end

show(index)
if wanted and not image then
    io.stderr:write("iv: " .. failure .. "\n")
    os.exit(1)
end

local function update()
    local step = 0
    if gfx.key_pressed("right") or gfx.key_pressed("space") then
        step = 1
    elseif gfx.key_pressed("left") then
        step = -1
    end
    if step ~= 0 and #files > 1 then
        show((index - 1 + step) % #files + 1)
    end
    if not image then
        return
    end

    if gfx.key_pressed("f") then
        centre(fit_scale())
    elseif gfx.key_pressed("1") then
        centre(1)
    end

    local mouse_x, mouse_y = gfx.mouse()
    local wheel = gfx.wheel()
    if wheel ~= 0 then
        local new_scale = math.min(math.max(scale * 1.25 ^ wheel, math.min(fit_scale(), 1) / 4), 64)
        x = mouse_x - (mouse_x - x) * new_scale / scale
        y = mouse_y - (mouse_y - y) * new_scale / scale
        scale = new_scale
    end

    if gfx.mouse_down("left") then
        if drag_x then
            x, y = x + mouse_x - drag_x, y + mouse_y - drag_y
        end
        drag_x, drag_y = mouse_x, mouse_y
    else
        drag_x = nil
    end
end

local function label(text, top)
    gfx.text(text, 11, top + 1, 20, 0, 0, 0)
    gfx.text(text, 10, top, 20, 255, 255, 255)
end

gfx.run {
    width = WIDTH,
    height = HEIGHT,
    title = "RASH image viewer",
    update = update,

    draw = function()
        gfx.clear(40, 40, 40)
        local position = string.format("%s  (%d/%d)", files[index], index, #files)
        if image then
            gfx.draw_image(image, x, y, scale)
            label(string.format("%s  %dx%d  %.0f%%  [%s]", position, image.width, image.height,
                scale * 100, converter or image.decoder), 10)
        else
            label(position, 10)
            label(failure, 40)
        end
    end,
}
