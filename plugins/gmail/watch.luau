-- New mail, label changes and deletions as hooks for rules. Gmail pushes only through
-- an owner's Pub/Sub topic, which Cairn does not receive, so a durable timer reads the
-- mailbox history every minute. The first read only sets the starting point.
local GMAIL = "https://gmail.googleapis.com/gmail/v1/users/me"

local INTERVAL = 60
local BACKOFF = 900
-- Seconds spent reading before the rest is left for the next timer.
local READ_BUDGET = 15
-- Seconds after which delivery stops within a page: a handler has 35, and one message
-- read may take 15, so the last one started still ends in time.
local DELIVERY_BUDGET = 15
-- How soon to read again after Cairn's queue was full.
local FULL_RETRY = 15
local MAX_PAGES = 3
local MAX_DETAILS = 15
local MAX_TEXT = 1000

-- Host calls a read makes before leaving the rest for a second later: the host stops a
-- handler at 99, and requests, emits, storage and timers each count.
local CALL_BUDGET = 80

local settings: any = {}
local generation = 0
local spent = 0
local labelNames: any = nil
local labelsReadAt = 0

local function text(value: any, limit: number?): string?
    if type(value) ~= "string" then
        return nil
    end
    local max = limit or MAX_TEXT
    if #value <= max then
        return value
    end
    local cut = utf8.offset(value, 0, max + 1) or (max + 1)
    return string.sub(value, 1, cut - 1)
end

local function encode(value: string): string
    return (string.gsub(value, "[^%w%-_%.~]", function(c)
        return string.format("%%%02X", string.byte(c))
    end))
end

local function get(path: string): (any, number)
    spent += 1
    local ok, response = pcall(cairn.http.request, { method = "GET", url = GMAIL .. path, auth = true })
    if not ok then
        return nil, 0
    end
    return if response.status == 200 then response.json else nil, response.status
end

-- False when Cairn could not take the change now (a full queue, a store error): the
-- caller keeps its place and retries the record. An invalid payload is skipped rather
-- than blocking every later change.
local function emit(name: string, id: string, payload: any): boolean
    spent += 1
    local ok, problem = pcall(cairn.hooks.emit, { name = name, id = id, payload = payload })
    return ok or string.find(tostring(problem), "invalid", 1, true) ~= nil
end

local function ids(value: any): { string }
    local list = {}
    for _, id in if type(value) == "table" then value else {} do
        if type(id) == "string" and #id <= 200 and #list < 50 then
            table.insert(list, id)
        end
    end
    return list
end

local function has(list: { string }, wanted: string): boolean
    return table.find(list, wanted) ~= nil
end

-- Custom labels have opaque IDs; their names are read again when an unknown one appears,
-- once a minute at most, so a failing read is not repeated for every change.
local function names(labels: { string }): any
    local unknown = labelNames == nil
    for _, id in labels do
        if labelNames and labelNames[id] == nil and string.match(id, "^Label_") then
            unknown = true
        end
    end
    if unknown and os.time() - labelsReadAt >= 60 then
        labelsReadAt = os.time()
        labelNames = {}
        local answer = get("/labels")
        for _, label in if type(answer) == "table" then answer.labels or {} else {} do
            if type(label.id) == "string" and type(label.name) == "string" then
                labelNames[label.id] = text(label.name, 200)
            end
        end
    end
    local list = {}
    for _, id in labels do
        table.insert(list, labelNames and labelNames[id] or id)
    end
    return cairn.array(list)
end

-- "Ada Lovelace" <ada@example.com>, as its name and lower-case address.
local function sender(value: string?): (string?, string?)
    if not value then
        return nil, nil
    end
    local name, address = string.match(value, '^%s*"?([^"<]-)"?%s*<([^>]+)>%s*$')
    address = address or string.match(value, "^%s*(%S+@%S+)%s*$")
    if not address or #address > 254 then
        return nil, nil
    end
    name = if name and string.match(name, "%S") then text(name, 200) else nil
    return name, string.lower(address)
end

local function message(id: string, thread: string, labels: { string }, details: boolean): any
    local payload: any = {
        messageId = id,
        threadId = thread,
        labelIds = cairn.array(labels),
        url = "https://mail.google.com/mail/#all/" .. id,
    }
    if not details then
        return payload
    end
    local headers = "&metadataHeaders=From&metadataHeaders=To&metadataHeaders=Cc&metadataHeaders=Subject&metadataHeaders=Date"
    local answer = get("/messages/" .. encode(id) .. "?format=metadata" .. headers)
    if type(answer) ~= "table" then
        return payload
    end
    for _, header in if type(answer.payload) == "table" then answer.payload.headers or {} else {} do
        local name = if type(header.name) == "string" then string.lower(header.name) else ""
        if name == "from" or name == "to" or name == "cc" or name == "subject" or name == "date" then
            payload[name] = text(header.value)
        end
    end
    payload.fromName, payload.fromEmail = sender(payload.from)
    payload.snippet = text(answer.snippet, 500)
    if type(answer.labelIds) == "table" then
        payload.labelIds = cairn.array(ids(answer.labelIds))
    end
    return payload
end

local function load(key: string): any
    spent += 1
    local ok, value = pcall(cairn.storage.get, key)
    return if ok and type(value) == "table" then value else {}
end

local function save(key: string, value: any)
    spent += 1
    pcall(cairn.storage.set, key, value)
end

-- The mailbox's current position, without anything before it.
local function baseline(state: any): number
    local profile, status = get("/profile")
    if type(profile) ~= "table" or type(profile.historyId) ~= "string" then
        return if status == 401 or status == 403 then BACKOFF else INTERVAL
    end
    state.historyId = profile.historyId
    return INTERVAL
