local function profile()
    local response = cairn.http.request({ method = "GET", url = "https://gmail.googleapis.com/gmail/v1/users/me/profile", auth = true })
    if response.status ~= 200 or not response.json or type(response.json.emailAddress) ~= "string" then
        return nil, "Google could not verify this mailbox. Reconnect and grant Gmail access."
    end
    return response.json
end

return {
    form = function(input)
        -- The setup steps of the manifest guide the Google Cloud app and the sign-in.
        if not input.credential then
            return {
                errors = if input.submit then { credential = "Connect a Google account before saving." } else {},
            }
        end
        local value, problem = profile()
        if not value then return { errors = { credential = problem } } end
        local email = value.emailAddress
        if input.previous and input.previous.email and input.previous.email ~= email then
            return { errors = { credential = "This authorization belongs to a different mailbox. Add a new account instead of replacing the existing one." } }
        end
        return { values = { email = email }, view = { { type = "alert", tone = "success", title = "Connected as " .. email,
            text = "Agents need an explicit grant for this account. Changing Google permissions requires a new sign-in." } } }
    end,
    test = function(input)
        local value, problem = profile()
        if not value then return { ok = false, message = problem } end
        if value.emailAddress ~= input.instance.settings.email then return { ok = false, message = "The saved mailbox identity changed. Reconnect this account." } end
        return { ok = true, message = "Connected as " .. value.emailAddress }
    end,
    view = function(input)
        local watch = cairn.storage.get("watch") or {}
        local history = cairn.storage.get("history") or {}
        local settings = input.instance.settings
        local status = if input.instance.enabled == false or settings.watchMail ~= true then "Paused"
            elseif type(watch.errorTopic) == "string" and watch.errorTopic == settings.pushTopic then "Gmail watch renewal failed. Check the topic and OAuth access."
            elseif watch.topic ~= settings.pushTopic then "Awaiting webhook setup"
            elseif type(watch.expiresAt) ~= "number" then "Awaiting webhook setup"
            elseif watch.expiresAt <= os.time() * 1000 then "Watch expired. Waiting for renewal."
            else "Watch active · expires " .. os.date("!%Y-%m-%d %H:%M UTC", watch.expiresAt / 1000)
        return { { type = "facts", items = {
            { label = "Mailbox", value = input.instance.settings.email or "Reconnect to verify" },
            { label = "Gmail push watch", value = status },
            { label = "History", value = if history.historyGap then "Google expired an earlier cursor. Changes in that gap could not be recovered." else "No expired cursor recorded" },
            { label = "Sending", value = if input.instance.settings.allowSend then "Allowed" else "Disabled" },
            { label = "Permanent deletion", value = if input.instance.settings.allowDelete then "Allowed" else "Disabled" },
        } } }
    end,
}
