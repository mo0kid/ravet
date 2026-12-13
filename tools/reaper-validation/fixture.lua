-- Only launch through fixture.py: the driver provides an isolated -cfgfile.
-- RAVET Host Fixture (tools/reaper-validation/host-fixture) on a four-channel
-- track: main input from an impulse item, the sidechain input from a second
-- track's send to channels 3/4, and a SysEx from a third track's MIDI send.
-- The master has four channels, so the render holds main 1, main 2 (the
-- precision marker), stem 1 (the sidechain) and stem 2 (the latched value).
-- Phase "create" sets Gain to 0.5, renders, saves and quits; phase "reopen"
-- runs in a new REAPER process, opens the project, mutes the SysEx item and
-- renders again, so stem 2 can only come from the saved extra state.
local C = assert(RAVET_FIXTURE)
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
local function render(name)
  reaper.GetSetProjectInfo(0, 'RENDER_SETTINGS', 0, true)
  reaper.GetSetProjectInfo(0, 'RENDER_BOUNDSFLAG', 0, true)
  reaper.GetSetProjectInfo(0, 'RENDER_STARTPOS', 0, true)
  reaper.GetSetProjectInfo(0, 'RENDER_ENDPOS', C.length, true)
  reaper.GetSetProjectInfo(0, 'RENDER_CHANNELS', 4, true)
  reaper.GetSetProjectInfo(0, 'RENDER_SRATE', C.rate, true)
  reaper.GetSetProjectInfo(0, 'RENDER_TAILFLAG', 0, true)
  reaper.GetSetProjectInfo(0, 'RENDER_DITHER', 0, true)
  -- WAV, 64-bit float: f64 results keep their precision in the file.
  reaper.GetSetProjectInfo_String(0, 'RENDER_FORMAT', C.wav64, true)
  reaper.GetSetProjectInfo_String(0, 'RENDER_FILE', C.root, true)
  reaper.GetSetProjectInfo_String(0, 'RENDER_PATTERN', name, true)
  reaper.Main_OnCommand(42230, 0)
  check(reaper.file_exists(C.root .. '/' .. name .. '.wav'), 'rendered ' .. name)
