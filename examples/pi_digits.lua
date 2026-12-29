#!/usr/bin/env rash
-- Generate PI one digit at a time with an integer spigot algorithm.
local decimal_digits = 30
if #arg > 0 then
    decimal_digits = math.tointeger(tonumber(arg[1]))
    if not decimal_digits then
        error("decimal digit count must be an integer")
    end
end
if decimal_digits < 0 then
    error("decimal digit count must not be negative")
end

local big = rash.bigint
local q, r, t, k, n, l = big(1), big(0), big(1), big(1), big(3), big(3)
local digit_index = 0
while digit_index <= decimal_digits do
    if 4 * q + r - t < n * t then
        if digit_index == 0 then
            io.write("3.")
        else
            io.write(tostring(n))
        end
        io.flush()
        local next_q = 10 * q
        local next_r = 10 * (r - n * t)
        local next_n = (10 * (3 * q + r)) // t - 10 * n
        q, r, n = next_q, next_r, next_n
        digit_index = digit_index + 1
    else
        local next_q = q * k
        local next_r = (2 * q + r) * l
        local next_t = t * l
        local next_n = (q * (7 * k) + 2 + r * l) // (t * l)
        q, r, t, n = next_q, next_r, next_t, next_n
        k, l = k + 1, l + 2
    end
end
print()
