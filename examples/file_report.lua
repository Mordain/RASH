-- Usage: rash examples/file_report.lua [FOLDER] [--recursive|-r]
local folder, recursive = ".", false
for _, argument in ipairs(arg) do
    if argument:lower() == "--recursive" or argument:lower() == "-r" then
        recursive = true
    else
        folder = argument
    end
end

print("Name\tPath\tSize (bytes)\tAttributes\tModified")
for _, path in ipairs(rash.list_files(folder, recursive)) do
    local info = rash.file_info(path)
    print(table.concat({info.name, info.path, tostring(info.size), info.attributes, info.modified}, "\t"))
end
