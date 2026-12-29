-- Recursive Binary Space Partitioning dungeon generator.
local DEFAULT_WIDTH, DEFAULT_HEIGHT, DEFAULT_MIN_SIZE = 60, 20, 8
local MIN_DIMENSION, MAX_CELLS = 5, 1000000

local function print_help()
    print("Usage: rash examples/bsp_dungeon.lua [options]")
    print("  -W, --width N       Dungeon width (default: 60)")
    print("  -H, --height N      Dungeon height (default: 20)")
    print("  -m, --min-size N    Minimum partition size (default: 8)")
    print("  -s, --seed N        Random seed (default: random)")
    print("  -h, --help          Show this help")
end

local function build_bsp(x, y, width, height, minimum)
    local node = {x = x, y = y, width = width, height = height}
    local vertical, horizontal = width // 2 >= minimum, height // 2 >= minimum
    if vertical and horizontal then
        if rash.random(0, 1) == 0 then horizontal = false else vertical = false end
    end
    if vertical then
        local split = rash.random(minimum, width - minimum)
        node.left = build_bsp(x, y, split, height, minimum)
        node.right = build_bsp(x + split, y, width - split, height, minimum)
    elseif horizontal then
        local split = rash.random(minimum, height - minimum)
        node.left = build_bsp(x, y, width, split, minimum)
        node.right = build_bsp(x, y + split, width, height - split, minimum)
    end
    return node
end

local function carve_corridor_line(dungeon, width, x1, y1, x2, y2)
    local x, y = x1, y1
    local function carve()
        local index = y * width + x
        if dungeon[index] == " " then dungeon[index] = "+" end
    end
    while x ~= x2 do
        carve()
        x = x + (x < x2 and 1 or -1)
    end
    while y ~= y2 do
        carve()
        y = y + (y < y2 and 1 or -1)
    end
    carve()
end

local function connect_anchors(dungeon, width, first, second)
    if rash.random(0, 1) == 0 then
        carve_corridor_line(dungeon, width, first[1], first[2], second[1], first[2])
        carve_corridor_line(dungeon, width, second[1], first[2], second[1], second[2])
    else
        carve_corridor_line(dungeon, width, first[1], first[2], first[1], second[2])
        carve_corridor_line(dungeon, width, first[1], second[2], second[1], second[2])
    end
end

local function carve_rooms_and_connect(node, dungeon, width)
    if not node.left then
        local room_width = rash.random(3, node.width - 2)
        local room_height = rash.random(3, node.height - 2)
        local room_x = rash.random(node.x + 1, node.x + node.width - room_width - 1)
        local room_y = rash.random(node.y + 1, node.y + node.height - room_height - 1)
        for y = room_y, room_y + room_height - 1 do
            for x = room_x, room_x + room_width - 1 do
                dungeon[y * width + x] = "."
            end
        end
        return {room_x + room_width // 2, room_y + room_height // 2}
    end
    local left = carve_rooms_and_connect(node.left, dungeon, width)
    local right = carve_rooms_and_connect(node.right, dungeon, width)
    connect_anchors(dungeon, width, left, right)
    return left
end

for _, argument in ipairs(arg) do
    if argument == "-h" or argument == "--help" then
        print_help()
        os.exit(0)
    end
end

local options = rash.parse_options(arg, {
    {"width", "-W", "--width", "int", DEFAULT_WIDTH},
    {"height", "-H", "--height", "int", DEFAULT_HEIGHT},
    {"min_size", "-m", "--min-size", "int", DEFAULT_MIN_SIZE},
    {"seed", "-s", "--seed", "int", false},
})
local width, height, minimum = options.width, options.height, options.min_size
if width < MIN_DIMENSION or height < MIN_DIMENSION then
    print("Width and height must each be at least " .. MIN_DIMENSION .. ".")
    os.exit(2)
end
if minimum < MIN_DIMENSION then
    print("Minimum partition size must be at least " .. MIN_DIMENSION .. ".")
    os.exit(2)
end
if width > MAX_CELLS // height then
    print("Dungeon exceeds the implementation limit of 1000000 cells.")
    os.exit(2)
end
if options.seed ~= false then rash.seed_random(options.seed) end

local dungeon = {}
for index = 0, width * height - 1 do dungeon[index] = " " end
local root = build_bsp(0, 0, width, height, minimum)
carve_rooms_and_connect(root, dungeon, width)
for y = 0, height - 1 do
    local row = {}
    for x = 0, width - 1 do
        row[#row + 1] = (y == 0 or y == height - 1) and "-"
            or (x == 0 or x == width - 1) and "|" or dungeon[y * width + x]
    end
    print(table.concat(row))
end
