-- Pull request reads for rules and agents: one by number, or the open ones of a
-- repository by branch, with GitHub's own merge state and the current commits of both
-- branches. Cairn checks the repository against the caller's grant before this runs.
local github = require("./lib/github")

local PAGE = 50
local DEFAULT_LIMIT = 50
local MAX_LIMIT = 100
local MAX_VIEWER_PAGES = 20
local MAX_VIEWER_SCAN_SECONDS = 15
local DEFAULT_CONFLICT_LIMIT = 20
-- How long to wait when GitHub fails without saying: a read is safe to repeat.
local UNAVAILABLE_RETRY = 30
local THROTTLE_PREFIX = "pullRequestReadThrottle:"
local THROTTLE_MESSAGE = "GitHub's rate limit for this account is reached."
local SECONDARY_DELAY = 60
local SECONDARY_MAX_DELAY = 3600

local FIELDS = [[
fragment CairnPull on PullRequest {
  number title url state isDraft mergeable updatedAt
  author { login }
  headRefName headRefOid baseRefName baseRefOid
  baseRef { target { oid } }
  headRepository { nameWithOwner }
}
]]

local ONE = FIELDS .. [[
query CairnPullRequest($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    nameWithOwner
    pullRequest(number: $number) { ...CairnPull }
  }
}
]]

local OPEN = FIELDS .. [[
query CairnOpenPullRequests($owner: String!, $name: String!, $base: String, $head: String, $first: Int!, $after: String) {
  repository(owner: $owner, name: $name) {
    nameWithOwner
    pullRequests(states: [OPEN], baseRefName: $base, headRefName: $head, first: $first, after: $after,
      orderBy: { field: UPDATED_AT, direction: DESC }) {
      pageInfo { hasNextPage endCursor }
      nodes { ...CairnPull }
    }
  }
}
]]

local MINE = FIELDS .. [[
query CairnMyPullRequests($first: Int!, $after: String) {
  viewer {
    login
    pullRequests(states: [OPEN], first: $first, after: $after,
      orderBy: { field: CREATED_AT, direction: ASC }) {
      pageInfo { hasNextPage endCursor }
      nodes {
        ...CairnPull
        repository { nameWithOwner isArchived }
        headRepository { isArchived }
        headRef { target { oid } }
        potentialMergeCommit { parents(first: 2) { nodes { oid } } }
      }
    }
  }
}
]]

local LIVE_REFS = [[
query CairnPullRequestRefs($owner: String!, $name: String!, $number: Int!) {
  viewer { login }
  repository(owner: $owner, name: $name) {
    isArchived
    pullRequest(number: $number) {
      state mergeable author { login }
      headRepository { isArchived }
      headRef { target { oid } }
      baseRef { target { oid } }
    }
  }
}
]]

local MERGEABLE = { MERGEABLE = "mergeable", CONFLICTING = "conflicting" }
local STATES = { OPEN = "open", CLOSED = "closed", MERGED = "merged" }
local VIEWER_REQUIRED = {
    number = true, state = true, author = true, repository = true,
    headRepository = true, headRef = true, baseRef = true,
}

-- At most `limit` bytes, never splitting a UTF-8 character.
local function text(value: any, limit: number): string?
    if type(value) ~= "string" then
        return nil
    end
    if #value <= limit then
        return value
    end
    local cut = utf8.offset(value, 0, limit + 1) or (limit + 1)
    return string.sub(value, 1, cut - 1)
end

local function sha(value: any): string?
    return if type(value) == "string" and #value == 40 and string.match(value, "^%x+$") then string.lower(value) else nil
end

