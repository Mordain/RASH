-- Usage: rash examples/regex_files.lua REGEX [FOLDER] [--recursive|-r]
if #arg == 0 then
    print("Usage: rash examples/regex_files.lua REGEX [FOLDER] [--recursive|-r]")
    os.exit(2)
end

local pattern, folder, recursive = arg[1], ".", false
for index = 2, #arg do
    local argument = arg[index]
    if argument:lower() == "--recursive" or argument:lower() == "-r" then
        recursive = true
    else
        folder = argument
    end
end

local found = false
for _, path in ipairs(rash.list_files(folder, recursive)) do
    local info = rash.file_info(path)
    if rash.match(pattern, info.name) then
        print(info.path)
        found = true
    end
end
if not found then
    print("No files matched.")
end
