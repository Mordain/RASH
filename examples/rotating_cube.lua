-- A rotating cube drawn with raylib.
-- Needs raylib 5 (raylib.dll next to rash, on PATH, or named by RASH_RAYLIB).
-- Close the window or press Escape to quit.

local gfx = assert(rash and rash.gfx, "this example must be run by RASH")

local angle = 0

gfx.run {
    width = 800,
    height = 600,
    title = "RASH rotating cube",
    fps = 60,

    update = function(dt)
        angle = (angle + 45 * dt) % 720 -- degrees
    end,

    draw = function()
        gfx.clear(20, 20, 30)
        gfx.cube {
            size = 2,
            rotation = { angle / 2, angle, 0 },
            faces = {
                { 230, 41, 55 },  -- front
                { 255, 161, 0 },  -- back
                { 0, 121, 241 },  -- left
                { 0, 158, 47 },   -- right
                { 253, 249, 0 },  -- top
                { 200, 122, 255 }, -- bottom
            },
            edges = { 255, 255, 255 },
        }
        gfx.text("Press Escape to quit", 10, 10, 20, 200, 200, 200)
    end,
}
