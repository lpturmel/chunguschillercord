-- Deterministic synthetic evidence only; does not connect to WoW.
local handlers, callback, timers = {}, nil, {}
local now, level, map = 1800000000, 16, 503
local hasKey, bagsAvailable, linkAvailable, bagLevel, bagMap = true, true, true, 16, 503
local function advance(seconds)
    local finish = now + seconds
    while true do
        table.sort(timers, function(a,b) return a.at < b.at end)
        if not timers[1] or timers[1].at > finish then break end
        local timer = table.remove(timers,1); now = timer.at; timer.f()
    end
    now = finish
end
function CreateFrame() return {RegisterEvent=function() end, SetScript=function(_,_,f) handlers.event=f end} end
function GetServerTime() return now end
function UnitFullName() return 'Fixtureowner', "Zul'jin" end
function GetRealmName() return "Zul'jin" end
function GetNormalizedRealmName() return 'Zuljin' end
function IsInGroup() return true end
function IsInGuild() return true end
C_DateAndTime={GetSecondsUntilWeeklyReset=function() return 3600 end}
C_ChallengeMode={GetMapUIInfo=function() return 'Fixture Dungeon' end}
C_MythicPlus={GetOwnedKeystoneLevel=function() return level end, GetOwnedKeystoneChallengeMapID=function() return map end, RequestMapInfo=function() end}
C_Container={GetContainerNumSlots=function(bag) if not bagsAvailable then return nil end; return bag==0 and 20 or 0 end,
 GetContainerItemID=function(bag,slot) if hasKey and bag==0 and slot==1 then return 180653 end end,
 GetContainerItemLink=function() if linkAvailable then return '|Hkeystone:180653:'..bagMap..':'..bagLevel..':0|h[Key]|h' end end}
C_Item={IsItemKeystoneByID=function(id) return id==180653 end}
C_Timer={After=function(delay,f) timers[#timers+1]={at=now+delay,f=f} end, NewTicker=function() end}
LibStub=function() return {Register=function(_,f) callback=f end, Unregister=function() end, Request=function() end} end
SlashCmdList={}
CCCKeystonesDB={schemaVersion=1, records={['pug@zuljin']={name='Pug',realm="Zul'jin"}}}
CCCKeyRecorderAllowlist={{name='Fixtureowner',realm="Zul'jin"},{name='Friend',realm='Area 52'},{name='Éclair',realm="Zul'jin"}}
CCCKeyRecorderAllowlistRevision=string.rep('a',64)
local function event(e) handlers.event(nil,e,e=='ADDON_LOADED' and 'CCCKeyRecorder' or nil) end
local function refresh() SlashCmdList.CCCKEYS('refresh') end
local function owner() return CCCKeystonesDB.records['fixtureowner@zuljin'] end
local function load()
    timers={};assert(loadfile('addon/CCCKeyRecorder/Recorder.lua'))('CCCKeyRecorder')
    event('ADDON_LOADED');event('PLAYER_LOGIN');refresh()
    assert(CCCKeystonesDB.ownState.state=='unknown')
    event('PLAYER_ENTERING_WORLD')
end
load();assert(not CCCKeystonesDB.records['pug@zuljin']);assert(not owner());advance(5)
assert(owner().keyLevel==16 and owner().source=='OWN')
assert(CCCKeystonesDB.allowlistRevision==CCCKeyRecorderAllowlistRevision)
callback(18,503,0,'Pug','PARTY'); assert(not CCCKeystonesDB.records['pug@zuljin'])
callback(18,503,0,'Friend','PARTY');assert(not CCCKeystonesDB.records['friend@area52'])
callback(18,503,0,'Friend-Area52','PARTY');assert(CCCKeystonesDB.records['friend@area52'].keyLevel==18)
callback(19,503,0,'Éclair','GUILD');assert(CCCKeystonesDB.records['Éclair@zuljin'])
callback(19,503,0,'éclair','GUILD');assert(not CCCKeystonesDB.records['éclair@zuljin'])
local observed=owner().observedAt
advance(10);level,map=nil,nil;bagsAvailable=false;refresh()
assert(owner().keyLevel==16 and owner().observedAt==observed and CCCKeystonesDB.ownState.state=='unknown')
event('PLAYER_LOGOUT');assert(owner().observedAt==observed and CCCKeystonesDB.lastFlushAt==now)
-- Reload preserves known key until data is ready.
load();advance(5);assert(owner().observedAt==observed)
bagsAvailable=true;linkAvailable=false
for _,pair in ipairs({{0,503},{16,0},{16,false},{false,503}}) do
 level,map=pair[1]~=false and pair[1] or nil,pair[2]~=false and pair[2] or nil
 refresh();assert(owner().observedAt==observed and CCCKeystonesDB.ownState.state=='unknown')
end
-- Valid bag link supplies missing API pair and wins stale old API on replacement.
linkAvailable=true;bagLevel,bagMap=18,585;level,map=16,503;event('BAG_UPDATE_DELAYED');advance(1)
assert(owner().keyLevel==18 and owner().challengeMapID==585)
level,map=nil,nil;refresh();assert(owner().keyLevel==18 and CCCKeystonesDB.ownState.state=='present')
-- Empty bags must settle and pass two checks; a replacement cancels pending absence.
hasKey=false;level,map=0,0;event('BAG_UPDATE_DELAYED');advance(1)
assert(owner().keyLevel==18 and CCCKeystonesDB.ownState.state=='unknown')
hasKey=true;bagLevel,bagMap=17,503;event('BAG_UPDATE_DELAYED');advance(3)
assert(owner().keyLevel==17)
hasKey=false;level,map=nil,nil;event('BAG_UPDATE_DELAYED');advance(1)
observed=owner().observedAt;advance(1);assert(owner().observedAt==observed)
advance(1);assert(owner().keyLevel==0 and owner().challengeMapID==0 and CCCKeystonesDB.ownState.state=='absent')
assert(owner().observedAt==CCCKeystonesDB.ownState.observedAt)
-- Genuine removal also overrides a stale positive API after a longer settled check.
hasKey=true;bagLevel,bagMap=19,503;level,map=19,503;event('BAG_UPDATE_DELAYED');advance(1)
hasKey=false;event('BAG_UPDATE_DELAYED');advance(5);assert(owner().keyLevel==19)
advance(1);assert(owner().keyLevel==0)
-- Initial empty login confirms absence, rather than retaining zero as unknown forever.
CCCKeystonesDB.records={};level,map=0,0;load();advance(3);assert(not owner());advance(2);assert(owner().keyLevel==0)
CCCKeyRecorderAllowlist={};event('PLAYER_LOGOUT');assert(next(CCCKeystonesDB.records)==nil and CCCKeystonesDB.ownState==nil)
print('PASS: readiness, nil/zero/partial API, bag replacement, confirmed absence, stale API, load/reload/logout, timestamps, realm/Unicode privacy and revocation')
