-- Repository activity and notifications as hooks for rules. GitHub has no push channel
-- Cairn can receive, so one durable timer polls each watched repository's events and
-- workflow runs, and the notifications, each on its own schedule, with conditional
-- requests: an unchanged answer (304) costs no rate limit. The first poll of a
-- repository only sets the starting point.
local github = require("./lib/github")

local API, HEADERS = github.API, github.HEADERS

local INTERVAL = 60
local MAX_INTERVAL = 3600
local MAX_REPOSITORIES = 40
local MAX_TEXT = 4000
local MAX_SEEN = 100
-- How soon to read again after Cairn's queue was full.
local FULL_RETRY = 15
local EVENTS_PAGE = 30
local MAX_EVENT_PAGES = 3
-- Seconds into the handler after which no other page is read, no other poll starts, and
-- delivery stops, each leaving the rest for later. A handler has 35, and one request may
-- take 15: the last one started still ends in time.
local PAGING_BUDGET = 10
local START_BUDGET = 10
local DELIVERY_BUDGET = 15
-- Requests left in the token's hour below which watching waits for the reset: agents'
-- git, gh and CI waits share the same limit.
local RESERVE = 1000

-- Host calls a handler makes before leaving the rest for a second later: the host stops a
-- handler at 99, and storage, timers, requests and emits each count.
local CALL_BUDGET = 80

local settings: any = {}
local generation = 0
local spent = 0
-- When the running handler began: every budget counts from there.
local began = os.clock()
-- When the rate limit resets, once its reserve is reached: no poll runs before.
local slowUntil = 0

-- Whether `calls` more host calls still fit this handler's budget.
local function spare(calls: number): boolean
    return spent + calls <= CALL_BUDGET
end

-- At most `limit` bytes, never splitting a UTF-8 character.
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

local function integer(value: any): number?
    return if type(value) == "number" and value == math.floor(value) and value >= 0 then value else nil
end

local function login(value: any): string?
    return if type(value) == "table" then text(value.login, 100) else nil
end

-- Event IDs are decimal and grow; compare them without losing precision.
local function newer(id: string, than: string): boolean
    if #id ~= #than then
        return #id > #than
    end
    return id > than
end

-- False when Cairn could not take the event now (a full queue, a store error): the
-- caller keeps its place and retries it. An invalid payload is skipped rather than
-- blocking every later event.
local function emit(name: string, id: string, payload: any): boolean
    spent += 1
    local ok, problem = pcall(cairn.hooks.emit, { name = name, id = id, payload = payload })
    return ok or string.find(tostring(problem), "invalid", 1, true) ~= nil
end

local function repositories(): { string }
    local list = {}
    for _, value in settings.watchRepositories or {} do
        local name = github.repository(value)
        if name and #list < MAX_REPOSITORIES then
            table.insert(list, name)
        end
    end
    return list
end

-- A GET that may answer 304. GitHub's X-Poll-Interval sets the next delay.
local function poll(path: string, validators: any): (any, number)
    local headers = table.clone(HEADERS)
    if validators.etag then
        headers["if-none-match"] = validators.etag
    elseif validators.modified then
        headers["if-modified-since"] = validators.modified
    end
    spent += 1
    local ok, response = pcall(cairn.http.request, { method = "GET", url = API .. path, headers = headers, auth = true })
    if not ok then
        return nil, INTERVAL
    end
    local remaining = tonumber(response.headers and response.headers["x-ratelimit-remaining"])
    local resets = tonumber(response.headers and response.headers["x-ratelimit-reset"])
    if remaining and resets and remaining < RESERVE then
        slowUntil = math.max(slowUntil, resets)
    end
    local requested = tonumber(response.headers and response.headers["x-poll-interval"])
    local delay = math.clamp(requested or INTERVAL, INTERVAL, MAX_INTERVAL)
    if response.status == 304 or response.status ~= 200 or type(response.json) ~= "table" then
        if response.status == 403 or response.status == 429 then
            local reset = tonumber(response.headers and response.headers["x-ratelimit-reset"])
            local wait = tonumber(response.headers and response.headers["retry-after"])
                or (if reset then reset - os.time() else nil)
                or 300
            delay = math.max(delay, wait)
        elseif response.status == 401 or response.status == 404 then
            -- A revoked token or a repository gone: nothing changes minute to minute.
            delay = MAX_INTERVAL
        end
        return nil, math.min(delay, MAX_INTERVAL)
    end
    validators.etag = response.headers.etag
    validators.modified = response.headers["last-modified"]
    return response.json, delay
