-- What the bot does with admitted messages: one thread and one conversation per
-- request, progress and a Stop button while the agent works, its questions as buttons,
-- and the answer in Discord-sized chunks with the turn's deliverables.
local discord = require("./lib/discord")
local textual = require("./lib/text")

local API, HEADERS, EMOJI = discord.API, discord.HEADERS, discord.EMOJI
local request, post, quietly, react = discord.request, discord.post, discord.quietly, discord.react
local text, truncate, chunks, title = textual.withoutMention, textual.truncate, textual.chunks, textual.title

local WAITING = "Thanks! The owner of this bot needs to approve you first. Mention me again once they have."
local SILENT = "NO_REPLY"
local UPLOAD_LIMIT = 10 * 1024 * 1024
local STORAGE_LIMIT = 64 * 1024
local QUESTION_HEADING = "**The agent has a question**"
local FAILURES = {
    rate_limited = "I’ve reached my message limit for this hour. Try again a bit later.",
    invalid = "I couldn’t read that message or one of its attachments (10 MB at most each).",
}

local function stopButton(conversation: string): any
    return { {
        type = 1,
        components = { { type = 2, style = 4, label = "Stop", custom_id = "stop:" .. conversation } },
    } }
end

local function createThread(channel: string, message: string, name: string): string?
    local ok, response = pcall(request, "POST", "/channels/" .. channel .. "/messages/" .. message .. "/threads", {
        name = name,
        auto_archive_duration = 1440,
    })
    return if ok and response.status < 300 and response.json then response.json.id else nil
end

-- A direct channel reply can itself be a reply to another reply.
-- The host resolves the whole chain before delivering any progress or answer.
local function route(event: any)
    local reply = event.reply
    if reply.follow and event.thread ~= reply.message then
        reply.channel = event.thread
        reply.threaded = true
    end
end

-- Progress and silent replies must never open a deferred thread.
local function currentChannel(reply: any): string?
    return if reply.deferred then cairn.storage.get("thread:" .. reply.message) else reply.channel
end

local function destination(reply: any): string
    local existing = currentChannel(reply)
    if existing then
        return existing
    end

    local thread = createThread(reply.channel, reply.message, reply.title or "Support request") or reply.channel
    cairn.storage.set("thread:" .. reply.message, thread)
    return thread
end

