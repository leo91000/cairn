-- Repository webhooks and the separately polled personal notifications feed rules.
local github = require("./lib/github")

local API, HEADERS = github.API, github.HEADERS

local INTERVAL = 60
local MAX_INTERVAL = 3600
local MAX_REPOSITORIES = 40
local MAX_TEXT = 4000
-- How soon to read again after Cairn's queue was full.
local FULL_RETRY = 15
-- Requests left in the token's hour below which watching waits for the reset: agents'
-- git, gh and CI waits share the same limit.
local RESERVE = 1000

-- Host calls a handler makes before leaving the rest for a second later: the host stops a
-- handler at 99, and storage, timers, requests and emits each count.
local CALL_BUDGET = 80

local settings: any = {}
local generation = 0
local spent = 0
-- When the rate limit resets, once its reserve is reached: no poll runs before.
local slowUntil = 0
local accessValidators: any = {}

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

-- Account-wide rate information applies to both the notifications feed and the
-- repository access checks that protect webhook rules.
local function conditionalGet(path: string, validators: any): any
    local headers = table.clone(HEADERS)
    if validators.etag then
        headers["if-none-match"] = validators.etag
    elseif validators.modified then
        headers["if-modified-since"] = validators.modified
    end
    spent += 1
    local ok, response = pcall(cairn.http.request, { method = "GET", url = API .. path, headers = headers, auth = true })
    if not ok then
        return nil
    end
    local remaining = tonumber(response.headers["x-ratelimit-remaining"])
    local resets = tonumber(response.headers["x-ratelimit-reset"])
    if remaining and resets and remaining < RESERVE then
        slowUntil = math.max(slowUntil, resets)
    end
    local retry = tonumber(response.headers["retry-after"])
    local message = if type(response.json) == "table" and type(response.json.message) == "string" then string.lower(response.json.message) else ""
    if response.status == 429 or (response.status == 403 and (retry or string.find(message, "rate limit", 1, true))) then
        slowUntil = math.max(slowUntil, os.time() + (retry or 300))
    end
    return response
end

-- A GET that may answer 304. GitHub's X-Poll-Interval sets the next delay.
local function poll(path: string, validators: any): (any, number)
    local response = conditionalGet(path, validators)
    if not response then
        return nil, INTERVAL
    end
    local requested = tonumber(response.headers["x-poll-interval"])
    local delay = math.clamp(requested or INTERVAL, INTERVAL, MAX_INTERVAL)
    if response.status ~= 200 or type(response.json) ~= "table" then
        if response.status == 403 or response.status == 429 then
            local reset = tonumber(response.headers["x-ratelimit-reset"])
            local wait = tonumber(response.headers["retry-after"])
                or (if reset then reset - os.time() else nil)
                or 300
            delay = math.max(delay, wait)
        elseif response.status == 401 or response.status == 404 then
            delay = MAX_INTERVAL
        end
        return nil, math.min(delay, MAX_INTERVAL)
    end
    validators.etag = response.headers.etag
    validators.modified = response.headers["last-modified"]
    return response.json, delay
end

local function ensureRepositoryAccess(repository: string)
    if slowUntil > os.time() then
        cairn.fail("GitHub asked Cairn to wait before checking repository access.")
    end
    local key = string.lower(repository)
    local validators = accessValidators[key] or {}
    local response = conditionalGet("/repos/" .. repository, validators)
    if response and response.status == 304 and (validators.etag or validators.modified) then
        return
    end
    if response and response.status == 200 and type(response.json) == "table"
        and type(response.json.full_name) == "string" and string.lower(response.json.full_name) == key then
        accessValidators[key] = { etag = response.headers.etag, modified = response.headers["last-modified"] }
        return
    end
    accessValidators[key] = nil
    cairn.fail("GitHub repository access could not be verified.")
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

-- A full commit SHA, or nil.
local function sha(value: any): string?
    return if type(value) == "string" and #value == 40 and string.match(value, "^%x+$") then string.lower(value) else nil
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
        baseSha = if type(value.base) == "table" then sha(value.base.sha) else nil,
        headSha = if type(value.head) == "table" then sha(value.head.sha) else nil,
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

-- Translate the projected GitHub delivery into the existing hook contract.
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
            commitCount = if payload.commitCountUnknown then nil else integer(payload.size) or #commits,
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
        local names = {
            opened = "pull-request-opened", closed = "pull-request-closed", reopened = "pull-request-reopened",
            synchronize = "pull-request-synchronized", edited = "pull-request-base-changed",
        }
        local changes = if type(payload.changes) == "table" and type(payload.changes.base) == "table" then payload.changes.base else nil
        if not names[action] or (action == "edited" and not changes) then
            return nil, nil
        end
        local values = pull(payload.pull_request, repository, integer(payload.number))
        if not values.number then
            return nil, nil
        end
        if action == "synchronize" then
            values.before = sha(payload.before)
            values.headSha = sha(payload.after) or values.headSha
        elseif action == "edited" then
            values.previousBase = if type(changes.ref) == "table" then text(changes.ref.from, 255) else nil
            values.previousBaseSha = if type(changes.sha) == "table" then sha(changes.sha.from) else nil
        end
        if action == "closed" then
            local said = if type(payload.pull_request) == "table" then payload.pull_request else {}
            if said.merged == true or type(said.merged_at) == "string" then
                values.merged = true
            elseif said.merged == false then
                values.merged = false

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