end
local function describe(track, fx)
  local _, name = reaper.TrackFX_GetFXName(track, fx, '')
  local _, inputs, outputs = reaper.TrackFX_GetIOSize(track, fx)
  note(string.format('FX %s: %d input pins, %d output pins', name, inputs, outputs))
  for _, kind in ipairs({'in', 'out'}) do
    for pin = 0, (kind == 'in' and inputs or outputs) - 1 do
      local _, pin_name = reaper.TrackFX_GetNamedConfigParm(track, fx, kind .. '_pin_' .. pin)
      local low = reaper.TrackFX_GetPinMappings(track, fx, kind == 'in' and 0 or 1, pin)
      note(string.format('PIN %s %d %s -> channels mask %d', kind, pin, tostring(pin_name), low))
    end
  end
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
    reaper.GetSetProjectInfo(0, 'PROJECT_SRATE', C.rate, true)
    reaper.GetSetProjectInfo(0, 'PROJECT_SRATE_USE', 1, true)
    local master = reaper.GetMasterTrack(0)
    reaper.SetMediaTrackInfo_Value(master, 'I_NCHAN', 4)
    reaper.SetMediaTrackInfo_Value(master, 'D_VOL', 1)
    for send = 0, reaper.GetTrackNumSends(master, 1) - 1 do
      reaper.SetTrackSendInfo_Value(master, 1, send, 'D_VOL', 0)
    end
    for i = 0, 2 do reaper.InsertTrackAtIndex(i, false) end
    local fixture, sidechain, control = reaper.GetTrack(0, 0), reaper.GetTrack(0, 1), reaper.GetTrack(0, 2)
    reaper.GetSetMediaTrackInfo_String(fixture, 'P_NAME', 'fixture', true)
    reaper.GetSetMediaTrackInfo_String(sidechain, 'P_NAME', 'sidechain source', true)
    reaper.GetSetMediaTrackInfo_String(control, 'P_NAME', 'SysEx source', true)
    reaper.SetMediaTrackInfo_Value(fixture, 'I_NCHAN', 4)
    local function place(track, file)
      reaper.SetOnlyTrackSelected(track)
      reaper.SetEditCurPos(0, false, false)
      check(reaper.InsertMedia(file, 0) == 1, 'inserted ' .. file)
      local item = reaper.GetTrackMediaItem(track, 0)
      reaper.SetMediaItemInfo_Value(item, 'D_POSITION', 0)
      reaper.SetMediaItemInfo_Value(item, 'D_FADEINLEN', 0)
      reaper.SetMediaItemInfo_Value(item, 'D_FADEOUTLEN', 0)
    end
    place(fixture, C.root .. '/input.wav')
    place(sidechain, C.root .. '/sidechain.wav')
    -- Sidechain source: no master send; its stereo output goes to fixture channels 3/4.
    reaper.SetMediaTrackInfo_Value(sidechain, 'B_MAINSEND', 0)
    local send = reaper.CreateTrackSend(sidechain, fixture)
    reaper.SetTrackSendInfo_Value(sidechain, 0, send, 'I_SRCCHAN', 0)
    reaper.SetTrackSendInfo_Value(sidechain, 0, send, 'I_DSTCHAN', 2)
    reaper.SetTrackSendInfo_Value(sidechain, 0, send, 'I_MIDIFLAGS', 31) -- no MIDI
    -- SysEx source: a MIDI item, no master send, MIDI only to the fixture.
    reaper.SetMediaTrackInfo_Value(control, 'B_MAINSEND', 0)
    local item = reaper.CreateNewMIDIItemInProj(control, 0, C.length, false)
    local take = reaper.GetActiveTake(item)
    local ppq = reaper.MIDI_GetPPQPosFromProjTime(take, C.sysex_time)
    check(reaper.MIDI_InsertTextSysexEvt(take, false, false, ppq, -1, C.sysex), 'SysEx in the MIDI item')
    reaper.MIDI_Sort(take)
    local midi = reaper.CreateTrackSend(control, fixture)
    reaper.SetTrackSendInfo_Value(control, 0, midi, 'I_SRCCHAN', -1) -- no audio
    local fx = reaper.TrackFX_AddByName(fixture, chosen, false, -1)
    check(fx >= 0, 'instantiated ' .. chosen)
    describe(fixture, fx)
    local gain
    for i = 0, reaper.TrackFX_GetNumParams(fixture, fx) - 1 do
      local _, name = reaper.TrackFX_GetParamName(fixture, fx, i, '')
      if name == 'Gain' and not gain then gain = i end
    end
    check(gain, 'Gain parameter')
    reaper.TrackFX_SetParamNormalized(fixture, fx, gain, 0.5)
    settle(0.5)
    local _, text = reaper.TrackFX_GetFormattedParamValue(fixture, fx, gain, '')
    note('Gain ' .. text)
    render('created')
    reaper.Main_SaveProjectEx(0, C.project, 0)
    check(reaper.file_exists(C.project), 'saved ' .. C.project)
    reaper.Main_openProject('noprompt:' .. C.project)
  else
    reaper.Main_openProject('noprompt:' .. C.project)
    check(reaper.CountTracks(0) == 3, 'reopened project has its three tracks')
    local fixture, control = reaper.GetTrack(0, 0), reaper.GetTrack(0, 2)
    check(reaper.TrackFX_GetCount(fixture) == 1, 'reopened project has the fixture')
    describe(fixture, 0)
    local item = reaper.GetTrackMediaItem(control, 0)
    reaper.SetMediaItemInfo_Value(item, 'B_MUTE', 1)
    note('SysEx item muted')
    settle(0.5)
    render('reopened')
    reaper.Main_SaveProjectEx(0, C.root .. '/reopened.rpp', 0)
    reaper.Main_openProject('noprompt:' .. C.root .. '/reopened.rpp')
  end
  note('DONE PASS fixture ' .. C.phase)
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
