-- Only launch through presets.py: the driver provides an isolated -cfgfile.
-- Inserts the product, records the preset list REAPER offers for it, loads
-- each preset through REAPER's preset API (index 1 to the last, then 0) and
-- records the first N plug-in parameters after each load. presets.py compares them with the product's
-- declared presets.
local C = assert(RAVET_PRESETS)
local log = assert(io.open(C.root .. '/delay-host.log', 'w'))
local function note(s) log:write(s .. '\n'); log:flush() end
local function check(ok, s) if not ok then error(s, 2) end; note('PASS ' .. s) end
local function canonical(s) return s:gsub('\\','/'):gsub('/+$','') end
if canonical(reaper.GetResourcePath()) ~= canonical(C.resource) then
  note('ABORT wrong resource directory ' .. reaper.GetResourcePath()); log:close(); return
end
local function settle(seconds)
  local deadline = reaper.time_precise() + seconds
  while reaper.time_precise() < deadline do coroutine.yield() end
end
local out = assert(io.open(C.root .. '/presets.tsv', 'w'))
local function record(track, fx, label)
  local _, name = reaper.TrackFX_GetPreset(track, fx, '')
  local index, count = reaper.TrackFX_GetPresetIndex(track, fx)
  out:write(string.format('PRESET\t%s\t%s\t%d\t%d\n', label, name, index, count))
  -- VST3 selects factory programs through a program-change parameter
  -- named "Program"; record its normalized value too.
  for i = C.parameters, reaper.TrackFX_GetNumParams(track, fx) - 1 do
    local _, pname = reaper.TrackFX_GetParamName(track, fx, i, '')
    if pname == 'Program' then
      out:write(string.format('PROGRAM\t%s\t%.9f\n', label, reaper.TrackFX_GetParamNormalized(track, fx, i)))
    end
  end
  for i = 0, C.parameters - 1 do
    local _, pname = reaper.TrackFX_GetParamName(track, fx, i, '')
    local value, minimum, maximum = reaper.TrackFX_GetParamEx(track, fx, i)
    local _, text = reaper.TrackFX_GetFormattedParamValue(track, fx, i, '')
    out:write(string.format('PARAM\t%s\t%d\t%s\t%.9g\t%.9g\t%.9g\t%.9f\t%s\n', label, i, pname, value, minimum,
      maximum, reaper.TrackFX_GetParamNormalized(track, fx, i), text))
  end
  out:flush()
end
local function run()
  note('REAPER ' .. reaper.GetAppVersion() .. ' ' .. reaper.GetOS() .. ' format ' .. C.format)
  local chosen
  for i = 0, 100000 do
    local ok, name = reaper.EnumInstalledFX(i); if not ok then break end
    if name:find(C.product, 1, true) then
      note('Candidate ' .. name)
      if name:lower():sub(1, #C.format) == C.format then chosen = name end
    end
  end
  check(chosen, C.product .. ' discovered')
  reaper.InsertTrackAtIndex(0, true)
  local track = reaper.GetTrack(0, 0)
  local fx = reaper.TrackFX_AddByName(track, chosen, false, -1)
  check(fx >= 0, 'instantiated ' .. chosen)
  settle(0.5)
  record(track, fx, 'initial')
  local _, count = reaper.TrackFX_GetPresetIndex(track, fx)
  note('REAPER lists ' .. count .. ' presets')
  if count > 0 then
    -- The first preset on a fresh instance: VST3 ignores selecting the
    -- program that is already current (program 0 at creation).
    check(reaper.TrackFX_SetPresetByIndex(track, fx, 0), 'selected preset index 0 on the fresh instance')
    settle(0.5)
    record(track, fx, 'fresh0')
  end
  -- Then every other preset, and the first again last.
  for n = 1, count do
    local i = n % count
    check(reaper.TrackFX_SetPresetByIndex(track, fx, i), 'selected preset index ' .. i)
    settle(0.5)
    record(track, fx, 'index' .. i)
  end
  out:close()
  -- Save and reopen so the project is clean and quitting asks nothing.
  reaper.Main_SaveProjectEx(0, C.root .. '/presets.rpp', 0)
  reaper.Main_openProject('noprompt:' .. C.root .. '/presets.rpp')
  note('DONE PASS presets listed and loaded')
end
local co = coroutine.create(run)
local function step()
  local ok, err = coroutine.resume(co)
  if not ok then note('FAIL ' .. tostring(err)); note('DONE FAIL'); log:close(); return end
  if coroutine.status(co) ~= 'dead' then reaper.defer(step); return end
  log:close()
  if C.quit then reaper.defer(function() reaper.Main_OnCommand(40004, 0) end) end
end
step()
