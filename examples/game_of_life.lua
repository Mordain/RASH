-- Conway Game of Life for ANSI/VT100 terminals.
local DEFAULT_WIDTH, DEFAULT_HEIGHT, MAX_CELLS = 78, 20, 1000000

local function lines(text)
    text = text:gsub("\r\n", "\n"):gsub("\r", "\n")
    if text == "" then return {} end
    if text:sub(-1) == "\n" then text = text:sub(1, -2) end
    local result = {}
    for line in (text .. "\n"):gmatch("(.-)\n") do result[#result + 1] = line end
    return result
end

local function read_text(path)
    local file, err = io.open(path, "rb")
    if not file then error("cannot read " .. path .. ": " .. err) end
    local text, read_error = file:read("*a")
    local closed, close_error = file:close()
    if not text then error("cannot read " .. path .. ": " .. read_error) end
    if not closed then error("cannot close " .. path .. ": " .. close_error) end
    return text
end

local function trim(text)
    return (text:gsub("^%s+", ""):gsub("%s+$", ""))
end

local function new_field(size, value)
    local field = {}
    for index = 0, size - 1 do field[index] = value end
    return field
end

local function count_living(field, total)
    local count = 0
    for index = 0, total - 1 do
        if field[index] then count = count + 1 end
    end
    return count
end

local function same_field(left, right, total)
    for index = 0, total - 1 do
        if left[index] ~= right[index] then return false end
    end
    return true
end

local function life_step(current, output, counts, width, height)
    for y = 0, height - 1 do
        for x = 0, width - 1 do
            local index = y * width + x
            if current[index] then
                for dy = -1, 1 do
                    for dx = -1, 1 do
                        local nx, ny = x + dx, y + dy
                        if (dx ~= 0 or dy ~= 0) and nx >= 0 and nx < width and ny >= 0 and ny < height then
                            local neighbor = ny * width + nx
                            counts[neighbor] = counts[neighbor] + 1
                        end
                    end
                end
            end
        end
    end
    for index = 0, width * height - 1 do
        local neighbors = counts[index]
        output[index] = neighbors == 3 or (current[index] and neighbors == 2)
        counts[index] = 0
    end
end

local function parse_rle(path)
    local header, data_lines, name = "", {}, ""
    local placement_x, placement_y = nil, nil
    for _, line in ipairs(lines(read_text(path))) do
        if header == "" then
            if line == "" then
            elseif line:sub(1, 1) == "#" then
                if line:match("^#[Nn]") then
                    name = trim(line:sub(3))
                elseif line:match("^#[PpRr]%s+") then
                    local x, y = line:sub(3):match("^%s*(%S+)%s+(%S+)%s*$")
                    if not x then error("malformed RLE placement metadata") end
                    placement_x, placement_y = tonumber(x), tonumber(y)
                    if not placement_x or not placement_y then
                        error("malformed RLE placement metadata")
                    end
                    placement_x, placement_y = math.modf(placement_x), math.modf(placement_y)
                end
            else
                header = line
            end
        elseif line ~= "" and line:sub(1, 1) ~= "#" then
            data_lines[#data_lines + 1] = line
        end
    end
    if header == "" then error("RLE file is missing its header") end
    local width, height, rule = 0, 0, "B3/S23"
    for part in (header .. ","):gmatch("(.-),") do
        local key, value = part:match("^(.-)=(.*)$")
        if not key then error("malformed RLE header field") end
        key, value = trim(key):lower(), trim(value)
        if key == "x" or key == "y" then
            if not value:match("^%d+$") then error("invalid RLE " .. (key == "x" and "width" or "height")) end
            local number = math.tointeger(tonumber(value))
            if not number then error("invalid or oversized RLE pattern dimensions") end
            if key == "x" then width = number else height = number end
        elseif key == "rule" then
            rule = value:upper():gsub(" ", "")
        else
            error("unsupported RLE header field")
        end
    end
    if rule ~= "B3/S23" then error("unsupported RLE rule: " .. rule) end
    if width < 1 or height < 1 or width > MAX_CELLS // height then
        error("invalid or oversized RLE pattern dimensions")
    end
    local pattern = new_field(width * height, false)
    local column, row, count_text, terminated = 0, 0, "", false
    local data = table.concat(data_lines)
    for cursor = 1, #data do
        local token = data:sub(cursor, cursor)
        if token:match("^%d$") then
            count_text = count_text .. token
        elseif token:match("^%s$") then
        elseif token == "!" then
            if count_text ~= "" then error("run count cannot precede the RLE terminator") end
            terminated = true
            break
        else
            local run = count_text == "" and 1 or tonumber(count_text)
            if not run or run < 1 then error("RLE run lengths must be positive") end
            if token:lower() == "b" or token:lower() == "o" then
                if row >= height or run > width - column then
                    error("RLE row exceeds declared pattern dimensions")
                end
                if token:lower() == "o" then
                    for offset = 0, run - 1 do pattern[row * width + column + offset] = true end
                end
                column = column + run
            elseif token == "$" then
                if run > height - row then error("RLE pattern exceeds declared height") end
                row, column = row + run, 0
            else
                error("invalid RLE token: " .. token)
            end
            count_text = ""
        end
    end
    if not terminated then error("RLE pattern is missing its ! terminator") end
    return {width = width, height = height, cells = pattern, name = name, format = "RLE",
        x = placement_x, y = placement_y}
end

local function parse_cells(path)
    local rows, name, width = {}, "", 0
    for _, line in ipairs(lines(read_text(path))) do
        if line:sub(1, 1) == "!" then
            if line:lower():match("^!name%s*:") then
                name = trim(line:match("^[^:]*:(.*)$"))
            end
        else
            rows[#rows + 1] = line
            width = math.max(width, #line)
        end
    end
    local height = #rows
    if width < 1 or height < 1 or width > MAX_CELLS // height then
        error("invalid or oversized plaintext pattern dimensions")
    end
    local pattern = new_field(width * height, false)
    for y = 0, height - 1 do
        local line = rows[y + 1]
        for x = 0, #line - 1 do
            local char = line:sub(x + 1, x + 1)
            if char == "O" then
                pattern[y * width + x] = true
            elseif char ~= "." then
                error("invalid .cells character: " .. char)
            end
        end
    end
    return {width = width, height = height, cells = pattern, name = name, format = "cells"}
end

local function load_pattern(path)
    local extension = path:lower():match("%.([^.]*)$")
    if not extension then error("pattern file must use .rle or .cells") end
    if extension == "rle" then return parse_rle(path) end
    if extension == "cells" then return parse_cells(path) end
    error("unsupported pattern file extension: ." .. extension)
end

local function place_pattern(field, width, height, pattern, requested_x, requested_y, path)
    local x = requested_x ~= false and requested_x or pattern.x or (width - pattern.width) // 2
    local y = requested_y ~= false and requested_y or pattern.y or (height - pattern.height) // 2
    if pattern.width > width or pattern.height > height then
        error("pattern dimensions " .. pattern.width .. "x" .. pattern.height
            .. " exceed field dimensions " .. width .. "x" .. height)
    end
    if x < 0 or y < 0 then error("pattern placement offsets must be non-negative") end
    if x + pattern.width > width or y + pattern.height > height then
        error("pattern at offset (" .. x .. "," .. y .. ") does not fit field " .. width .. "x" .. height)
    end
    for py = 0, pattern.height - 1 do
        for px = 0, pattern.width - 1 do
            if pattern.cells[py * pattern.width + px] then
                field[(y + py) * width + x + px] = true
            end
        end
    end
    local name = pattern.name == "" and "(unnamed)" or pattern.name
    return "File: " .. path .. " | Name: " .. name .. " | Format: " .. pattern.format
        .. " | Pattern: " .. pattern.width .. "x" .. pattern.height .. " | Offset: (" .. x .. "," .. y
        .. ") | Initial living: " .. count_living(pattern.cells, pattern.width * pattern.height)
end

local function status_line(text, columns)
    if not columns then return text end
    text = text:gsub("[%c]", " ")
    if #text <= columns then return text end
    local last = columns
    while last > 0 do
        local next_byte = text:byte(last + 1)
        if next_byte < 128 or next_byte >= 192 then break end
        last = last - 1
    end
    return text:sub(1, last)
end

local function frame(field, width, height, generation, living, elapsed, info, event, columns)
    local output = {"\27[2J\27[H"}
    local newline = columns and "\r\n" or "\n"
    for y = 0, height - 1 do
        for x = 0, width - 1 do
            output[#output + 1] = field[y * width + x] and "@" or " "
        end
        output[#output + 1] = "\27[0m" .. newline
    end
    local summary = string.format("Generation: %d | Alive: %d | Dead: %d | Total: %d | Elapsed: %.2fs",
        generation, living, width * height - living, width * height, elapsed)
    output[#output + 1] = "\27[0m" .. status_line(summary, columns) .. newline
    if info ~= "" then output[#output + 1] = status_line(info, columns) .. newline end
    if event ~= "" then output[#output + 1] = status_line(event, columns) .. newline end
    io.write(table.concat(output))
    io.flush()
end

local specifications = {
    {"width", "-w", "--width", "int", false},
    {"height", "-H", "--height", "int", false},
    {"delay", "-d", "--delay", "int", 0},
    {"generations", "-g", "--generations", "int", -1},
    {"density", "-p", "--density", "int", 25},
    {"seed", "-s", "--seed", "int", false},
    {"file", "-f", "--file", "str", ""},
    {"offset_x", "-x", "--offset-x", "int", false},
    {"offset_y", "-y", "--offset-y", "int", false},
    {"no_stability", "-n", "--no-stability-check", "flag", false},
}
local option_kinds = {}
for _, specification in ipairs(specifications) do
    option_kinds[specification[2]], option_kinds[specification[3]] = specification[4], specification[4]
end
local arguments, positional_file, file_option = {}, nil, false
local index, positional_only = 1, false
while index <= #arg do
    local argument = arg[index]
    if argument == "--" and not positional_only then
        positional_only = true
    elseif not positional_only and argument:sub(1, 1) == "-" then
        local spelling = argument:match("^([^=]+)")
        local kind = option_kinds[spelling]
        if spelling == "-f" or spelling == "--file" then file_option = true end
        arguments[#arguments + 1] = argument
        if kind and kind ~= "flag" and not argument:find("=", 1, true) and index < #arg then
            index = index + 1
            arguments[#arguments + 1] = arg[index]
        end
    else
        if positional_file then error("only one pattern file may be specified") end
        positional_file = argument
    end
    index = index + 1
end
if positional_file and file_option then error("specify the pattern file either as an argument or with -f, not both") end
if positional_file == "" then error("pattern file path must not be empty") end
local options = rash.parse_options(arguments, specifications)
if positional_file then options.file = positional_file end
local columns, rows
if options.width == false or options.height == false then
    columns, rows = rash.terminal_size()
end
local width = options.width or columns or DEFAULT_WIDTH
local reserved_rows = options.file ~= "" and 4 or 3
local height = options.height or (rows and math.max(1, rows - reserved_rows)) or DEFAULT_HEIGHT
if width < 1 or height < 1 then
    print("Width and height must be positive.")
    os.exit(2)
end
if width > 10000 or height > 10000 or width > MAX_CELLS // height then
    print("Field exceeds the implementation limit of 1000000 cells.")
    os.exit(2)
end
if options.delay < 0 or options.generations < -1 then
    print("Delay must be non-negative and generations must be non-negative.")
    os.exit(2)
end
if options.density < 0 or options.density > 100 then
    print("Density must be between 0 and 100.")
    os.exit(2)
end
if options.offset_x ~= false and options.offset_x < 0 then
    print("X offset must be non-negative.")
    os.exit(2)
end
if options.offset_y ~= false and options.offset_y < 0 then
    print("Y offset must be non-negative.")
    os.exit(2)
end

local pattern
if options.file ~= "" then
    pattern = load_pattern(options.file)
    if options.width == false then
        local x = options.offset_x ~= false and options.offset_x or pattern.x or 0
        if x > 10000 then
            print("Field exceeds the implementation limit of 1000000 cells.")
            os.exit(2)
        end
        width = math.max(width, pattern.width + math.max(x, 0))
    end
    if options.height == false then
        local y = options.offset_y ~= false and options.offset_y or pattern.y or 0
        if y > 10000 then
            print("Field exceeds the implementation limit of 1000000 cells.")
            os.exit(2)
        end
        height = math.max(height, pattern.height + math.max(y, 0))
    end
    if width > 10000 or height > 10000 or width > MAX_CELLS // height then
        print("Field exceeds the implementation limit of 1000000 cells.")
        os.exit(2)
    end
end

local total = width * height
local current, previous, next_field = new_field(total, false), new_field(total, false), new_field(total, false)
local counts, info = new_field(total, 0), ""
if pattern then
    info = place_pattern(current, width, height, pattern, options.offset_x, options.offset_y, options.file)
else
    if options.seed ~= false then rash.seed_random(options.seed) end
    for index = 0, total - 1 do current[index] = rash.random(1, 100) <= options.density end
end
local generation, living, started = 0, count_living(current, total), rash.timer()
local reason = ""
local have_previous = false
rash.enable_ansi()
frame(current, width, height, generation, living, rash.timer() - started, info, "", columns)
if options.generations == 0 then reason = "GENERATION LIMIT REACHED" end

while reason == "" do
    life_step(current, next_field, counts, width, height)
    local stable = not options.no_stability and same_field(next_field, current, total)
    local oscillating = not options.no_stability and have_previous and not stable
        and same_field(next_field, previous, total)
    previous, current, next_field = current, next_field, previous
    generation, living = generation + 1, count_living(current, total)
    local event = ""
    if stable then
        reason, event = "STABLE (Period 1)", "STABLE: No changes between generations"
    elseif oscillating then
        reason, event = "OSCILLATION (Period 2)", "OSCILLATION DETECTED: Period 2"
    elseif options.generations >= 0 and generation >= options.generations then
        reason = "GENERATION LIMIT REACHED"
    end
    frame(current, width, height, generation, living, rash.timer() - started, info, event, columns)
    have_previous = true
    if reason == "" and options.delay > 0 then rash.sleep(options.delay / 1000) end
end
io.write("\27[0m\27[?25h\n")
print("Final generation: " .. generation)
print("Living cells: " .. living)
print("Dead cells: " .. (total - living))
print("Total cells: " .. total)
print(string.format("Elapsed time: %.6f seconds", rash.timer() - started))
print("Termination reason: " .. reason)
