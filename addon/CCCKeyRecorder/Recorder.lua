local addonName = ...
local listener, lib = {}, nil
local frame = CreateFrame("Frame")
local ready, worldReady, bagsReady = false, false, false
local bagGeneration, absentSince, absentGeneration = 0, nil, nil

-- ASCII case folding preserves Unicode exactly. No fuzzy accent, connected-realm,
-- transliteration, or realm-less matching. Display realm spaces/apostrophes/hyphens
-- are removed just as the normalized realm token is used by WoW senders.
local function canonical(name, realm)
    if type(name) ~= "string" or type(realm) ~= "string" then return end
    if name == "" or realm == "" or name:find("[%c%s%-%p%d]") then return end
    if realm:find("[%c]") then return end
    local n = name:gsub("[A-Z]", string.lower)
    local r = realm:gsub("[ '%-]", ""):gsub("[A-Z]", string.lower)
    if r == "" then return end
    return n .. "@" .. r
end
local function allowed(name, realm)
    local key = canonical(name, realm)
    if not key then return end
    for _, entry in ipairs(CCCKeyRecorderAllowlist or {}) do
        if key == canonical(entry.name, entry.realm) then return key end
    end
end
local function prune()
    local state = CCCKeystonesDB.ownState
    if state and (type(state) ~= "table" or not allowed(state.name, state.realm)) then CCCKeystonesDB.ownState = nil end
    for key, record in pairs(CCCKeystonesDB.records) do
        if type(record) ~= "table" or allowed(record.name, record.realm) ~= key then
            CCCKeystonesDB.records[key] = nil
        end
    end
end
local function record(name, realm, level, map, source)
    local key = allowed(name, realm)
    if not key then return end -- Never persist non-whitelisted identities.
    if type(level) ~= "number" or type(map) ~= "number" or level < 0 or level > 100
        or map < 0 or level % 1 ~= 0 or map % 1 ~= 0
        or ((level == 0) ~= (map == 0)) then return end
    local now = GetServerTime()
    local seconds = C_DateAndTime and C_DateAndTime.GetSecondsUntilWeeklyReset()
    if type(seconds) ~= "number" or seconds <= 0 then return end
    local dungeon = map > 0 and C_ChallengeMode.GetMapUIInfo(map) or "No keystone"
    CCCKeystonesDB.records[key] = {
        name = name, realm = realm, keyLevel = level, challengeMapID = map,
        dungeonName = dungeon or ("Challenge map " .. map),
        observedAt = now, resetAt = now + math.floor(seconds), source = source,
    }
end
local own
local function positive(level, map)
    return type(level) == "number" and type(map) == "number" and level > 0 and level <= 100
        and map > 0 and map <= 100000 and level % 1 == 0 and map % 1 == 0
end
local function scanBags()
    if not C_Container or not C_Item or not C_Container.GetContainerNumSlots
        or not C_Container.GetContainerItemID or not C_Item.IsItemKeystoneByID then return "unknown" end
    local backpack = C_Container.GetContainerNumSlots(0)
    if type(backpack) ~= "number" or backpack <= 0 then return "unknown" end
    for bag = 0, NUM_BAG_SLOTS or 4 do
        local slots = C_Container.GetContainerNumSlots(bag)
        if type(slots) ~= "number" or slots < 0 then return "unknown" end
        for slot = 1, slots do
            local id = C_Container.GetContainerItemID(bag, slot)
            if id then
                local isKey = C_Item.IsItemKeystoneByID(id)
                if type(isKey) ~= "boolean" then return "unknown" end
                if isKey then
                    local link = C_Container.GetContainerItemLink and C_Container.GetContainerItemLink(bag, slot)
                    local map, level
                    if type(link) == "string" then map, level = link:match("keystone:%d+:(%d+):(%d+)") end
                    return "present", tonumber(level), tonumber(map)
                end
            end
        end
    end
    return "absent"
end
local function state(name, realm, value)
    if allowed(name, realm) then
        CCCKeystonesDB.ownState = { name = name, realm = realm, state = value, observedAt = GetServerTime() }
    end
end
own = function()
    if not ready then return end
    local name, realm = UnitFullName("player")
    realm = realm or GetRealmName()
    if not allowed(name, realm) then return end
    if not worldReady or not bagsReady then state(name, realm, "unknown"); return end
    local level = C_MythicPlus.GetOwnedKeystoneLevel()
    local map = C_MythicPlus.GetOwnedKeystoneChallengeMapID()
    local bagState, bagLevel, bagMap = scanBags()
    if bagState == "present" and (positive(bagLevel, bagMap) or positive(level, map)) then
        -- A cached/missing API pair cannot override a verified replacement in bags.
        if positive(bagLevel, bagMap) then level, map = bagLevel, bagMap end
        absentSince, absentGeneration = nil, nil
        record(name, realm, level, map, "OWN")
        state(name, realm, "present")
    elseif bagState == "absent" and (((level == nil or level == 0) and (map == nil or map == 0)) or positive(level, map)) then
        local now = GetServerTime()
        local delay = positive(level, map) and 5 or 2 -- Settled bags outlast stale positive API caches.
        if absentSince and absentGeneration == bagGeneration and now - absentSince >= delay then
            record(name, realm, 0, 0, "OWN")
            state(name, realm, "absent")
        else
            absentSince, absentGeneration = now, bagGeneration
            state(name, realm, "unknown")
            C_Timer.After(delay, own) -- Re-read API AND settled bags; no timestamp refresh of old key.
        end
    else
        absentSince, absentGeneration = nil, nil
        state(name, realm, "unknown")
    end
