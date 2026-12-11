-- Only launch through mpe.py: the driver provides an isolated -cfgfile.
-- Two notes on MPE member channels 2 and 3 (A4 and A3) from 0.2 to 1.8 s, and a
-- member-channel pitch bend of +2048 (about +12 semitones over the product's
-- 48-semitone member range) on channel 2 only, at 1.0 s.
local C = assert(RAVET_MPE)
local log = assert(io.open(C.root .. '/delay-host.log', 'w'))
local function note(s) log:write(s .. '\n'); log:flush() end
local function check(ok, s) if not ok then error(s, 2) end; note('PASS ' .. s) end
local function canonical(s) return s:gsub('\\','/'):gsub('/+$','') end
if canonical(reaper.GetResourcePath()) ~= canonical(C.resource) then
  note('ABORT wrong resource directory ' .. reaper.GetResourcePath()); log:close(); return
end
local function run()
  note('REAPER ' .. reaper.GetAppVersion() .. ' ' .. reaper.GetOS() .. ' format ' .. C.format)
  check(reaper.CountTracks(0)==0,'fresh project')
  local chosen
  for i=0,100000 do
    local ok,name = reaper.EnumInstalledFX(i); if not ok then break end
    if name:find('RAVET MPE Synth',1,true) then
      note('Candidate ' .. name)
      if name:lower():sub(1,#C.format)==C.format then chosen=name end
    end
  end
  check(chosen,'MPE synth discovered')
  reaper.GetSetProjectInfo(0,'PROJECT_SRATE',C.rate,true)
  reaper.GetSetProjectInfo(0,'PROJECT_SRATE_USE',1,true)
  reaper.SetCurrentBPM(0,120,false)
  local master = reaper.GetMasterTrack(0)
  reaper.SetMediaTrackInfo_Value(master,'D_VOL',1)
  for send=0,reaper.GetTrackNumSends(master,1)-1 do reaper.SetTrackSendInfo_Value(master,1,send,'D_VOL',0) end
  reaper.InsertTrackAtIndex(0,true); local track=reaper.GetTrack(0,0)
  reaper.SetOnlyTrackSelected(track)
  reaper.GetSetMediaTrackInfo_String(track,'P_NAME','RAVET MPE evidence',true)
  local item=reaper.CreateNewMIDIItemInProj(track,0,C.length,false)
  check(item,'MIDI item')
  reaper.SetMediaItemInfo_Value(item,'D_FADEINLEN',0); reaper.SetMediaItemInfo_Value(item,'D_FADEOUTLEN',0)
  local take=reaper.GetActiveTake(item)
  local function ppq(seconds) return reaper.MIDI_GetPPQPosFromProjTime(take,seconds) end
  check(reaper.MIDI_InsertNote(take,false,false,ppq(.2),ppq(1.8),1,69,127,true),'A4 on member channel 2')
  check(reaper.MIDI_InsertNote(take,false,false,ppq(.2),ppq(1.8),2,57,127,true),'A3 on member channel 3')
  check(reaper.MIDI_InsertCC(take,false,false,ppq(1),0xe0,1,0,0x50),'member pitch bend on channel 2')
  reaper.MIDI_Sort(take)
  local fx=reaper.TrackFX_AddByName(track,chosen,false,-1); check(fx>=0,'MPE synth instantiated')
  reaper.GetSetProjectInfo(0,'RENDER_SETTINGS',0,true)
  reaper.GetSetProjectInfo(0,'RENDER_BOUNDSFLAG',0,true)
  reaper.GetSetProjectInfo(0,'RENDER_STARTPOS',0,true)
  reaper.GetSetProjectInfo(0,'RENDER_ENDPOS',C.length,true)
  reaper.GetSetProjectInfo(0,'RENDER_CHANNELS',2,true)
  reaper.GetSetProjectInfo(0,'RENDER_SRATE',C.rate,true)
  reaper.GetSetProjectInfo(0,'RENDER_TAILFLAG',0,true)
  reaper.GetSetProjectInfo(0,'RENDER_DITHER',0,true)
  reaper.GetSetProjectInfo_String(0,'RENDER_FORMAT','evaw',true)
  reaper.GetSetProjectInfo_String(0,'RENDER_FILE',C.root,true)
  reaper.GetSetProjectInfo_String(0,'RENDER_PATTERN','mpe',true)
  reaper.Main_OnCommand(42230,0)
  check(reaper.file_exists(C.root .. '/mpe.wav'),'rendered mpe')
  reaper.Main_SaveProjectEx(0,C.root .. '/mpe.rpp',0)
  note('DONE PASS MPE render request complete')
end
local co=coroutine.create(run)
local function step()
  local ok,err=coroutine.resume(co)
  if not ok then note('FAIL ' .. tostring(err)); note('DONE FAIL'); log:close(); return end
  if coroutine.status(co)~='dead' then reaper.defer(step); return end
  log:close()
  if C.quit then reaper.Main_OnCommand(40004,0) end
end
step()