end

local function link(repository: string, path: string?): string
    return "https://github.com/" .. repository .. (path or "")
end

-- GitHub's own spelling of the repository, as resources resolve it, rather than the
-- setting's: a restricted grant matches whatever case the owner typed.
local function spelled(value: any, repository: string): string
    local name = github.repository(value)
    return if name and string.lower(name) == string.lower(repository) then name else repository
end

local function base(event: any, repository: string): any
    local repo = if type(event.repo) == "table" then event.repo.name else nil
    return { repository = spelled(repo, repository), actorLogin = login(event.actor) or "ghost", createdAt = text(event.created_at, 40) }
end

local function with(target: any, fields: any): any
    for key, value in fields do
        target[key] = value
    end
    return target
end

local function labels(value: any): any
    local names = {}
    for _, label in value or {} do
        if type(label) == "table" and type(label.name) == "string" and #names < 50 then
            table.insert(names, text(label.name, 100))
        end
    end
    return cairn.array(names)
end

local function pull(value: any, repository: string, number: number?): any
    value = if type(value) == "table" then value else {}
    number = integer(value.number) or number
    return {
        number = number,
        title = text(value.title, 500),
        url = text(value.html_url, 2000) or (if number then link(repository, "/pull/" .. number) else nil),
        authorLogin = login(value.user),
        base = if type(value.base) == "table" then text(value.base.ref, 255) else nil,
        head = if type(value.head) == "table" then text(value.head.ref, 255) else nil,
        draft = if type(value.draft) == "boolean" then value.draft else nil,
        body = text(value.body),
    }
end

local function issue(value: any, repository: string): any
    value = if type(value) == "table" then value else {}
    local number = integer(value.number)
    return {
        number = number,
        title = text(value.title, 500),
        url = text(value.html_url, 2000) or (if number then link(repository, "/issues/" .. number) else nil),
        authorLogin = login(value.user),
        body = text(value.body),
        labels = labels(value.labels),
    }
end