end

local function register()
    local current = LibStub and LibStub("LibKeystone", true)
    if current and current ~= lib then
        if lib then lib.Unregister(listener) end
        lib = current
        lib.Register(listener, function(level, map, _, playerName, channel)
            if not ready or (channel ~= "PARTY" and channel ~= "GUILD") then return end
            -- LibKeystone Ambiguate(..., 'none') removes the realm for SAME-realm
            -- senders. Bare names therefore refer only to this player's realm.
            local name, realm = playerName:match("^([^%-]+)%-(.+)$")
            if not name then name, realm = playerName, GetNormalizedRealmName() end
            local ownName, ownRealm = UnitFullName("player")
            if canonical(name, realm) == canonical(ownName, ownRealm or GetRealmName()) then
                own() -- Prefer direct own API; never relabel a broadcast as own.
            else
                record(name, realm, level, map, channel)
            end
        end)
    end
end
local function request()
    register()
    own()
    if lib then
        if IsInGroup() then lib.Request("PARTY") end
        if IsInGuild() then lib.Request("GUILD") end
    end
end
frame:SetScript("OnEvent", function(_, event, name)
    if event == "ADDON_LOADED" then
        if name == addonName then
            if type(CCCKeystonesDB) ~= "table" or CCCKeystonesDB.schemaVersion ~= 1 then
                CCCKeystonesDB = { schemaVersion = 1, records = {} }
            end
            if type(CCCKeystonesDB.records) ~= "table" then CCCKeystonesDB.records = {} end
            CCCKeystonesDB.allowlistRevision = CCCKeyRecorderAllowlistRevision
            prune()
        end
        register()
    elseif event == "PLAYER_LOGIN" then
        ready = true
        worldReady, bagsReady = false, false
        absentSince, absentGeneration = nil, nil
        C_MythicPlus.RequestMapInfo()
        C_Timer.After(5, request)
        C_Timer.NewTicker(60, own)
    elseif event == "PLAYER_ENTERING_WORLD" then
        worldReady, bagsReady = true, false
        bagGeneration = bagGeneration + 1
        local generation = bagGeneration
        C_Timer.After(2, function()
            if worldReady and generation == bagGeneration then bagsReady = true; request() end
        end)
    elseif event == "PLAYER_LEAVING_WORLD" then
        worldReady, bagsReady = false, false
        absentSince, absentGeneration = nil, nil
        own() -- Mark availability unknown without refreshing the last verified key.
    elseif event == "BAG_UPDATE_DELAYED" then
        bagsReady = false
        bagGeneration = bagGeneration + 1
        absentSince, absentGeneration = nil, nil
        local generation = bagGeneration
        C_Timer.After(1, function()
            if worldReady and generation == bagGeneration then bagsReady = true; own() end
        end)
    elseif event == "PLAYER_LOGOUT" then
        -- Save the last verified reading; logout APIs may already be unavailable.
        prune()
        CCCKeystonesDB.lastFlushAt = GetServerTime()
    elseif event == "GROUP_ROSTER_UPDATE" or event == "PLAYER_GUILD_UPDATE" then
        C_Timer.After(2, request)
    else
        C_Timer.After(1, own)
    end
end)
for _, event in ipairs({"ADDON_LOADED", "PLAYER_LOGIN", "PLAYER_LOGOUT", "PLAYER_ENTERING_WORLD", "PLAYER_LEAVING_WORLD", "BAG_UPDATE_DELAYED", "CHALLENGE_MODE_COMPLETED", "CHALLENGE_MODE_MAPS_UPDATE", "GROUP_ROSTER_UPDATE", "PLAYER_GUILD_UPDATE"}) do
    frame:RegisterEvent(event)
end
SLASH_CCCKEYS1 = "/ccckeys"
SlashCmdList.CCCKEYS = function(command)
    if command == "refresh" then
        request()
    else
        local name, realm = UnitFullName("player")
        realm = realm or GetRealmName()
        local key = allowed(name, realm)
        local saved = key and CCCKeystonesDB.records[key]
        print("CCC Keystone Recorder: " .. name .. "-" .. realm .. (key and " allowed" or " BLOCKED (not allowlisted)"))
        print("Own API: " .. (C_MythicPlus.GetOwnedKeystoneLevel() or "unavailable") .. " / map " .. (C_MythicPlus.GetOwnedKeystoneChallengeMapID() or "unavailable"))
        local currentState = CCCKeystonesDB.ownState
        print("Own key state: " .. (currentState and currentState.state or "unknown"))
        if saved then print("Recorded: " .. saved.dungeonName .. " +" .. saved.keyLevel .. ", observed " .. saved.observedAt) end
        local exported = 0
        for _ in pairs(CCCKeystonesDB.records) do exported = exported + 1 end
        print("Loaded allowed characters: " .. #(CCCKeyRecorderAllowlist or {}) .. "; recorded characters: " .. exported .. "; revision: " .. (CCCKeyRecorderAllowlistRevision or "legacy/unknown"))
        print("LibKeystone: " .. (lib and "subscribed" or "missing; enable BigWigs") .. ". /ccckeys refresh requests keys.")
        print("SavedVariables reach the companion after a safe /reload, logout, or clean exit.")
    end
end
