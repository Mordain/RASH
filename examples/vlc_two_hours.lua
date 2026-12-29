-- If VLC is not on PATH, set VLC_EXECUTABLE to its full path before running.
local vlc = os.getenv("VLC_EXECUTABLE")
if not vlc or vlc == "" then
    vlc = rash.which("vlc") or rash.which("vlc.exe") or rash.which("VLC")
end
if not vlc then
    print("VLC was not found. Add it to PATH or set VLC_EXECUTABLE.")
    os.exit(1)
end

print("Starting VLC...")
local pid = rash.spawn(vlc)
print("VLC will be stopped in two hours.")
rash.sleep(7200)
rash.terminate(pid)