-- One event of the Events API, as the hook it stands for.
local function translate(event: any, repository: string): (string?, any?)
    local kind, payload = event.type, if type(event.payload) == "table" then event.payload else {}
    local action = payload.action
    local common = base(event, repository)
    if kind == "PushEvent" then
        local ref = text(payload.ref, 255)
        if not ref then
            return nil, nil
        end
        local commits = {}
        for _, commit in payload.commits or {} do
            if type(commit) == "table" and #commits < 20 then
                table.insert(commits, {
                    sha = text(commit.sha, 40),
                    message = text(commit.message, 500),
                    authorName = if type(commit.author) == "table" then text(commit.author.name, 200) else nil,
                })
            end
        end
        local before, head = text(payload.before, 40), text(payload.head, 40)
        return "pushed", with(common, {
            ref = ref,
            branch = string.match(ref, "^refs/heads/(.+)$"),
            tag = string.match(ref, "^refs/tags/(.+)$"),
            before = before,
            head = head,
            commitCount = integer(payload.size) or (if #commits > 0 then #commits else nil),
            commits = cairn.array(commits),
            url = if before and head then link(repository, "/compare/" .. before .. "..." .. head) else link(repository),
        })
    elseif kind == "CreateEvent" or kind == "DeleteEvent" then
        local ref = text(payload.ref, 255)
        if not ref or (payload.ref_type ~= "branch" and payload.ref_type ~= "tag") then
            return nil, nil
        end
        return payload.ref_type .. (if kind == "CreateEvent" then "-created" else "-deleted"),
            with(common, { name = ref, url = link(repository) })
    elseif kind == "PullRequestEvent" then
        local names = { opened = "pull-request-opened", closed = "pull-request-closed", reopened = "pull-request-reopened" }
        if not names[action] then
            return nil, nil
        end
        local values = pull(payload.pull_request, repository, integer(payload.number))
        if not values.number then
            return nil, nil
        end
        if action == "closed" then
            local said = if type(payload.pull_request) == "table" then payload.pull_request else {}
            if said.merged == true or type(said.merged_at) == "string" then
                values.merged = true
            elseif said.merged == false then
                values.merged = false
            else
                -- The Events API trims pull requests: ask GitHub rather than guess. When it
                -- cannot say either, merged is left out instead of claiming false.
                spent += 1
                local full = github.get("/repos/" .. repository .. "/pulls/" .. values.number)
                if type(full) == "table" and type(full.merged) == "boolean" then
                    values.merged = full.merged
                end
            end
        end
        return names[action], with(common, values)
    elseif kind == "PullRequestReviewEvent" then
        local review = if type(payload.review) == "table" then payload.review else {}
        local values = pull(payload.pull_request, repository, nil)
        local state = if type(review.state) == "string" then string.lower(review.state) else nil
        if not values.number or not state then
            return nil, nil
        end
        return "pull-request-reviewed", with(common, {
            number = values.number,
            title = values.title,
            state = state,
            body = text(review.body),
            url = text(review.html_url, 2000) or values.url,
        })
    elseif kind == "PullRequestReviewCommentEvent" then
        local comment = if type(payload.comment) == "table" then payload.comment else {}
        local values = pull(payload.pull_request, repository, nil)
        if action ~= "created" or not values.number or type(comment.body) ~= "string" then
            return nil, nil
        end
        return "pull-request-review-comment", with(common, {
            number = values.number,
            path = text(comment.path, 1000),
            line = integer(comment.line),
            body = text(comment.body),
            url = text(comment.html_url, 2000) or values.url,
        })
    elseif kind == "IssuesEvent" then
        local names = { opened = "issue-opened", closed = "issue-closed", reopened = "issue-reopened", labeled = "issue-labeled" }
        local values = issue(payload.issue, repository)
        if not names[action] or not values.number then
            return nil, nil
        end
        if action == "labeled" then
            values.label = if type(payload.label) == "table" then text(payload.label.name, 100) else nil
            if not values.label then
                return nil, nil
            end
        elseif action == "closed" and type(payload.issue) == "table" then
            values.reason = text(payload.issue.state_reason, 40)
        end
        return names[action], with(common, values)
    elseif kind == "IssueCommentEvent" then
        local comment = if type(payload.comment) == "table" then payload.comment else {}
        local subject = if type(payload.issue) == "table" then payload.issue else {}
        local number = integer(subject.number)
        if action ~= "created" or not number or type(comment.body) ~= "string" then
            return nil, nil
        end
        return "issue-commented", with(common, {
            number = number,
            title = text(subject.title, 500),
            isPullRequest = type(subject.pull_request) == "table",
            body = text(comment.body),
            url = text(comment.html_url, 2000),
        })
    elseif kind == "CommitCommentEvent" then
        local comment = if type(payload.comment) == "table" then payload.comment else {}
        local sha = text(comment.commit_id, 40)
        if not sha or type(comment.body) ~= "string" then
            return nil, nil
        end
        return "commit-commented", with(common, {
            sha = sha,
            path = text(comment.path, 1000),
            body = text(comment.body),
            url = text(comment.html_url, 2000),
        })
    elseif kind == "ReleaseEvent" then
        local release = if type(payload.release) == "table" then payload.release else {}
        local tag = text(release.tag_name, 255)
        if action ~= "published" or not tag then
            return nil, nil
        end
        return "release-published", with(common, {
            tag = tag,
            name = text(release.name, 500),
            prerelease = release.prerelease == true,
            body = text(release.body),
            url = text(release.html_url, 2000),
        })
    elseif kind == "WatchEvent" then
        return "starred", common
    elseif kind == "ForkEvent" then
        local fork = if type(payload.forkee) == "table" then github.repository(payload.forkee.full_name) else nil
        if not fork then
            return nil, nil
        end
        return "forked", with(common, { fork = fork, url = link(fork) })
    end
    return nil, nil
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

local function events(repository: string, state: any): number
    local validators = { etag = state.eventsTag }
    local path = "/repos/" .. repository .. "/events?per_page=" .. EVENTS_PAGE
    local list, delay = poll(path, validators)
    if not list then
        return delay
    end
    state.eventsTag = validators.etag
    local latest = state.lastEvent
    local fresh = {}
    local page = 1
    while true do
        local older = false
        for _, event in list do
            local id = if type(event) == "table" and type(event.id) == "string" and string.match(event.id, "^%d+$") then event.id else nil
            if id then
                if state.lastEvent and newer(id, state.lastEvent) then
                    table.insert(fresh, 1, event)
                else
                    older = true
                end
                if not latest or newer(id, latest) then
                    latest = id
                end
            end
        end
        -- A full page of new events may hide more since the last poll: read on, a little.
        if not state.lastEvent or older or #list < EVENTS_PAGE or page >= MAX_EVENT_PAGES then
            break
        end
        -- Every page is read before any event is delivered: events are newest first, so a
        -- missing page would leave a gap behind the new position. Out of time or out of
        -- luck, the same events are read again later.
        if os.clock() - began > PAGING_BUDGET then
            state.eventsTag = nil
            return FULL_RETRY
        end
        page += 1
        local more, wait = poll(path .. "&page=" .. page, {})
        if not more then
            -- GitHub's own back-off (a rate limit, a revoked token) still applies.
            state.eventsTag = nil
            return math.max(wait, FULL_RETRY)
        end
        list = more
    end
    -- The first answer only marks where to start.
    if not state.lastEvent then
        state.lastEvent = latest or "0"
        return delay
    end
    for _, event in fresh do
        -- A closed pull request may cost a request: past the time or call budget, what is
        -- left is read again a second later from the last event delivered, saved on return.
        if os.clock() - began > DELIVERY_BUDGET or not spare(6) then
            state.eventsTag = nil
            return 1
        end
        local name, payload = translate(event, repository)
        if name and not emit(name, "event:" .. event.id, payload) then
            -- Read the same events again soon, from the first one not delivered.
            state.eventsTag = nil
            return FULL_RETRY
        end
        state.lastEvent = event.id
    end
    state.lastEvent = latest
    return delay
end

-- Runs still going that left the first page: each poll asks for a few of them again.
local MAX_PENDING = 30
local PENDING_CHECKS = 5

local function completed(repository: string, run: any, key: string): boolean
    local numbers = {}
    for _, pr in run.pull_requests or {} do
        if type(pr) == "table" and integer(pr.number) then
            table.insert(numbers, pr.number)
        end
    end
    return emit("workflow-run-completed", "run:" .. key, {
        repository = spelled(if type(run.repository) == "table" then run.repository.full_name else nil, repository),
        runId = run.id,
        attempt = integer(run.run_attempt) or 1,
        workflow = text(run.name, 500),
        conclusion = run.conclusion,
        branch = text(run.head_branch, 255),
        headSha = text(run.head_sha, 40),
        event = text(run.event, 100),
        actorLogin = login(run.triggering_actor) or login(run.actor),
        pullRequests = cairn.array(numbers),
        url = text(run.html_url, 2000),
        completedAt = text(run.updated_at, 40),
    })
end

-- The newest runs, any status: GitHub lists them by creation, so a long run finishing
-- after twenty newer ones would never appear among completed ones. Runs seen going are
-- remembered and, once off the page, asked for one by one until they end.
local function runs(repository: string, state: any): number
    local validators = { etag = state.runsTag }
    local answer, delay = poll("/repos/" .. repository .. "/actions/runs?per_page=20", validators)
    if not answer or type(answer.workflow_runs) ~= "table" then
        answer = nil
    end
    local first = state.runsSeen == nil
    if not answer and first then
        -- The first answer only marks where to start.
        return delay
    end
    if answer then
        state.runsTag = validators.etag
    end
    -- Decoded JSON arrays have a protected metatable that table.clone refuses: copy.
    local seen, kept = {}, {}
    for _, key in state.runsSeen or {} do
        seen[key] = true
        table.insert(kept, key)
    end
    local pending, listed = {}, {}
    for _, id in state.runsPending or {} do
        if integer(id) then
            table.insert(pending, id)
        end
    end
    local candidates, page = {}, {}
    if answer then
        for index = #answer.workflow_runs, 1, -1 do
            local run = answer.workflow_runs[index]
            local id = integer(run.id)
            if id then
                table.insert(page, id)
                table.insert(candidates, run)
            end
        end
        state.runsListed = cairn.array(page)
    end
    -- Unchanged (304), the page still lists the same runs, none of them ended.
    for _, id in if answer then page else state.runsListed or {} do
        listed[id] = true
    end
    -- Runs remembered as going and no longer listed, the longest unasked first,
    -- a few per poll.
    local checks, checked = 0, {}
    for _, id in table.clone(pending) do
        if not listed[id] and checks < PENDING_CHECKS and spare(10) and os.clock() - began < DELIVERY_BUDGET then
            checks += 1
            checked[id] = true
            spent += 1
            local run, _, status = github.get("/repos/" .. repository .. "/actions/runs/" .. string.format("%d", id))
            if type(run) == "table" and integer(run.id) == id then
                listed[id] = true
                table.insert(candidates, run)
            elseif status == 404 then
                table.remove(pending, table.find(pending, id) :: number)
            end
        end
    end
    for _, run in candidates do
        local id, attempt = integer(run.id) :: number, integer(run.run_attempt) or 1
        local key = string.format("%d:%d", id, attempt)
        local done = run.status == "completed" and type(run.conclusion) == "string" and type(run.head_sha) == "string"
        local at = table.find(pending, id)
        if done and not seen[key] and not first and (not spare(5) or os.clock() - began > DELIVERY_BUDGET) then
            -- Out of calls or time: the page is read again a second later.
            state.runsTag = nil
            delay = 1
            break
        end
        if done and not seen[key] then
            if not first and not completed(repository, run, key) then
                -- Read again soon: what is not delivered stays pending or unseen.
                state.runsTag = nil
                delay = FULL_RETRY
                break
            end
            seen[key] = true
            table.insert(kept, key)
        end
        if done and at then
            table.remove(pending, at)
        elseif not done and at and checked[id] then
            -- Still going: its turn passes, so runs waiting days for an approval never
            -- keep the others from being asked.
            table.remove(pending, at)
            table.insert(pending, id)
        elseif not done and not at and run.status ~= "completed" then
            table.insert(pending, id)
        end
    end
    while #kept > MAX_SEEN do
        table.remove(kept, 1)
    end
    while #pending > MAX_PENDING do
        table.remove(pending, 1)
    end
    state.runsSeen = cairn.array(kept)
    state.runsPending = cairn.array(pending)
    return delay
end

local function table_keys(set: any): { string }
    local keys = {}
    for key in set do
        table.insert(keys, key)
    end
    return keys
end

-- API URLs of a notification's subject, as the page a person opens.
local function page(value: any): string?
    local path = if type(value) == "string" then string.match(value, "^https://api%.github%.com/repos/(.+)$") else nil
    if not path then
        return nil
    end
    path = string.gsub(path, "/pulls/(%d+)$", "/pull/%1")
    path = string.gsub(path, "/commits/(%x+)$", "/commit/%1")
    return text("https://github.com/" .. path, 2000)
end

local function notifications(state: any): number
    local validators = { modified = state.modified }
    -- Read ones too: a review request read on a phone within the minute is still a hook.
    local list, delay = poll("/notifications?all=true&per_page=50", validators)
    if not list then
        return delay
    end
    local first = state.started ~= true
    state.started = true
    state.modified = validators.modified or state.modified
    -- Threads already handled in the latest second seen: another one updated in that same
    -- second is still new, and none of them is delivered twice.
    local handled = {}
    for _, id in state.handled or {} do
        handled[id] = true
    end
    local function settle(id: string, updated: string)
        if not state.since or updated > state.since then
            state.since = updated
            handled = {}
        end
        handled[id] = true
    end
    for index = #list, 1, -1 do
        local thread = list[index]
        local subject = if type(thread) == "table" and type(thread.subject) == "table" then thread.subject else nil
        local repository = if subject and type(thread.repository) == "table" then github.repository(thread.repository.full_name) else nil
        local updated = if subject then text(thread.updated_at, 40) else nil
        local id = if type(thread) == "table" and type(thread.id) == "string" then text(thread.id, 100) else nil
        local fresh = updated and id
            and (not state.since or updated > state.since or (updated == state.since and not handled[id]))
        if fresh and not first and repository and type(thread.reason) == "string" then
            if not spare(5) then
                -- Out of calls: asked again a second later, without the validator.
                state.modified = nil
                state.handled = cairn.array(table_keys(handled))
                return 1
            end
            local url = page(subject.url)
            local delivered = emit("notification", "notification:" .. id .. ":" .. updated, {
                threadId = id,
                reason = text(thread.reason, 100),
                title = text(subject.title, 500) or "",
                type = text(subject.type, 100) or "",
                repository = repository,
                -- Only issues and pull requests have a number; a release URL ends with an ID.
                number = if url then tonumber(string.match(url, "/issues/(%d+)$") or string.match(url, "/pull/(%d+)$")) else nil,
                url = url,
                updatedAt = updated,
            })
            if not delivered then
                -- Ask again without the validator, from the first one not delivered.
                state.modified = nil
                state.handled = cairn.array(table_keys(handled))
                return FULL_RETRY
            end
        end
        if fresh then
            settle(id, updated)
        end
    end
    state.handled = cairn.array(table_keys(handled))
    return delay
end

-- What one timer polls: each watched repository's events and runs, then notifications.
local function keys(): { string }
    local list = {}
    for _, repository in repositories() do
        table.insert(list, "events:" .. repository)
        table.insert(list, "runs:" .. repository)
    end
    if settings.watchNotifications == true then
        table.insert(list, "notifications")
    end
    return list
end

-- One poll of a key, with its state loaded and saved around it; the delay until its next.
local function work(key: string): number
    if key == "notifications" then
        local state = load("notifications")
        local delay = notifications(state)
        save("notifications", state)
        return delay
    end
    local kind, name = string.match(key, "^(%a+):(.+)$")
    local repository = name :: string
    local stored = "repository:" .. repository
    local state = load(stored)
    local delay = (if kind == "runs" then runs else events)(repository, state)
    save(stored, state)
    return delay
end

-- Replaces the one pending timer with one meant for `at`. The timer carries the worker's
-- generation, so one from an earlier worker does nothing, and when it is meant to fire,
-- so one released early (as tests do) polls what it was set for. A refusal raises: the
-- handler fails visibly and is retried, rather than the chain stopping without a trace.
local function arm(schedule: any, at: number)
    local wait = math.clamp(math.ceil(at - os.time()), 1, MAX_INTERVAL)
    if type(schedule.timer) == "string" then
        spent += 1
        pcall(cairn.timers.cancel, schedule.timer)
    end
    spent += 1
    schedule.timer = cairn.timers.after(wait, "watch", { generation = generation, at = math.max(at, os.time() + 1) })
end

-- When the earliest key is due.
local function soonest(schedule: any, now: number): number
    local at = now + MAX_INTERVAL
    for _, key in keys() do
        at = math.min(at, schedule.due[key] or now)
    end
    return at
end

return {
    start = function(event: any)
        settings = event.settings or {}
        spent = 0
        local previous = load("watch")
        generation = (integer(previous.generation) or 0) + 1
        save("watch", { generation = generation })
        -- What is no longer watched forgets where it was: watching it again starts from
        -- then, rather than replaying what happened meanwhile.
        local watched = {}
        for _, repository in repositories() do
            watched["repository:" .. repository] = true
        end
        spent += 1
        local ok, stored = pcall(cairn.storage.list, "repository:")
        for _, key in if ok then stored else {} do
            if not watched[key] and spare(10) then
                spent += 1
                pcall(cairn.storage.delete, key)
            end
        end
        if settings.watchNotifications ~= true then
            spent += 1
            pcall(cairn.storage.delete, "notifications")
        end
        -- The first polls spread over a minute; every key then keeps its own schedule.
        local schedule = load("schedule")
        local now = os.time()
        schedule.due = {}
        for index, repository in repositories() do
            local first = now + 1 + (index - 1) % INTERVAL
            schedule.due["events:" .. repository] = first
            schedule.due["runs:" .. repository] = first
        end
        if settings.watchNotifications == true then
            schedule.due.notifications = now + 1
        end
        if #keys() > 0 then
            arm(schedule, soonest(schedule, now))
        elseif type(schedule.timer) == "string" then
            spent += 1
            pcall(cairn.timers.cancel, schedule.timer)
            schedule.timer = nil
        end
        save("schedule", schedule)
        return nil
    end,

    -- Polls the keys due, earliest first, within the handler's time and call budgets: those
    -- left wait a second. A refused or slow key only delays itself.
    timer = function(event: any)
        local payload = event.payload or {}
        if event.name ~= "watch" or payload.generation ~= generation then
            return nil
        end
        spent = 0
        began = os.clock()
        local schedule = load("schedule")
        schedule.due = if type(schedule.due) == "table" then schedule.due else {}
        -- The next tick is set before any poll, so an error in one never ends the chain.
        schedule.timer = nil
        local now = math.max(os.time(), tonumber(payload.at) or 0)
        arm(schedule, now + INTERVAL)
        save("schedule", schedule)
        local due = {}
        for _, key in keys() do
            schedule.due[key] = schedule.due[key] or now
            if schedule.due[key] <= now then
                table.insert(due, key)
            end
        end
        table.sort(due, function(a, b)
            return schedule.due[a] < schedule.due[b]
        end)
        for _, key in due do
            if os.clock() - began > START_BUDGET or not spare(20) then
                break
            end
            -- Near the token's limit, nothing polls before its reset.
            if slowUntil > now then
                schedule.due[key] = math.min(slowUntil, now + MAX_INTERVAL)
                continue
            end
            local ok, delay = pcall(work, key)
            delay = if ok then delay else INTERVAL
            schedule.due[key] = now + math.max(delay, math.min(slowUntil - now, MAX_INTERVAL), 1)
        end
        -- Keys no longer watched are dropped from the schedule.
        local current = {}
        for _, key in keys() do
            current[key] = schedule.due[key]
        end
        schedule.due = current
        arm(schedule, soonest(schedule, now))
        save("schedule", schedule)
        return nil
    end,
}