end

-- False when Cairn's queue was full, or the handler's calls ran out (`budget.spent`): the
-- record is read again later. Its changes already delivered are deduplicated by their IDs.
local function changes(record: any, budget: any): boolean
    local key = if type(record.id) == "string" then record.id else ""
    for _, added in record.messagesAdded or {} do
        local value = added.message or {}
        local labels = ids(value.labelIds)
        if type(value.id) == "string" and type(value.threadId) == "string" and not has(labels, "DRAFT") then
            local name = if has(labels, "SENT") then "message-sent"
                elseif has(labels, "INBOX") and not has(labels, "SPAM") then "message-received"
                else nil
            if name then
                if spent + 4 > CALL_BUDGET then
                    budget.spent = true
                    return false
                end
                budget.details -= 1
                local id = (if name == "message-sent" then "sent:" else "received:") .. value.id
                if not emit(name, id, message(value.id, value.threadId, labels, budget.details >= 0)) then
                    return false
                end
            end
        end
    end
    for _, kind in { { "labelsAdded", "label-added", "add" }, { "labelsRemoved", "label-removed", "remove" } } do
        for _, change in record[kind[1]] or {} do
            local value = change.message or {}
            local labels = ids(change.labelIds)
            if type(value.id) == "string" and type(value.threadId) == "string" and #labels > 0 then
                if spent + 4 > CALL_BUDGET then
                    budget.spent = true
                    return false
                end
                local delivered = emit(kind[2], "labels:" .. key .. ":" .. value.id .. ":" .. kind[3], {
                    messageId = value.id,
                    threadId = value.threadId,
                    labelIds = cairn.array(labels),
                    labelNames = names(labels),
                })
                if not delivered then
                    return false
                end
            end
        end
    end
    for _, deleted in record.messagesDeleted or {} do
        local value = deleted.message or {}
        if type(value.id) == "string" and type(value.threadId) == "string" then
            if spent + 3 > CALL_BUDGET then
                budget.spent = true
                return false
            end
            if not emit("message-deleted", "deleted:" .. value.id, { messageId = value.id, threadId = value.threadId }) then
                return false
            end
        end
    end
    return true
end

-- Reads the history after the saved position, a few pages at a time.
local function read(state: any): number
    if not state.historyId then
        return baseline(state)
    end
    local began = os.clock()
    local budget = { details = MAX_DETAILS }
    local start = state.historyId
    local token: string? = nil
    local last: string? = nil
    for _ = 1, MAX_PAGES do
        -- A handler has 35 seconds: what is left is read again a second later, from the last
        -- record delivered, which is saved after every page.
        if os.clock() - began > READ_BUDGET or spent + 10 > CALL_BUDGET then
            break
        end
        local path = "/history?maxResults=100&startHistoryId=" .. encode(start)
            .. (if token then "&pageToken=" .. encode(token) else "")
        local answer, status = get(path)
        if status == 404 then
            -- Gmail keeps about a week of history: start again from now.
            state.historyId = nil
            return baseline(state)
        elseif type(answer) ~= "table" then
            -- Records already handled are not read again.
            state.historyId = last or state.historyId
            return if status == 401 or status == 403 then BACKOFF else INTERVAL
        end
        for _, record in answer.history or {} do
            -- Slow message reads within one page: past the budget, the rest is read again
            -- a second later from the last record delivered.
            if os.clock() - began > DELIVERY_BUDGET then
                state.historyId = last or state.historyId
                return 1
            end
            if type(record) == "table" then
                if not changes(record, budget) then
                    -- Read again from the last record fully delivered: a second later when
                    -- only this handler's calls ran out, soon when the queue was full.
                    state.historyId = last or state.historyId
                    return if budget.spent then 1 else FULL_RETRY
                end
                last = if type(record.id) == "string" then record.id else last
            end
        end
        token = if type(answer.nextPageToken) == "string" then answer.nextPageToken else nil
        if not token then
            if type(answer.historyId) == "string" then
                state.historyId = answer.historyId
            end
            return INTERVAL
        end
        state.historyId = last or state.historyId
        save("history", state)
    end
    -- Pages still to read resume after the last record handled, a second later.
    state.historyId = last or state.historyId
    return 1
end

-- Replaces the pending timer. A refusal raises: the handler fails visibly and is
-- retried, rather than the chain stopping without a trace.
local function schedule(delay: number)
    local timer = load("timer")
    if type(timer.id) == "string" then
        pcall(cairn.timers.cancel, timer.id)
    end
    save("timer", { id = cairn.timers.after(math.max(1, delay), "watch", { generation = generation }) })
end

return {
    start = function(event: any)
        settings = event.settings or {}
        local previous = load("watch")
        generation = (tonumber(previous.generation) or 0) + 1
        save("watch", { generation = generation })
        if settings.watchMail == true then
            schedule(1)
        else
            local timer = load("timer")
            if type(timer.id) == "string" then
                pcall(cairn.timers.cancel, timer.id)
            end
            -- Turned off, the mailbox forgets where it was: turned on again, it starts from
            -- then rather than replaying the mail received meanwhile.
            pcall(cairn.storage.delete, "history")
        end
        return nil
    end,

    timer = function(event: any)
        local payload = event.payload or {}
        if event.name ~= "watch" or payload.generation ~= generation or settings.watchMail ~= true then
            return nil
        end
        spent = 0
        -- The next read is set before this one, so an error in it never ends the chain.
        schedule(INTERVAL)
        local state = load("history")
        local ok, delay = pcall(read, state)
        save("history", state)
        if ok then
            schedule(delay)
        end
        return nil
    end,
}