local eventTypes = {
    push = "PushEvent", create = "CreateEvent", delete = "DeleteEvent",
    pull_request = "PullRequestEvent", pull_request_review = "PullRequestReviewEvent",
    pull_request_review_comment = "PullRequestReviewCommentEvent",
    issues = "IssuesEvent", issue_comment = "IssueCommentEvent", commit_comment = "CommitCommentEvent",
    release = "ReleaseEvent", star = "WatchEvent", fork = "ForkEvent",
}

local function eventTime(name: string, payload: any): string?
    local action = payload.action
    local occurrence
    if name == "issue_comment" or name == "commit_comment" or name == "pull_request_review_comment" then
        occurrence = payload.comment and payload.comment.created_at
    elseif name == "release" then
        occurrence = payload.release and payload.release.published_at
    elseif name == "pull_request_review" and action == "submitted" then
        occurrence = payload.review and payload.review.submitted_at
    elseif name == "pull_request" or name == "issues" then
        local item = payload.pull_request or payload.issue
        if item then
            occurrence = if action == "opened" then item.created_at
                elseif action == "closed" then item.closed_at else item.updated_at
        end
    end
    if type(occurrence) == "string" then
        return occurrence
    end
    if type(payload.receivedAt) == "number" and payload.receivedAt > 0 then
        return os.date("!%Y-%m-%dT%H:%M:%SZ", payload.receivedAt)
    end
    return nil
end

-- A hook no rule listens to only serves to try rules: one a minute is enough, and a
-- failure loses it.
local sampled = {}
local unsampledUntil = 0

local function deliver(name: string, listeners: { string }, send: () -> ())
    if table.find(listeners, name) then
        send()
        return
    end
    if math.max(slowUntil, unsampledUntil) > os.time() or (sampled[name] or 0) + 60 > os.time() then
        return
    end
    sampled[name] = os.time()
    -- When GitHub asks to wait here, only samples do: an event a rule listens to makes
    -- its own request.
    local slow = slowUntil
    pcall(send)
    unsampledUntil = slowUntil
    slowUntil = slow
end

local function webhook(event: any)
    local repository = github.repository(event.repository)
    local payload = event.payload
    if not repository or type(payload) ~= "table" or type(event.id) ~= "string" then
        return
    end
    local enabled = false
    for _, watched in repositories() do
        if string.lower(watched) == string.lower(repository) then
            enabled = true
            break
        end
    end
    if not enabled then
        return
    end
    local kind = eventTypes[event.name]
    local run = payload.workflow_run
    if not kind and (event.name ~= "workflow_run" or type(run) ~= "table" or not integer(run.id)
        or run.status ~= "completed" or type(run.head_sha) ~= "string" or type(run.conclusion) ~= "string") then
        return
    end
    spent = 0
    local listeners = event.listeningHooks or {}
    if event.name == "workflow_run" then
        deliver("workflow-run-completed", listeners, function()
            if slowUntil > os.time() then
                cairn.fail("GitHub asked Cairn to wait before checking workflow access.")
            end
            local path = string.format("/repos/%s/actions/runs/%d", repository, run.id)
            local access = conditionalGet(path, {})
            if not access or access.status ~= 200 or type(access.json) ~= "table" or integer(access.json.id) ~= run.id then
                cairn.fail("GitHub workflow access could not be verified.")
            end
            run.actor = run.actor or payload.sender
            local key = string.format("%d:%d", run.id, integer(run.run_attempt) or 1)
            if not completed(repository, run, key) then
                cairn.fail("The workflow event could not enter the hook queue.")
            end
        end)
        return
    end
    if event.name == "push" then
        payload.head = payload.after
        for _, commit in payload.commits or {} do
            commit.sha = commit.id
        end
    end
    local name, hook = translate({ type = kind, repo = { name = repository }, actor = payload.sender,
        created_at = eventTime(event.name, payload), payload = payload }, repository)
    if not name then
        return
    end
    deliver(name, listeners, function()
        ensureRepositoryAccess(repository)
        if not emit(name, event.id, hook) then
            cairn.fail("The repository event could not enter the hook queue.")
        end
    end)
end

local function arm(schedule: any, delay: number)
    if type(schedule.timer) == "string" then
        pcall(cairn.timers.cancel, schedule.timer)
    end
    local wait = math.clamp(delay, 1, MAX_INTERVAL)
    schedule.timer = cairn.timers.after(wait, "watch", { generation = generation, at = os.time() + wait })
end

return {
    webhook = webhook,

    start = function(event: any)
        settings = event.settings or {}
        accessValidators = {}
        spent = 0
        local previous = load("watch")
        generation = (integer(previous.generation) or 0) + 1
        save("watch", { generation = generation })
        local schedule = load("schedule")
        if settings.watchNotifications == true then
            arm(schedule, 1)
        else
            if type(schedule.timer) == "string" then
                pcall(cairn.timers.cancel, schedule.timer)
            end
            schedule.timer = nil
            pcall(cairn.storage.delete, "notifications")
        end
        save("schedule", { timer = schedule.timer })
    end,

    timer = function(event: any)
        local payload = event.payload or {}
        if event.name ~= "watch" or payload.generation ~= generation or settings.watchNotifications ~= true then
            return
        end
        spent = 0
        local schedule = load("schedule")
        schedule.timer = nil
        arm(schedule, INTERVAL)
        save("schedule", schedule)
        local now = math.max(os.time(), tonumber(payload.at) or 0)
        if slowUntil <= now then
            local state = load("notifications")
            local ok, delay = pcall(notifications, state)
            save("notifications", state)
            arm(schedule, math.max(if ok then delay else INTERVAL, slowUntil - now))
        else
            arm(schedule, slowUntil - now)
        end
        save("schedule", schedule)
    end,
}