-- Only attach files authorized by the host for this request. Discord renders
-- uploads directly, so use Cairn's inline image and video labels as alt text.
local function prepareReply(event: any)
    local uploads, attachments, byId, skipped, total = {}, {}, {}, 0, 0
    for _, file in event.files or {} do
        local size = file.size or 0
        if #uploads == 10 or size > UPLOAD_LIMIT or total + size > 50 * 1024 * 1024 then
            skipped += 1
            continue
        end
        total += size
        local attachment: any = { id = #uploads }
        byId[file.id] = attachment
        table.insert(attachments, attachment)
        table.insert(uploads, { artifact = file.id })
    end
    local content = string.gsub(event.text, "!%[([^%]\n]*)%]%(artifact:([%x%-]+)%)", function(label, id)
        local attachment = byId[id]
        if not attachment then
            return label
        end
        if label ~= "" then
            attachment.description = truncate(label, 1024)
        end
        return ""
    end)
    local parts = chunks(string.match(content, "^%s*(.-)%s*$") or "")
    if skipped > 0 then
        table.insert(parts, skipped .. " more deliverable" .. (if skipped > 1 then "s are" else " is") .. " available in Cairn.")
    end
    if #parts == 0 then
        table.insert(parts, if #uploads > 0 then "" else "Open the conversation in Cairn.")
    end
    return parts, uploads, attachments
end

-- A question waits for answers to all its fields before it goes back to the agent.
local function questionKey(channel: string, id: string): string
    return "question:" .. channel .. ":" .. id
end

local function saveQuestion(pending: any)
    -- Only the confirmation edit needs the preview. Keep the fields and answers intact.
    if #cairn.json.encode(pending) > STORAGE_LIMIT then
        pending.content = QUESTION_HEADING
    end
    cairn.storage.set(pending.key, pending)
end

local function complete(pending: any): boolean
    for _, field in pending.fields do
        if field.secret or not pending.answers[field.id] then
            return false
        end
    end
    return true
end

local function submitAnswers(channel: string, pending: any, who: string)
    local ok, code = pcall(cairn.conversations.answer, {
        conversation = pending.conversation,
        question = pending.id,
        answers = pending.answers,
    })
    local closed = ok or (code and string.find(tostring(code), "conflict"))
    if closed then
        cairn.storage.delete(pending.key)
    else
        saveQuestion(pending)
    end
    local note = if ok
        then "\n\n✅ Answered by " .. who
        elseif closed then "\n\nThis question was already answered."
        else "\n\nI couldn’t send this answer. Reply in Cairn instead."
    if pending.message then
        quietly(request, "PATCH", "/channels/" .. channel .. "/messages/" .. pending.message, {
            content = pending.content .. note,
            components = cairn.array(),
        })
    end
end

local function record(channel: string, pending: any, field: any, value: string, who: string)
    -- Check each contributor before saving any partial answer. In public mode a
    -- stranger must not influence answers eventually submitted by the starter.
    local allowed = pcall(cairn.conversations.check, { conversation = pending.conversation })
    if not allowed then
        return false
    end
    pending.answers[field.id] = value
    if complete(pending) then
        submitAnswers(channel, pending, who)
    else
        saveQuestion(pending)
    end
    return true
end

return {
    message = function(event)
        local origin = event.threadId or event.channelId
        local value = text(event.content, event.botId)
        local attachments = event.attachments or {}

        local lowered = string.lower(value)
        if lowered == "stop" or lowered == "cancel" then
            local ok = pcall(cairn.conversations.cancel, { thread = origin, shared = event.threadId ~= nil })
            react(origin, event.id, if ok then EMOJI.stopped else EMOJI.failed, true)
            return nil
        end
        -- Questions are independent, even when several requests share a channel.
        -- Replying to a question message selects it; otherwise use the sole open
        -- question for this thread/person and ask for a reference if ambiguous.
        local pending, candidates = nil, {}
        for _, key in cairn.storage.list("question:" .. origin .. ":") do
            local candidate = cairn.storage.get(key)
            if candidate and event.replyToId and candidate.message == event.replyToId then
                pending = candidate
                break
            end
            if candidate and (event.threadId or candidate.userId == event.author.id) then
                table.insert(candidates, candidate)
            end
        end
        if not pending and #candidates == 1 then
            pending = candidates[1]
        end
        if not pending and #candidates > 1 and value ~= "" then
            quietly(post, origin, {
                content = "Please reply to the specific question message you want to answer.",
                allowed_mentions = { parse = cairn.array() },
            })
            return nil
        end
        if pending and value ~= "" then
            if complete(pending) then
                local allowed = pcall(cairn.conversations.check, { conversation = pending.conversation })
                if allowed then
                    submitAnswers(origin, pending, event.author.name)
                end
                return nil
            end
            for _, field in pending.fields do
                if not field.secret and not pending.answers[field.id] then
                    local recorded = record(origin, pending, field, value, event.author.name)
                    react(origin, event.id, if recorded then EMOJI.done else EMOJI.failed, true)
                    return nil
                end
            end
        end
        if value == "" and #attachments == 0 then
            return nil
        end

        -- In a support channel, messages that don't mention the bot are handled quietly:
        -- no reaction or thread until the agent decides an answer is needed.
        local quiet = event.everyMessage and not event.feedback and not event.mentioned and not event.threadId
        local prompt = value
        if event.feedback then
            prompt = "(Discord feedback from " .. event.author.name .. ")\n\n" .. value
                .. "\n\n(Reply in this Discord thread. For visual changes, include a relevant screenshot or short clip when possible. "
                .. "Publish only files intended for everyone in the thread with cairn_workspace.publish_artifact, "
                .. "up to 10 MiB each. Cairn attaches them automatically. No public link is needed.)"
        elseif event.everyMessage and not event.threadId then
            prompt = "(Message from " .. event.author.name .. " in the Discord support channel. "
                .. "If it needs no answer from you, reply with exactly " .. SILENT .. ".)\n\n" .. value
        end
        local thread = event.threadId
        if quiet then
            -- A thread created from this message later reuses the message's ID.
            thread = event.id
        else
            react(origin, event.id, EMOJI.seen, true)
        end
        if not thread and not event.parentMessage then
            -- Each new request gets its own thread; without permission, stay in the channel.
            thread = createThread(event.channelId, event.id, title(value))
        end
        local files = {}
        for _, file in attachments do
            table.insert(files, { url = file.url, name = file.name })
        end
        local reply = if quiet
            then { channel = event.channelId, source = origin, message = event.id, deferred = true, title = title(value) }
            else { channel = thread or event.channelId, source = origin, message = event.id, threaded = thread ~= nil }
        if event.parentMessage then
            reply.follow = true
        end
        local ok, code = pcall(cairn.conversations.submit, {
            text = prompt,
            files = files,
            thread = thread or (if event.feedback then event.id else event.channelId),
            shared = thread ~= nil or event.feedback == true,
            replyTo = event.parentMessage,
            preferSteer = event.feedback == true,
            reply = reply,
        })
        if not ok and not quiet then
            react(origin, event.id, EMOJI.seen, false)
            react(origin, event.id, EMOJI.failed, true)
            local reason = "I couldn’t start this request. The owner can check the bot in Cairn."
            for key, message in FAILURES do
                if string.find(tostring(code), key, 1, true) then
                    reason = message
                end
            end
            quietly(post, thread or event.channelId, {
                content = reason,
                allowed_mentions = { parse = cairn.array() },
            })
        end
        return nil
    end,

    interaction = function(event)
        local channel = event.threadId or event.channelId
        local stopped = string.match(event.customId, "^stop:([%x%-]+)$")
        if stopped then
            pcall(cairn.conversations.cancel, { conversation = stopped })
            return nil
        end
        local id, fieldIndex, optionIndex = string.match(event.customId, "^a:(%x+):(%d+):(%d+)$")
        local pending = if id then cairn.storage.get(questionKey(channel, id)) else nil
        if not id or not pending or pending.id ~= id then
            return nil
        end
        local field = pending.fields[tonumber(fieldIndex) + 1]
        local option = field and field.options and field.options[tonumber(optionIndex) + 1]
        if option and not field.secret then
            record(channel, pending, field, option.label, event.author.name)
        end
        return nil
    end,

    access_requested = function(event)
        local key = "notified:" .. event.author.id
        if cairn.storage.get(key) then
            return nil
        end
        cairn.storage.set(key, true)
        quietly(post, event.threadId or event.channelId, {
            content = WAITING,
            allowed_mentions = { parse = cairn.array() },
            message_reference = { message_id = event.id, fail_if_not_exists = false },
        })
        return nil
    end,

    -- Every few seconds while the agent works: keep "typing…" visible and show the step.
    progress = function(event)
        route(event)
        -- Quiet requests stay invisible until the agent decides to answer.
        local channel = currentChannel(event.reply)
        if not channel then
            return nil
        end
        quietly(request, "POST", "/channels/" .. channel .. "/typing")
        if event.state ~= "working" or not event.step then
            return nil
        end
        local key = "status:" .. event.deliveryId
        local status = cairn.storage.get(key)
        local content = "⏳ " .. event.step
        if status and status.id then
            if status.content == content then
                return nil
            end
            local ok, response = pcall(request, "PATCH", "/channels/" .. channel .. "/messages/" .. status.id, { content = content })
            if not ok or response.status >= 300 then
                return nil
            end
            status.content = content
        else
            local ok, response = pcall(post, channel, {
                content = content,
                components = stopButton(event.conversation),
                allowed_mentions = { parse = cairn.array() },
            })
            if not ok or response.status >= 300 or not response.json or not response.json.id then
                return nil
            end
            status = { id = response.json.id, content = content }
        end
        cairn.storage.set(key, status)
        return nil
    end,

    question = function(event)
        route(event)
        local channel = destination(event.reply)
        local question = event.question
        local lines, rows, secret = { QUESTION_HEADING }, {}, false
        for index, field in question.fields do
            table.insert(lines, "")
            table.insert(lines, "**" .. field.title .. "**")
            if field.secret then
                secret = true
            elseif field.options and #field.options > 0 then
                local buttons = {}
                for option, choice in field.options do
                    local button = option <= 5 and #rows < 5
                    if button then
                        table.insert(buttons, {
                            type = 2,
                            style = if #rows == 0 then 1 else 2,
                            label = truncate(choice.label, 80),
                            custom_id = "a:" .. question.id .. ":" .. (index - 1) .. ":" .. (option - 1),
                        })
                    end
                    if choice.description and choice.description ~= "" then
                        table.insert(lines, "• " .. choice.label .. " — " .. choice.description)
                    elseif not button then
                        table.insert(lines, "• " .. choice.label)
                    end
                end
                if #buttons > 0 then
                    table.insert(rows, { type = 1, components = buttons })
                end
                if #buttons < #field.options then
                    table.insert(lines, "_Open Cairn to select options without buttons._")
                end
            else
                table.insert(lines, "_Reply in this thread to answer._")
            end
        end
        if secret then
            table.insert(lines, "")
            table.insert(lines, "Part of this question is private. Answer it in Cairn.")
            rows = {}
        end
        local content = table.concat(lines, "\n")
        local preview = truncate(content, 1900)
        if preview ~= content then
            preview ..= "…\n\n_Open Cairn to see the full question and all options._"
        end
        local ok, response = pcall(post, channel, {
            content = preview,
            nonce = string.sub(question.id, 1, 24),
            enforce_nonce = true,
            components = if #rows > 0 then rows else cairn.array(),
            allowed_mentions = { parse = cairn.array() },
        })
        if ok and response.status == 429 then
            return { retryAfter = if response.json then response.json.retry_after or 5 else 5 }
        end
        if not ok or response.status >= 300 or not response.json or not response.json.id then
            error("question_unavailable")
        end
        if not secret then
            saveQuestion({
                key = questionKey(channel, question.id),
                id = question.id,
                userId = event.userId,
                deliveryId = event.deliveryId,
                conversation = event.conversation,
                fields = question.fields,
                answers = {},
                message = response.json.id,
                content = truncate(content, 1800),
            })
        end
        return nil
    end,

    reply = function(event)
        route(event)
        local silent = string.match(event.text, "^%s*" .. SILENT .. "%s*$") ~= nil
        local channel = if silent then currentChannel(event.reply) else destination(event.reply)
        local key = "status:" .. event.deliveryId
        local status = cairn.storage.get(key)
        if status then
            if channel and status.id then
                quietly(request, "DELETE", "/channels/" .. channel .. "/messages/" .. status.id)
            end
            cairn.storage.delete(key)
        end
        if channel then
            for _, question in cairn.storage.list("question:" .. channel .. ":") do
                local pending = cairn.storage.get(question)
                if pending and pending.deliveryId == event.deliveryId then
                    cairn.storage.delete(question)
                end
            end
        end
        if silent then
            react(event.reply.source or event.reply.channel, event.reply.message, EMOJI.seen, false)
            cairn.storage.delete("thread:" .. event.reply.message)
            return { done = true }
        end

        local parts, uploads, attachments = prepareReply(event)
        local index = if event.state then event.state.chunk else 0
        -- Multiple messages may steer one turn. Discord should display its answer once.
        local nonce = string.sub((string.gsub(event.responseId or event.deliveryId, "-", "")), 1, 20)
        while index < #parts do
            local body: any = {
                content = parts[index + 1],
                allowed_mentions = { parse = cairn.array() },
                -- Deterministic nonces make retries idempotent within Discord's window.
                nonce = nonce .. tostring(index),
                enforce_nonce = true,
            }
            if index == 0 and not event.reply.threaded and channel == event.reply.channel and not event.reply.deferred then
                body.message_reference = { message_id = event.reply.message, fail_if_not_exists = false }
            end
            local last = index == #parts - 1
            local response
            if last and #uploads > 0 then
                body.attachments = attachments
                response = cairn.http.request({
                    method = "POST",
                    url = API .. "/channels/" .. channel .. "/messages",
                    headers = HEADERS,
                    multipart = { json = body, files = uploads },
                    auth = true,
                })
                if response.status == 413 or response.status == 403 or response.status == 400 then
                    body.attachments = nil
                    body.content ..= "\n\nDiscord could not attach the files. They are available in Cairn."
                    response = post(channel, body)
                end
            else
                response = post(channel, body)
            end
            if response.status == 429 then
                local seconds = if response.json and response.json.retry_after then response.json.retry_after else 5
                return { retryAfter = seconds, state = { chunk = index } }
            end
            if response.status >= 400 then
                error("rejected")
            end
            index += 1
        end
        local source, message = event.reply.source or channel, event.reply.message
        react(source, message, EMOJI.seen, false)
        react(source, message, if event.status == "completed" then EMOJI.done
            elseif event.status == "cancelled" then EMOJI.stopped
            else EMOJI.failed, true)
        cairn.storage.delete("thread:" .. event.reply.message)
        return { done = true }
    end,
}