-- What a rule or an agent reads of a pull request.
local function shape(node: any, repository: string): any
    local state = STATES[node.state] or "closed"
    local mergeable = MERGEABLE[node.mergeable] or "unknown"
    local baseTip = if type(node.baseRef) == "table" and type(node.baseRef.target) == "table" then sha(node.baseRef.target.oid) else nil
    return {
        repository = repository,
        number = node.number,
        title = text(node.title, 500),
        url = text(node.url, 2000),
        state = state,
        draft = node.isDraft == true,
        authorLogin = if type(node.author) == "table" then text(node.author.login, 100) else nil,
        base = text(node.baseRefName, 255),
        head = text(node.headRefName, 255),
        -- The base branch's current commit; the recorded one only once that branch is gone.
        baseSha = baseTip or sha(node.baseRefOid),
        headSha = sha(node.headRefOid),
        headRepository = if type(node.headRepository) == "table" then github.repository(node.headRepository.nameWithOwner) else nil,
        mergeable = mergeable,
        conflicting = state == "open" and mergeable == "conflicting",
        updatedAt = text(node.updatedAt, 40),
    }
end

local function secondary_limit(message: any): boolean
    return type(message) == "string" and string.find(string.lower(message), "secondary rate limit", 1, true) ~= nil
end

-- GraphQL can report rate limits in the error body of an HTTP 200 response.
local function limited(response: any): (number?, boolean?)
    local headers = response.headers or {}
    local retry = tonumber(headers["retry-after"])
    local reset = tonumber(headers["x-ratelimit-reset"])
    local exhausted = headers["x-ratelimit-remaining"] == "0"
    local message = if type(response.json) == "table" then response.json.message else nil
    local errors = if type(response.json) == "table" then response.json.errors else nil
    local graphqlLimit = false
    for _, problem in if type(errors) == "table" then errors else {} do
        if type(problem) == "table" and (problem.type == "RATE_LIMITED" or secondary_limit(problem.message)) then
            graphqlLimit = true
            break
        end
    end
    if graphqlLimit or response.status == 429
        or (response.status == 403 and (retry or exhausted or secondary_limit(message)))
    then
        local primary = if exhausted and reset then reset - os.time() else nil
        if retry or primary then
            return math.max(retry or 0, primary or 0, 1)
        end
        return SECONDARY_DELAY, true
    end
    return nil
end

