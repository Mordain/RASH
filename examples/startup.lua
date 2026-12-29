#!/usr/bin/env rash

rash.run("@run examples/quicksort.lua 50")
print()
rash.run("@run examples/pi_digits.lua 75")
print()
rash.run("@run examples/bsp_dungeon.lua -W 78 -H 30")
print()
rash.run("@run examples/sieve.lua 100")
print()
rash.run("@status")
rash.run("@config")
print()
