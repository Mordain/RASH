local archive = "../project_" .. os.date("%Y-%m-%d-%H%M%S") .. ".tar.gz"
os.exit(rash.run("tar c -zv -f " .. archive .. " *"))
