-- Usage: rash examples/sieve.lua [LIMIT] (default: 10000)
if #arg > 1 then
    print("Usage: rash examples/sieve.lua [LIMIT]")
    os.exit(2)
end
local limit = 10000
if #arg == 1 then
    if not arg[1]:match("^%d+$") then
        print("LIMIT must be a non-negative integer.")
        os.exit(2)
    end
    limit = math.tointeger(tonumber(arg[1]))
    if not limit then
        print("LIMIT must be a non-negative integer.")
        os.exit(2)
    end
end

local started = rash.timer()
local is_prime = {}
for value = 2, limit do is_prime[value] = true end
local factor = 2
while factor * factor <= limit do
    if is_prime[factor] then
        for multiple = factor * factor, limit, factor do is_prime[multiple] = false end
    end
    factor = factor + 1
end

local prime_count, composite_count, largest = 0, 0, nil
for value = 2, limit do
    if is_prime[value] then
        prime_count, largest = prime_count + 1, value
    else
        composite_count = composite_count + 1
    end
end
local elapsed = rash.timer() - started
print("Preview: P=prime, .=composite, 1=neither")
local preview = {}
for value = 1, limit do
    preview[#preview + 1] = is_prime[value] and "P" or value == 1 and "1" or "."
    if value % 100 == 0 then
        print(table.concat(preview))
        preview = {}
    end
end
if #preview > 0 then print(table.concat(preview)) end
print("Sieve indexes initialized: 0 through " .. limit .. ". Integer range processed: 1 through " .. limit)
print("Prime numbers found: " .. prime_count .. ". Composite numbers identified: " .. composite_count
    .. ". Neither prime nor composite: " .. (limit >= 1 and 1 or 0))
print("Largest prime found: " .. (largest or "N/A"))
print(string.format("Total elapsed execution time: %.6f seconds", elapsed))
