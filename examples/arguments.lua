#!/usr/bin/env rash
print("Argument count: " .. #arg)
for _, argument in ipairs(arg) do
    print(argument)
end
