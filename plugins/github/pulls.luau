-- Pull request reads for rules and agents: one by number, or the open ones of a
-- repository by branch, with GitHub's own merge state and the current commits of both
-- branches. Cairn checks the repository against the caller's grant before this runs.
local github = require("./lib/github")

local PAGE = 50
local DEFAULT_LIMIT = 50
local MAX_LIMIT = 100
-- How long to wait when GitHub fails without saying: a read is safe to repeat.
local UNAVAILABLE_RETRY = 30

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

local MERGEABLE = { MERGEABLE = "mergeable", CONFLICTING = "conflicting" }
local STATES = { OPEN = "open", CLOSED = "closed", MERGED = "merged" }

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

-- The seconds GitHub asks to wait, from its headers, or nil when it did not refuse.
local function limited(response: any): number?
    local headers = response.headers or {}
    local retry = tonumber(headers["retry-after"])
    local reset = tonumber(headers["x-ratelimit-reset"])
    local exhausted = headers["x-ratelimit-remaining"] == "0"
    if response.status == 429 or (response.status == 403 and (retry or exhausted)) then
        return math.max(retry or (if reset then reset - os.time() else 60), 1)
    end
    return nil
end

-- One GraphQL read: its data, or a reply asking Cairn to read again later. GitHub
-- withholds what this account may not see (an inaccessible fork, a SAML-protected
-- organization) as null with an error at its path. A withheld field of a pull request
-- reads as absent; a pull request of a listing withheld whole is left out and counted,
-- instead of failing every other one.
local function read(query: string, variables: any, instance: string?): (any, any, number)
    local response, code = github.request("POST", "/graphql", { query = query, variables = variables }, instance)
    if not response then
        -- Only a busy or unreachable host is worth reading again; a refusal is final.
        local reason = code or ""
        if string.find(reason, "rate_limited", 1, true) or string.find(reason, "unavailable", 1, true) then
            return nil, { retryAfter = UNAVAILABLE_RETRY, error = "GitHub is unavailable." }, 0
        end
        if string.find(reason, "forbidden", 1, true) then
            cairn.fail("Cairn refused this read: the agent no longer holds this GitHub account or repository.")
        end
        cairn.fail(github.problem(nil, code) or "GitHub is unavailable.")
    end
    local wait = limited(response)
    if wait then
        return nil, { retryAfter = wait, error = "GitHub's rate limit for this account is reached." }, 0
    end
    if response.status >= 500 then
        return nil, { retryAfter = UNAVAILABLE_RETRY, error = "GitHub is unavailable." }, 0
    end
    local failure = github.problem(response, code)
    if failure then
        cairn.fail(failure)
    end
    local errors = response.json.errors
    local withheld = {}
    for _, problem in if type(errors) == "table" then errors else {} do
        problem = if type(problem) == "table" then problem else {}
        local path = if type(problem.path) == "table" then problem.path else {}
        local inPull = path[1] == "repository" and path[2] == "pullRequest" and #path >= 3
        local inNode = path[1] == "repository" and path[2] == "pullRequests" and path[3] == "nodes" and #path >= 4
        if problem.type == "RATE_LIMITED" then
            return nil, { retryAfter = 60, error = "GitHub's rate limit for this account is reached." }, 0
        elseif inNode and #path == 4 then
            withheld[path[4]] = true
        elseif inPull or inNode then
            -- A field of a pull request that came back: shape() reads it as absent.
        elseif problem.type == "NOT_FOUND" then
            cairn.fail("GitHub could not find this repository or pull request, or this account can't read it.")
        else
            cairn.fail("GitHub returned an incomplete response.")
        end
    end
    local repository = type(response.json.data) == "table" and response.json.data.repository
    if type(repository) ~= "table" then
        cairn.fail("GitHub could not find this repository, or this account can't read it.")
    end
    local skipped = 0
    for _ in withheld do
        skipped += 1
    end
    return repository, nil, skipped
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
        local found, retry, skipped = read(OPEN, {
            owner = owner, name = name, base = input.base, head = input.head,
            first = math.min(PAGE, limit - #list), after = after,
        }, instance)
        if retry then
            return retry
        end
        unreadable += skipped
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

return {
    tool = function(event: any): any
        local input = event.input or {}
        local instance = github.first(event.instances)
        if event.tool == "github_pull_request" then
            return one(input, instance)
        elseif event.tool == "github_open_pull_requests" then
            return open(input, instance)
        end
        cairn.fail("GitHub has no tool named " .. tostring(event.tool) .. ".")
        return nil
    end,
}
