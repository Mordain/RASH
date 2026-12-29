-- Live local-time clock for ANSI terminals.
local DEFAULT_WIDTH, DEFAULT_HEIGHT = 80, 24
local MAX_CELLS = 1000000

local function render(width, height, time, terminal)
    if width * height > MAX_CELLS then error("terminal is too large to draw the clock") end
    local face_height = height - 1
    local face = {}
    for y = 1, face_height do
        local row = {}
        for x = 1, width do row[x] = " " end
        face[y] = row
    end

    local cx = (width + 1) // 2
    local cy = (face_height + 1) // 2
    -- Terminal character cells are approximately twice as tall as they are wide.
    local radius = math.min((width - 3) // 4, (face_height - 3) // 2)
    local function put(x, y, char)
        x, y = math.floor(x + 0.5), math.floor(y + 0.5)
        if y >= 1 and y <= face_height and x >= 1 and x <= width then
            face[y][x] = char
        end
    end
    local function point(angle, distance, char)
        put(cx + 2 * math.sin(angle) * distance, cy - math.cos(angle) * distance, char)
    end
    local function hand(angle, length, char)
        local steps = math.max(1, math.ceil(length * 4))
        for step = 1, steps do point(angle, length * step / steps, char) end
    end

    if radius >= 2 then
        for step = 0, math.max(60, radius * 12) - 1 do
            point(2 * math.pi * step / math.max(60, radius * 12), radius, ".")
        end
        for hour = 1, 12 do
            point(2 * math.pi * hour / 12, radius - 1, hour % 3 == 0 and "+" or ":")
        end
        for _, label in ipairs({{12, "12"}, {3, "3"}, {6, "6"}, {9, "9"}}) do
            local angle = 2 * math.pi * label[1] / 12
            local x = math.floor(cx + 2 * math.sin(angle) * (radius - 2) + 0.5)
            local y = math.floor(cy - math.cos(angle) * (radius - 2) + 0.5)
            for index = 1, #label[2] do put(x + index - 1, y, label[2]:sub(index, index)) end
        end
        local seconds = time.sec
        local minutes = time.min + seconds / 60
        local hours = time.hour % 12 + minutes / 60
        hand(2 * math.pi * hours / 12, radius * 0.50, "#")
        hand(2 * math.pi * minutes / 60, radius * 0.70, "+")
        hand(2 * math.pi * seconds / 60, radius * 0.85, "*")
        put(cx, cy, "@")
    end

    local output = {}
    if terminal then output[#output + 1] = "\27[2J" end
    for y = 1, face_height do
        if terminal then output[#output + 1] = string.format("\27[%d;1H", y) end
        output[#output + 1] = table.concat(face[y])
        if not terminal then output[#output + 1] = "\n" end
    end
    local text = string.format("%02d:%02d:%02d", time.hour, time.min, time.sec)
    if terminal then
        text = text .. "  Ctrl+C to exit"
        output[#output + 1] = string.format("\27[%d;1H\27[2K", height)
    end
    output[#output + 1] = text:sub(1, width)
    if not terminal then output[#output + 1] = "\n" end
    assert(io.write(table.concat(output)))
    assert(io.flush())
end

local width, height = rash.terminal_size()
local terminal = width ~= nil and height ~= nil
if terminal then rash.enable_ansi() end
local previous_time, previous_width, previous_height
repeat
    if not terminal then width, height = DEFAULT_WIDTH, DEFAULT_HEIGHT end
    local now = os.time()
    if now ~= previous_time or width ~= previous_width or height ~= previous_height then
        render(width, height, os.date("*t", now), terminal)
        previous_time, previous_width, previous_height = now, width, height
    end
    if terminal then
        rash.sleep(0.25)
        width, height = rash.terminal_size()
    end
until not terminal or not width or not height
