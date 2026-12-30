-- Read-only change detector. The caller owns the baseline, so two accounts
-- following the same item never consume each other's observations.
local github = require("./lib/github")

-- Never read comment bodies. Edits to one comment retain its original identity.
local ISSUE = [[
query CairnFollowIssue($owner:String!, $name:String!, $number:Int!) {
  repository(owner:$owner, name:$name) {
    nameWithOwner
    issue(number:$number) {
      number state
      comments(last:100) { nodes { id createdAt author { __typename } } }
      timelineItems(last:1, itemTypes:[REOPENED_EVENT]) {
        nodes { ... on ReopenedEvent { id } }
      }
    }
  }
}]]

local PULL = [[
query CairnFollowPull($owner:String!, $name:String!, $number:Int!) {
  repository(owner:$owner, name:$name) {
    nameWithOwner
    pullRequest(number:$number) {
      number state headRefOid baseRefName baseRefOid
      mergeable mergeStateStatus isDraft isInMergeQueue reviewDecision
      comments(last:100) { nodes { id createdAt author { __typename } } }
      reviews(last:100,states:[COMMENTED]) { nodes { id submittedAt author { __typename } } }
      latestOpinionatedReviews(first:100) {
        nodes { id state commit { oid } }
        pageInfo { hasNextPage }
      }
      timelineItems(last:1, itemTypes:[REMOVED_FROM_MERGE_QUEUE_EVENT]) {
        nodes { ... on RemovedFromMergeQueueEvent { id } }
      }
    }
  }
}]]

local function invalid()
    cairn.fail("GitHub could not confirm the linked item.")
end

local function nodes(connection: any): { any }
    if type(connection) ~= "table" or type(connection.nodes) ~= "table" then
        invalid()
    end
    return connection.nodes
end

local function latestEvent(item: any): string
    local entry = nodes(item.timelineItems)[1]
    if entry and type(entry.id) ~= "string" then
        invalid()
    end
    return if entry then entry.id else ""
end

-- Keep all IDs at the latest timestamp. Multiple comments can share a second.
-- A deletion or an older comment rotating back into the window is not a new post.
local function comments(connection: any, previous: any): (any, boolean)
    local since = if type(previous) == "table" then previous.at else nil
    local at = since or ""
    -- Arrays decoded by the Cairn runtime have a protected metatable.
    local ids = {}
    if since then
        for _, id in previous.ids do
            table.insert(ids, id)
        end
    end
    local added = false
    local window = nodes(connection)
    local latest = ""
    local hasHuman = false
    for _, comment in window do
        local time = comment.createdAt or comment.submittedAt
        if type(time) == "string" and time > latest then
            latest = time
        end
        if comment.author and comment.author.__typename == "User" then
            hasHuman = true
            if type(time) ~= "string" or type(comment.id) ~= "string" then
                invalid()
            end
            if since and (time > since or (time == since and not table.find(previous.ids, comment.id))) then
                added = true
            end
            if time > at then
                at = time
                ids = {}
            end
            if time == at and not table.find(ids, comment.id) then
                table.insert(ids, comment.id)
            end
        end
    end
    -- A full page of automated activity can hide older human posts. Keep
    -- its watermark without treating it as human activity. A human post
    -- sharing the last bot's timestamp still has a distinct ID.
    if #window == 100 and not hasHuman and latest > at then
        at = latest
        ids = {}
    end
    return { at = at, ids = cairn.array(ids) }, added
end

-- The aggregate decision can include approvals on earlier commits. Require
-- current evidence and a complete set before reporting a favorable decision.
local function reviews(pr: any, head: string): (string, { string })
    local opinions = {}
    local approved, changes, staleApproval = false, false, false
    local latest = pr.latestOpinionatedReviews
    for _, review in nodes(latest) do
        local current = review.commit and github.sha(review.commit.oid) == head
        if review.state == "APPROVED" and not current then
            staleApproval = true
        elseif current and (review.state == "APPROVED" or review.state == "CHANGES_REQUESTED") then
            approved = approved or review.state == "APPROVED"
            changes = changes or review.state == "CHANGES_REQUESTED"
            table.insert(opinions, review.id .. ":" .. review.state)
        end
    end
    table.sort(opinions)
    local complete = latest.pageInfo and latest.pageInfo.hasNextPage == false
    local state = if changes then "changes_requested"
        elseif pr.reviewDecision == "REVIEW_REQUIRED" then "review_required"
        elseif pr.reviewDecision == "APPROVED" and approved and complete and not staleApproval then "approved"
        else "unknown"
    return state, cairn.array(opinions)
