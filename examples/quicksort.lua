-- Usage: rash examples/quicksort.lua [COUNT] (default: 100)
local size = 100
if #arg > 0 then
    size = tonumber(arg[1])
    if size then size = math.modf(size) end
end
if not size or size < 1 then
    print("Item count must be a positive integer.")
    os.exit(2)
end

local function quick_sort(items, progress)
    if #items <= 1 then
        return items, progress
    end
    local pivot = items[1]
    local lower, equal, upper = {}, {pivot}, {}
    for index = 2, #items do
        progress = progress + 1
        if progress % 10 == 0 then
            io.write(".")
            io.flush()
        end
        local target = items[index] < pivot and lower or items[index] > pivot and upper or equal
        target[#target + 1] = items[index]
    end
    lower, progress = quick_sort(lower, progress)
    upper, progress = quick_sort(upper, progress)
    for _, value in ipairs(equal) do lower[#lower + 1] = value end
    for _, value in ipairs(upper) do lower[#lower + 1] = value end
    return lower, progress
end

local numbers = {}
for index = 1, size do
    numbers[index] = rash.random(1, 500)
end
print("Generated " .. size .. " random integers:")
print(rash.json_encode(numbers))
io.write("Sorting (one dot per 10 partition steps): ")
io.flush()
local started = rash.timer()
local sorted, progress = quick_sort(numbers, 0)
local elapsed = rash.timer() - started
print()
print(rash.json_encode(sorted))
print(" done (" .. progress .. " steps). Sorted " .. size .. " random integers.")
print(string.format("Elapsed sort time: %.6f seconds.", elapsed))
