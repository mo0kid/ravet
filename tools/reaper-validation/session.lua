-- Only launch through session.py: the driver provides an isolated -cfgfile.
-- Phase "create" inserts the product, moves every plug-in parameter to a
-- non-default value, records what REAPER reads back, saves the project and
-- quits. Phase "reopen" runs in a new REAPER process with a new resource
-- directory, opens that project and records the same readings, so the driver
-- can compare them. Both phases also record the plug-in's saved state lines
-- from the track chunk.
local C = assert(RAVET_SESSION)
local log = assert(io.open(C.root .. '/delay-host.log', 'w'))
local function note(s) log:write(s .. '\n'); log:flush() end
local function check(ok, s) if not ok then error(s, 2) end; note('PASS ' .. s) end
local function canonical(s) return s:gsub('\\','/'):gsub('/+$','') end
if canonical(reaper.GetResourcePath()) ~= canonical(C.resource) then
  note('ABORT wrong resource directory ' .. reaper.GetResourcePath()); log:close(); return
end
-- REAPER appends its own Bypass, Wet and Delta controls after the plug-in's.
local WRAPPER = {Bypass = true, Wet = true, Delta = true}
local function plugin_parameters(track, fx)
  if C.parameters then return C.parameters - 1 end
  local count = reaper.TrackFX_GetNumParams(track, fx)
  local last = count - 1
  for _ = 1, 3 do
    local _, name = reaper.TrackFX_GetParamName(track, fx, last, '')
    if WRAPPER[name] then last = last - 1 end
  end
  return last
end
local function settle(seconds)
  local deadline = reaper.time_precise() + seconds
  while reaper.time_precise() < deadline do coroutine.yield() end
end
local function record(track, fx, file)
  local out = assert(io.open(C.root .. '/' .. file, 'w'))
  for i = 0, plugin_parameters(track, fx) do
    local _, name = reaper.TrackFX_GetParamName(track, fx, i, '')
    local _, text = reaper.TrackFX_GetFormattedParamValue(track, fx, i, '')
    out:write(string.format('%d\t%s\t%.9f\t%s\n', i, name, reaper.TrackFX_GetParamNormalized(track, fx, i), text))
  end
  out:close()
  -- The plug-in's saved state: the lines of its FX block in the track chunk
  -- after the header line, up to the block's end.
  local _, chunk = reaper.GetTrackStateChunk(track, '', false)
  local state, inside = {}, false
  for line in chunk:gmatch('[^\n]+') do
    local trimmed = line:gsub('^%s+', '')
    if inside then
      if trimmed == '>' then break end
      state[#state + 1] = trimmed
    elseif trimmed:match('^<' .. C.chunk_tag .. ' ') then
      inside = true
    end
  end
  local chunk_file = assert(io.open(C.root .. '/' .. file:gsub('%.tsv$', '-state.txt'), 'w'))
  chunk_file:write(table.concat(state, '\n') .. '\n')
  chunk_file:close()
  check(#state > 0, 'plug-in state lines found in the track chunk (' .. #state .. ')')
end
local function run()
  note('REAPER ' .. reaper.GetAppVersion() .. ' ' .. reaper.GetOS() .. ' format ' .. C.format .. ' phase ' .. C.phase)
  if C.phase == 'create' then
    check(reaper.CountTracks(0) == 0, 'fresh project')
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
    record(track, fx, 'defaults.tsv')
    -- Move each parameter to whichever of 0.25 and 0.75 is further from its
    -- default (stepped parameters snap to their nearest step), and flip
    -- toggles between 0 and 1.
    for i = 0, plugin_parameters(track, fx) do
      local _, name = reaper.TrackFX_GetParamName(track, fx, i, '')
      local skip = false
      for _, s in ipairs(C.skip) do if s == name then skip = true end end
      if not skip then
        local current = reaper.TrackFX_GetParamNormalized(track, fx, i)
        local _, _, _, _, toggle = reaper.TrackFX_GetParameterStepSizes(track, fx, i)
        local target = current < 0.5 and 0.75 or 0.25
        if toggle then target = current < 0.5 and 1 or 0 end
        reaper.TrackFX_SetParamNormalized(track, fx, i, target)
      end
    end
    settle(1.0)
    record(track, fx, 'edited.tsv')
    reaper.Main_SaveProjectEx(0, C.project, 0)
    check(reaper.file_exists(C.project), 'saved ' .. C.project)
    -- Saving to a path does not make the open project clean; opening the
    -- saved file does, so quitting asks nothing.
    reaper.Main_openProject('noprompt:' .. C.project)
  else
    reaper.Main_openProject('noprompt:' .. C.project)
    local track = reaper.GetTrack(0, 0)
    check(track ~= nil, 'reopened project has its track')
    check(reaper.TrackFX_GetCount(track) == 1, 'reopened project has the plug-in')
    local _, name = reaper.TrackFX_GetFXName(track, 0, '')
    note('Reopened ' .. name)
    settle(1.0)
    record(track, 0, 'reopened.tsv')
  end
  note('DONE PASS session ' .. C.phase)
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
