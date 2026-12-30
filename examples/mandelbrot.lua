-- Interactive Mandelbrot zoomer drawn with raylib.
-- Needs raylib 5 (raylib.dll next to rash, on PATH, or named by RASH_RAYLIB).
--
--   mouse wheel        zoom in or out around the pointer
--   left/right click   zoom in/out and centre on the pointer
--   arrow keys         pan (left, right) and change detail (up, down)
--   R                  reset the view
--   Escape             quit

local gfx = assert(rash and rash.gfx, "this example must be run by RASH")

local WIDTH, HEIGHT = 800, 600
local FRAME_BUDGET = 0.025 -- seconds of rendering per frame

local centre_x, centre_y, scale -- scale is plane units per pixel
local max_iterations
local palette
local rows = {}
local step, next_y -- progressive pass: block size and next row
local pixels, dirty

local blank = string.rep("\0", WIDTH * 3)
for y = 1, HEIGHT do
    rows[y] = blank
end

local function build_palette()
    palette = {}
    for i = 0, max_iterations - 1 do
        local t = math.sqrt(i / 64) * 2 * math.pi
        palette[i] = string.char(
            math.floor(127.5 - 127.5 * math.cos(t)),
            math.floor(127.5 - 127.5 * math.cos(t * 1.3 + 0.4)),
            math.floor(127.5 - 127.5 * math.cos(t * 1.7 + 1.1)))
    end
    palette[max_iterations] = "\0\0\0"
end

local function restart()
    step, next_y = 8, 0
end

local function reset()
    centre_x, centre_y, scale = -0.5, 0, 3.5 / WIDTH
    max_iterations = 200
    build_palette()
    restart()
end

local function iterations(cx, cy)
    -- Points in the main cardioid and the period-2 bulb never escape.
    local q = (cx - 0.25) ^ 2 + cy * cy
    if q * (q + cx - 0.25) <= 0.25 * cy * cy or (cx + 1) ^ 2 + cy * cy <= 0.0625 then
        return max_iterations
    end
    local x, y, x2, y2, n = 0, 0, 0, 0, 0
    while n < max_iterations and x2 + y2 <= 4 do
        y = 2 * x * y + cy
        x = x2 - y2 + cx
        x2, y2 = x * x, y * y
        n = n + 1
    end
    return n
end

local function render_row(y)
    local parts = {}
    local cy = centre_y + (y - HEIGHT / 2) * scale
    for x = 0, WIDTH - 1, step do
        local cx = centre_x + (x - WIDTH / 2) * scale
        parts[#parts + 1] = string.rep(palette[iterations(cx, cy)], step)
    end
    local row = table.concat(parts)
    for offset = 1, step do
        rows[y + offset] = row
    end
end

-- Zoom by `factor`, keeping the point under screen position (x, y) fixed.
local function zoom(factor, x, y)
    local new_scale = math.min(math.max(scale / factor, 1e-16), 8 / WIDTH)
    centre_x = centre_x + (x - WIDTH / 2) * (scale - new_scale)
    centre_y = centre_y + (y - HEIGHT / 2) * (scale - new_scale)
    scale = new_scale
    restart()
end

local function handle_input()
    local x, y = gfx.mouse()
    local wheel = gfx.wheel()
    if wheel ~= 0 then
        zoom(1.5 ^ wheel, x, y)
    end

    local factor = gfx.mouse_pressed("left") and 2 or gfx.mouse_pressed("right") and 0.5
    if factor then
        centre_x = centre_x + (x - WIDTH / 2) * scale
        centre_y = centre_y + (y - HEIGHT / 2) * scale
        zoom(factor, WIDTH / 2, HEIGHT / 2)
    end

    local pan = (gfx.key_pressed("right") and 1 or 0) - (gfx.key_pressed("left") and 1 or 0)
    if pan ~= 0 then
        centre_x = centre_x + pan * WIDTH / 8 * scale
        restart()
    end

    local detail = gfx.key_pressed("up") and 2 or gfx.key_pressed("down") and 0.5
    if detail then
        max_iterations = math.floor(math.min(math.max(max_iterations * detail, 50), 6400))
        build_palette()
        restart()
    end

    if gfx.key_pressed("r") then
        reset()
    end
end

local function label(text, y, size)
    gfx.text(text, 11, y + 1, size, 0, 0, 0)
    gfx.text(text, 10, y, size, 255, 255, 255)
end

reset()

gfx.run {
    width = WIDTH,
    height = HEIGHT,
    title = "RASH Mandelbrot zoomer",

    update = function()
        handle_input()
        local deadline = os.clock() + FRAME_BUDGET
        while step >= 1 and os.clock() < deadline do
            render_row(next_y)
            dirty = true
            next_y = next_y + step
            if next_y >= HEIGHT then
                step, next_y = step // 2, 0
            end
        end
    end,

    draw = function()
        if dirty or not pixels then
            pixels, dirty = table.concat(rows), false
        end
        gfx.image(pixels, WIDTH, HEIGHT)
        local status = string.format("zoom %.3gx   iterations %d%s",
            3.5 / WIDTH / scale, max_iterations, step >= 1 and "   rendering..." or "")
        label(status, 10, 20)
        label("Wheel/click: zoom   Arrows: pan/detail   R: reset", HEIGHT - 24, 16)
    end,
}