local function throttle_state(instance: string?, now: number, prune: boolean?): (number, number)
    local expires, previousDelay = 0, 0
    for _, key in cairn.call("storage.list", { instance = instance, prefix = THROTTLE_PREFIX }) do
        local deadlineText, delayText = string.match(string.sub(key, #THROTTLE_PREFIX + 1), "^(%d+):?(%d*)$")
        local deadline, delay = tonumber(deadlineText) or 0, tonumber(delayText) or 0
        expires = math.max(expires, deadline)
        if delay > 0 and deadline > now - SECONDARY_MAX_DELAY then
            previousDelay = math.max(previousDelay, delay)
        elseif prune and deadline <= now then
            cairn.call("storage.delete", { instance = instance, key = key })
        end
    end
    return expires, previousDelay
end

local function throttle(seconds: number, shared: boolean?, instance: string?, secondary: boolean?): any
    if shared then
        local now = os.time()
        local existing, previousDelay = throttle_state(instance, now, true)
        local secondaryDelay = if secondary then math.min(math.max(SECONDARY_DELAY, previousDelay * 2), SECONDARY_MAX_DELAY) else nil
        -- os.time() truncates the current second. Round up the relative cutoff.
        local deadline = now + math.ceil(math.max(seconds, secondaryDelay or 0)) + 1
        if deadline > existing or secondaryDelay then
            -- One key per deadline, so concurrent calls cannot shorten the cooldown.
            local key = THROTTLE_PREFIX .. tostring(deadline) .. (if secondaryDelay then ":" .. tostring(secondaryDelay) else "")
            cairn.call("storage.set", { instance = instance, key = key, value = true })
        end
        seconds = math.max(deadline, existing) - now
    end
    return { retryAfter = seconds, error = THROTTLE_MESSAGE }
end

local function request_read(method: string, path: string, body: any, instance: string?, missingAllowed: boolean?, shared: boolean?): (any, any, boolean?)
    if shared then
        local now = os.time()
        local remaining = throttle_state(instance, now) - now
        if remaining > 0 then
            return nil, { retryAfter = remaining, error = THROTTLE_MESSAGE }, true
        end
    end
    local response, code = github.request(method, path, body, instance)
    if not response then
        local reason = code or ""
        if string.find(reason, "rate_limited", 1, true) then
            return nil, throttle(UNAVAILABLE_RETRY, shared, instance), true
        end
        if string.find(reason, "unavailable", 1, true) then
            return nil, { retryAfter = UNAVAILABLE_RETRY, error = "GitHub is unavailable." }
        end
        if string.find(reason, "forbidden", 1, true) then
            cairn.fail("Cairn refused this read: the agent no longer holds this GitHub account or repository.")
        end
        cairn.fail(github.problem(nil, code) or "GitHub is unavailable.")
    end
    local wait, secondary = limited(response)
    if wait then
        return nil, throttle(wait, shared, instance, secondary), true
    end
    if response.status >= 500 then
        return nil, { retryAfter = UNAVAILABLE_RETRY, error = "GitHub is unavailable." }
    end
    if missingAllowed and (response.status == 404 or response.status == 403
        or (response.status >= 300 and response.status < 400))
    then
        return nil, nil
    end
    local failure = github.problem(response, code)
    if failure then
        cairn.fail(failure)
    end
    return response.json, nil
end

-- One GraphQL read: its data, or a reply asking Cairn to read again later. GitHub
-- withholds what this account may not see (an inaccessible fork, a SAML-protected
-- organization) as null with an error at its path. A withheld field of a pull request
-- reads as absent; a pull request of a listing withheld whole is left out and counted,
-- instead of failing every other one.
local function read(query: string, variables: any, instance: string?, options: { root: string?, author: string? }?): (any, any, { [number]: boolean }, boolean?)
    local root = (options and options.root) or "repository"
    local author = options and options.author
    local reply, retry, throttled = request_read("POST", "/graphql", { query = query, variables = variables }, instance, author ~= nil, options ~= nil)
    if retry then
        return nil, retry, {}, throttled
    end
    if not reply then
        return nil, nil, {}
    end
    local errors = reply.errors
    local withheld = {}
    for _, problem in if type(errors) == "table" then errors else {} do
        problem = if type(problem) == "table" then problem else {}
        local path = if type(problem.path) == "table" then problem.path else {}
        local inPull = path[1] == "repository" and path[2] == "pullRequest" and #path >= 3
        local inNode = path[1] == root and path[2] == "pullRequests" and path[3] == "nodes" and #path >= 4
        if author and (problem.type == "FORBIDDEN" or problem.type == "NOT_FOUND") then
            return nil, nil, {}
        elseif inNode and (#path == 4 or (root == "viewer" and VIEWER_REQUIRED[path[5]])) then
            withheld[path[4]] = true
        elseif inPull or inNode then
            -- Optional fields stay absent; without a test merge, a clean result
            -- is sent for direct confirmation instead of skipping the pull request.
        elseif problem.type == "NOT_FOUND" then
            cairn.fail("GitHub could not find this repository or pull request, or this account can't read it.")
        else
            cairn.fail("GitHub returned an incomplete response.")
        end
    end
    local data = if type(reply.data) == "table" then reply.data else {}
    if author and (type(data.viewer) ~= "table" or data.viewer.login ~= author) then
        return nil, nil, {}
    end
    local result = data[root]
    if type(result) ~= "table" then
        if author then
            return nil, nil, {}
        end
        if root == "viewer" then
            cairn.fail("GitHub could not read the connected account's pull requests.")
        end
        cairn.fail("GitHub could not find this repository, or this account can't read it.")
    end
    return result, nil, withheld
end

local function target(input: any): (string, string, string)
    local repository = github.repository(input.repository)
    if not repository then
        cairn.fail("Name the repository as owner/name.")
    end
    local owner, name = string.match(repository, "^([^/]+)/(.+)$")
    return repository, owner, name
end

local function one(input: any, instance: string?): any
    local repository, owner, name = target(input)
    local found, retry = read(ONE, { owner = owner, name = name, number = input.number }, instance)
    if retry then
        return retry
    end
    if type(found.pullRequest) ~= "table" then
        cairn.fail("GitHub could not find this pull request.")
    end
    return shape(found.pullRequest, github.repository(found.nameWithOwner) or repository)
end

local function open(input: any, instance: string?): any
    local repository, owner, name = target(input)
    local limit = math.clamp(math.floor(tonumber(input.limit) or DEFAULT_LIMIT), 1, MAX_LIMIT)
    local list, after, more, unreadable = {}, nil, true, 0
    while more and #list < limit do
        local found, retry, withheld = read(OPEN, {
            owner = owner, name = name, base = input.base, head = input.head,
            first = math.min(PAGE, limit - #list), after = after,
        }, instance)
        if retry then
            return retry
        end
        for _ in withheld do
            unreadable += 1
        end
        repository = github.repository(found.nameWithOwner) or repository
        local page = if type(found.pullRequests) == "table" then found.pullRequests else {}
        for _, node in page.nodes or {} do
            if type(node) == "table" and #list < limit then
                table.insert(list, shape(node, repository))
            end
        end
        local info = if type(page.pageInfo) == "table" then page.pageInfo else {}
        more = info.hasNextPage == true and type(info.endCursor) == "string"
        after = info.endCursor
    end
    return { repository = repository, pullRequests = cairn.array(list), truncated = more, unreadable = unreadable }
end

local function compared_cleanly(node: any, head: string, base: string): boolean
    local merge = node.potentialMergeCommit
    local parents = if type(merge) == "table" and type(merge.parents) == "table" then merge.parents.nodes else nil
    if type(parents) ~= "table" or type(parents[1]) ~= "table" or type(parents[2]) ~= "table" then
        return false
    end
    local first, second = sha(parents[1].oid), sha(parents[2].oid)
    return (first == base and second == head) or (first == head and second == base)
end

local function scan_candidate(node: any, owners: { [string]: boolean }, viewer: string): (any, boolean)
    if type(node) ~= "table" or type(node.repository) ~= "table" then
        return nil, true
    end
    local repository = github.repository(node.repository.nameWithOwner)
    local owner = if repository then string.match(repository, "^([^/]+)/") else nil
    if not repository or not owner then
        return nil, true
    end
    if not owners[string.lower(owner)] or node.repository.isArchived == true then
        return nil, false
    end
    if node.headRepository == nil or node.headRef == nil or node.baseRef == nil then
        -- GitHub returns null for a deleted repository or branch, without an error.
        return nil, false
    end
    if node.repository.isArchived ~= false or type(node.headRepository) ~= "table"
        or type(node.headRepository.isArchived) ~= "boolean"
    then
        return nil, true
    end
    if node.headRepository.isArchived then
        return nil, false
    end
    local pr = shape(node, repository)
    if node.state == "CLOSED" or node.state == "MERGED" or (pr.authorLogin and pr.authorLogin ~= viewer) then
        return nil, false
    end
    local head = if type(node.headRef) == "table" then node.headRef.target else nil
    local liveHead = if type(head) == "table" then sha(head.oid) else nil
    local base = if type(node.baseRef) == "table" then node.baseRef.target else nil
    local liveBase = if type(base) == "table" then sha(base.oid) else nil
    if pr.state ~= "open" or pr.authorLogin ~= viewer or type(pr.number) ~= "number"
        or not liveHead or not liveBase
    then
        return nil, true
    end
    if pr.headSha ~= liveHead or (pr.mergeable == "mergeable" and not compared_cleanly(node, liveHead, liveBase)) then
        -- A clean result can remain from a previous comparison. Only skip it
        -- when GitHub's test merge includes both current branch commits.
        pr.mergeable = "unknown"
        pr.conflicting = false
    end
    pr.headSha = liveHead
    return pr, false
end

-- Uses the connected account's own pull requests. Sort by creation to keep updates
-- to a branch from moving an older pull request behind the cursor during a scan.
local function my_conflicts(input: any, instance: string?): any
    local owners: { [string]: boolean } = {}
    for _, owner in input.owners do
        owners[string.lower(owner)] = true
    end
    local candidates, seen, cursors = {}, {}, {}
    local viewer = nil
    local after = if input.cursor and input.cursor ~= "" then input.cursor else nil
    if after then
        cursors[after] = true
    end
    local checked, unknown, unreadable = 0, 0, 0
    local more = true
    local deferred = nil
    local started = os.time()
    local limit = input.limit or DEFAULT_CONFLICT_LIMIT
    for _ = 1, MAX_VIEWER_PAGES do
        local first = math.min(PAGE, limit - #candidates)
        local found, retry, withheld, throttled = read(MINE, { first = first, after = after }, instance, { root = "viewer" })
        if retry then
            if throttled or not viewer then
                return retry
            end
            deferred = retry.retryAfter
            break
        end
        if type(found.login) ~= "string" or (viewer and found.login ~= viewer) then
            cairn.fail("The connected GitHub account changed during the scan.")
        end
        viewer = found.login
        local page = found.pullRequests
        if type(page) ~= "table" or type(page.nodes) ~= "table" or type(page.pageInfo) ~= "table"
            or type(page.pageInfo.hasNextPage) ~= "boolean"
        then
            cairn.fail("GitHub returned an incomplete pull request page.")
        end
        for _ in withheld do
            unreadable += 1
        end
        for index, node in page.nodes do
            if withheld[index - 1] then
                continue
            end
            local pr, incomplete = scan_candidate(node, owners, viewer)
            if incomplete then
                unreadable += 1
            elseif pr then
                local key = pr.repository .. "#" .. tostring(pr.number)
                if not seen[key] then
                    seen[key] = true
                    checked += 1
                    if pr.mergeable == "unknown" then
                        unknown += 1
                    end
                    if pr.mergeable ~= "mergeable" then
                        table.insert(candidates, pr)
                    end
                end
            end
        end
        more = page.pageInfo.hasNextPage
        if not more then
            break
        end
        local cursor = page.pageInfo.endCursor
        if type(cursor) ~= "string" or cursor == "" or cursors[cursor] then
            cairn.fail("GitHub returned an invalid pull request page cursor.")
        end
        cursors[cursor] = true
        after = cursor
        -- Stop between complete pages. Leave time for one more request in the
        -- plugin host's deadline before starting it.
        if #candidates >= limit or os.time() - started >= MAX_VIEWER_SCAN_SECONDS then
            break
        end
    end
    return {
        viewer = viewer, checked = checked, unknown = unknown, unreadable = unreadable,
        pullRequests = cairn.array(candidates), truncated = more,
        nextCursor = if more then after else "", deferredSeconds = deferred,
    }
end

local function confirmation_retry(retry: any, throttled: boolean?): any
    if throttled then
        -- An account-wide throttle must hold the batch, including later candidates.
        return retry
    end
    return { confirmed = false, status = "deferred", deferredSeconds = retry.retryAfter }
end

local function ref_sha(ref: any): string?
    return if type(ref) == "table" and type(ref.target) == "table" then sha(ref.target.oid) else nil
end

local function live_status(owner: string, name: string, input: any, head: string?, base: string?, instance: string?): (string?, any)
    local live, retry, _, throttled = read(LIVE_REFS, {
        owner = owner, name = name, number = input.number,
    }, instance, { author = input.author })
    if retry then
        return nil, confirmation_retry(retry, throttled)
    end
    local refs = if live then live.pullRequest else nil
    if type(refs) ~= "table" or live.isArchived ~= false or refs.state ~= "OPEN"
        or type(refs.author) ~= "table" or refs.author.login ~= input.author
        or type(refs.headRepository) ~= "table" or refs.headRepository.isArchived ~= false
    then
        return "unavailable", nil
    end
    local liveHead, liveBase = ref_sha(refs.headRef), ref_sha(refs.baseRef)
    if not liveHead or not liveBase then
        return "unavailable", nil
    end
    if liveHead ~= head or liveBase ~= base then
        return "changed", nil
    end
    return MERGEABLE[refs.mergeable] or "pending", nil
end

-- Trigger GitHub's comparison and check both live refs around that request.
-- GitHub computes asynchronously, so the repair agent still checks Git locally.
local function confirm(input: any, instance: string?): any
    local started = os.time()
    local _, owner, name = target(input)
    if owner == "." or owner == ".." or name == "." or name == ".." then
        cairn.fail("Name the repository as owner/name.")
    end
    local head, base = sha(input.headSha), sha(input.baseSha)
    local before, beforeRetry = live_status(owner, name, input, head, base, instance)
    if beforeRetry then
        return beforeRetry
    end
    if before == "unavailable" or before == "changed" then
        return { confirmed = false, status = before }
    end
    if os.time() - started >= MAX_VIEWER_SCAN_SECONDS then
        return { confirmed = false, status = "deferred" }
    end
    local path = string.format("/repos/%s/%s/pulls/%d", github.segment(owner), github.segment(name), input.number)
    local pr, retry, throttled = request_read("GET", path, nil, instance, true, true)
    if retry then
        return confirmation_retry(retry, throttled)
    end
    if not pr then
        return { confirmed = false, status = "unavailable" }
    end
    if pr.state ~= "open" then
        return { confirmed = false, status = "closed" }
    end
    local headRepo = if type(pr.head) == "table" then pr.head.repo else nil
    local baseRepo = if type(pr.base) == "table" then pr.base.repo else nil
    if type(headRepo) ~= "table" or headRepo.archived ~= false or type(baseRepo) ~= "table"
        or baseRepo.archived ~= false or type(pr.user) ~= "table" or pr.user.login ~= input.author
    then
        return { confirmed = false, status = "unavailable" }
    end
    if sha(pr.head.sha) ~= head then
        return { confirmed = false, status = "changed" }
    end
    if type(pr.mergeable) ~= "boolean" then
        return { confirmed = false, status = "pending" }
    end
    if pr.mergeable then
        return { confirmed = false, status = if sha(pr.base.sha) == base then "mergeable" else "pending" }
    end
    if os.time() - started >= MAX_VIEWER_SCAN_SECONDS then
        return { confirmed = false, status = "deferred" }
    end
    -- REST's base SHA is not necessarily the branch's live tip. Re-read the live
    -- refs and GraphQL comparison after the direct request triggers computation.
    local after, afterRetry = live_status(owner, name, input, head, base, instance)
    if afterRetry then
        return afterRetry
    end
    return { confirmed = after == "conflicting", status = if after == "mergeable" then "pending" else after }
end

return {
    tool = function(event: any): any
        local input = event.input or {}
        local instance = github.first(event.instances)
        if event.tool == "github_pull_request" then
            return one(input, instance)
        elseif event.tool == "github_open_pull_requests" then
            return open(input, instance)
        elseif event.tool == "github_my_pull_request_conflicts" then
            return my_conflicts(input, instance)
        elseif event.tool == "github_confirm_pull_request_conflict" then
            return confirm(input, instance)
        end
        cairn.fail("GitHub has no tool named " .. tostring(event.tool) .. ".")
        return nil
    end,
}