end

local function newIds(current: { string }, previous: { string }?): boolean
    for _, id in current do
        if not previous or not table.find(previous, id) then
            return true
        end
    end
    return false
end

local function pullState(result: any, pr: any, checks: any, previous: any, changes: any)
    local baseline = result.baseline
    local head = result.headSha
    local blockers = result.blocking
    local open = result.status == "open"
    baseline.headSha = head
    if previous.headSha and previous.headSha ~= head then
        -- A personal reminder follows the PR. Never carry a favorable result,
        -- suppression marker or pending check over to another head.
        previous = {
            reviewComments = previous.reviewComments,
            queued = previous.queued,
            exit = previous.exit,
        }
    end
    result.mergeable = if pr.mergeable == "CONFLICTING" then "conflicting"
        elseif pr.mergeable == "MERGEABLE" then "mergeable"
        else "unknown"
    local behind = pr.mergeStateStatus == "BEHIND"
    baseline.mergeable = if behind then "behind" else result.mergeable
    if open and (behind or result.mergeable == "conflicting") then
        table.insert(blockers, if behind then "behind" else "conflicting")
        changes.conflicts = baseline.mergeable ~= previous.mergeable
    elseif result.mergeable == "unknown" and not behind then
        -- Do not repeatedly announce the same conflict across unknown readings.
        baseline.mergeable = previous.mergeable
    end
    if open and pr.isDraft then
        table.insert(blockers, "draft")
    end
    if open and pr.mergeStateStatus == "BLOCKED" then
        table.insert(blockers, "blocked")
    end

    local commented
    baseline.reviewComments, commented = comments(pr.reviews, previous.reviewComments)
    changes.comments = changes.comments or commented
    result.review, baseline.opinions = reviews(pr, head)
    baseline.review = result.review
    local lostApproval = false
    baseline.opinionsComplete = pr.latestOpinionatedReviews.pageInfo ~= nil
        and pr.latestOpinionatedReviews.pageInfo.hasNextPage == false
    if baseline.opinionsComplete then
        for _, opinion in previous.opinions or {} do
            if string.match(opinion, ":APPROVED$") and not table.find(baseline.opinions, opinion) then
                lostApproval = true
            end
        end
    end
    if open then
        changes.reviews = lostApproval or newIds(baseline.opinions, previous.opinions)
            or (result.review ~= previous.review and (result.review == "approved" or result.review == "changes_requested"))
            or (previous.review == "approved" and result.review ~= "approved")
        if result.review == "changes_requested" or result.review == "review_required" then
            table.insert(blockers, result.review)
            changes.approval_required = result.review == "review_required" and previous.review ~= result.review
        end
    end

    baseline.exit = latestEvent(pr)
    baseline.queued = pr.isInMergeQueue
    changes.queue = open and pr.isInMergeQueue == false and (previous.queued == true
        or (previous.exit ~= nil and previous.exit ~= baseline.exit and baseline.exit ~= ""))

    -- The metadata query follows the paginated checks and rules reads. Never
    -- publish their conclusion for a different commit, base or pull request.
    result.checks = "unknown"
    if open and checks and checks.headSha == head and checks.baseRefName == pr.baseRefName
        and checks.baseRefOid == pr.baseRefOid and checks.conclusion then
        result.checks = checks.conclusion
        baseline.checks = checks.conclusion
        baseline.failures = checks.failures
        changes.failures = (previous.startFailures and #checks.failures > 0)
            or newIds(checks.failures, previous.failures)
        changes.success = result.checks == "success" and previous.checks ~= "success"
        if #checks.failures > 0 or result.checks == "pending" then
            table.insert(blockers, result.checks)
        end
        if checks.needsAction then
            table.insert(blockers, "approval_required")
            local reported = previous.reportedActions or previous.failures or {}
            for _, failure in checks.failures do
                if string.match(failure, ":ACTION_REQUIRED$")
                    and (previous.startApproval or not table.find(reported, failure)) then
                    changes.approval_required = true
                end
            end
        end
        result.checkDetails = cairn.array(checks.checks)
        result.checksTruncated = checks.truncated
    elseif open then
        table.insert(blockers, "checks_unknown")
        baseline.checks = previous.checks
        baseline.failures = previous.failures
        -- An unknown first read cannot consume activation for either check event.
        baseline.startFailures = previous.startFailures
        baseline.startApproval = previous.startApproval
        baseline.reportedActions = previous.reportedActions
    end
end

local EVENTS = {
    "comments", "reviews", "failures", "success", "conflicts",
    "merged", "closed", "reopened", "approval_required", "queue",
}

local function unavailable(message: string): any
    return { state = "unavailable", message = message }
end

local function read(input: any, name: string, instance: string?, readChecks: any, observed: any): any
    local pull = input.kind == "pull"
    local watch = input.events ~= nil
    if watch and (not input.baseline or (pull and not github.sha(input.headSha))) then
        return unavailable("Supply a GitHub baseline and the full PR head SHA to wait for changes.")
    end
    if watch and table.find(input.events, "comments")
        and (not input.baseline.comments or (pull and not input.baseline.reviewComments)) then
        return unavailable("Read the current GitHub comments baseline before waiting for new comments.")
    end
    if not pull and input.headSha then
        return unavailable("An issue has no head SHA.")
    end
    for _, event in input.events or {} do
        local issueEvent = event == "comments" or event == "closed" or event == "reopened"
        if (not pull and not issueEvent) or (pull and event == "reopened") then
            return unavailable("Choose events supported by this GitHub item.")
        end
    end

    local checks
    if pull then
        -- Rules may be unavailable even though reviews and comments are readable.
        local ok, report = pcall(readChecks, observed)
        if ok and report and report.state == "superseded" and input.headSha then
            -- A push observed anywhere in the read invalidates this watch, even
            -- if the branch moves back before the next request.
            return {
                state = "superseded",
                repository = name,
                kind = input.kind,
                number = input.number,
                status = string.lower(report.pullRequestState),
                headSha = report.headSha,
                currentHeadSha = report.currentHeadSha,
                triggered = cairn.array({}),
                display = report.display,
            }
        end
        if ok then
            checks = report
            if report and report.currentHeadSha and report.currentHeadSha ~= observed.head then
                observed.other = report.currentHeadSha
            end
        end
    end
    local owner, repo = string.match(name, "^([^/]+)/(.+)$")
    local data = github.graphql(if pull then PULL else ISSUE, {
        owner = owner,
        name = repo,
        number = input.number,
    }, instance)
    local repository = data and data.repository
    local item = repository and repository[if pull then "pullRequest" else "issue"]
    if not item or item.number ~= input.number or string.lower(repository.nameWithOwner) ~= string.lower(name) then
        invalid()
    end
    if item.state ~= "OPEN" and item.state ~= "CLOSED" and not (pull and item.state == "MERGED") then
        invalid()
    end
    if pull then
        local head = github.sha(item.headRefOid)
        if not head then
            invalid()
        end
        observed.final = head
        if input.headSha and github.sha(input.headSha) ~= head then
            return {
                state = "superseded",
                repository = name,
                kind = input.kind,
                number = input.number,
                status = string.lower(item.state),
                headSha = github.sha(input.headSha),
                currentHeadSha = head,
                triggered = cairn.array({}),
                display = {
                    tone = "warning",
                    title = "PR #" .. input.number .. " has a new head",
                    detail = github.shortSha(head),
                },
            }
        end
    end
    local label = (if pull then "PR #" else "Issue #") .. input.number
    local status = string.lower(item.state)
    local result = {
        state = "completed",
        repository = name,
        kind = input.kind,
        number = input.number,
        status = status,
        blocking = cairn.array({}),
        baseline = { status = status },
        triggered = cairn.array({}),
    }
    local previous = input.baseline or {}
    local changes = {
        closed = status == "closed" and previous.status ~= status,
        merged = status == "merged" and previous.status ~= status,
    }
    result.baseline.comments, changes.comments = comments(item.comments, previous.comments)
    if pull then
        result.headSha = observed.final
        -- A shared snapshot has no pin of its own. Preserve evidence of a
        -- different head for any pinned mission it might satisfy, even when
        -- the final metadata already shows the original commit again.
        if observed.head and observed.head ~= result.headSha then
            result.intermediateHeadSha = observed.head
        elseif observed.other and observed.other ~= result.headSha then
            result.intermediateHeadSha = observed.other
        end
        -- A snapshot seeds future comments. Surface existing blockers once
        -- when activating a watch, then accept the returned baseline on rearm.
        if watch then
            previous = table.clone(previous)
            local watched = if type(previous.watching) == "table" then previous.watching else {}
            local function starting(event: string): boolean
                return table.find(input.events, event) ~= nil and not table.find(watched, event)
            end
            if starting("conflicts") then
                previous.mergeable = nil
            end
            -- The same check can require action as well as fail. Each option
            -- has a separate activation edge even when selected together.
            previous.startFailures = starting("failures") or previous.startFailures
            previous.startApproval = starting("approval_required") or previous.startApproval
            if (previous.review == "changes_requested" and starting("reviews"))
                or (previous.review == "review_required" and starting("approval_required")) then
                previous.review = nil
            end
            result.baseline.watching = input.events
        end
        pullState(result, item, checks, previous, changes)
        if watch and status ~= "open" then
            result.state = "closed"
        end
    else
        local reopened = latestEvent(item)
        result.baseline.reopened = reopened
        changes.reopened = status == "open" and (previous.status == "closed"
            or (previous.reopened ~= nil and reopened ~= "" and previous.reopened ~= reopened))
    end

    if input.baseline then
        -- These watermarks are derived exclusively from GitHub. Cairn can
        -- advance a shared link independently of the caller's private cursor.
        result.observedComments = comments(item.comments, nil)
        if pull then
            result.observedReviewComments = comments(item.reviews, nil)
        end
        for _, event in EVENTS do
            if changes[event] and (not watch or table.find(input.events, event)) then
                table.insert(result.triggered, event)
            end
        end
    end
    -- A waiting snapshot can also disprove an earlier named pass, even
    -- when the aggregate is still failing. Bound both paths identically.
    -- Keep event identities ahead of display detail under the host's 64 KiB limit.
    while result.checkDetails and #result.checkDetails > 0 and #cairn.json.encode(result) > 64000 do
        result.checksTruncated = true
        for _ = 1, math.min(10, #result.checkDetails) do
            table.remove(result.checkDetails)
        end
    end
    if watch and #result.triggered == 0 and result.state ~= "closed" then
        local details = { name }
        if pull then
            table.insert(details, github.shortSha(result.headSha))
            if result.checks == "unknown" then
                table.insert(details, "Checks unavailable")
            end
        end
        return {
            state = "waiting",
            snapshot = result,
            display = { title = "Following " .. label, short = label, details = cairn.array(details) },
        }
    end
    result.display = {
        tone = if #result.blocking > 0 then "warning" else "neutral",
        title = label .. " · " .. status,
        detail = table.concat(result.triggered, ", "),
    }
    return result
end

local function observe(input: any, name: string, instance: string?, readChecks: any): any
    local observed = {}
    local ok, result = pcall(read, input, name, instance, readChecks, observed)
    if ok then
        if result.state == "superseded" and observed.head ~= result.currentHeadSha then
            result.intermediateHeadSha = observed.head
        end
        return result
    end
    -- A shared read has no pin. Retain only validated heads if loading
    -- the rest of the snapshot fails. Any two distinct heads suffice to
    -- invalidate every pinned mission, even after a force-push back.
    local head = observed.final or observed.head
    if head and input.headSha then
        -- A pinned poll stays retryable. If registration fails instead,
        -- an earlier wait must still forget a head disproved by this read.
        return {
            state = "waiting",
            snapshot = { retry = true, repository = name, number = input.number, headSha = head },
        }
    end
    if head then
        return {
            state = "unavailable",
            message = "GitHub could not confirm the full pull request state.",
            repository = name,
            kind = input.kind,
            number = input.number,
            headSha = head,
            intermediateHeadSha = if observed.head and observed.head ~= head then observed.head else observed.other,
        }
    end
    error(result, 0)
end

return { observe = observe }
