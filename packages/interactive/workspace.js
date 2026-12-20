// Fixed client program. Only the native host can dispatch an effect. Model documents,
// server data and saved drafts never supply button callbacks, routes or credentials.
export default (function workspace(input, interactive) {
  const {
    event,
    model: m,
    block,
    owner,
    chat,
    uuid,
    now,
    fr,
    response,
    failure,
  } = JSON.parse(input)
  const t = (en, french) => fr ? french : en
  const f = m.form ??= {}
  const view = []
  const output = { model: m, view }
  // Optional look: style, tone, icon, card (consecutive items sharing it form one card),
  // who and meta (a bubble's author and details), selected (the current tab). Hosts
  // draw them natively; a bubble's author and details live only in who and meta.
  const look = extra => Object.fromEntries(Object.entries(extra || {}).filter(([, value]) => value !== undefined && value !== '' && value !== false))
  const line = (text, extra) => view.push({ text: String(text), ...look(extra) })
  const button = (action, text, extra) => view.push({ action, text, ...look(extra) })
  const field = (name, text, limit = 160, multiline = false) => view.push({
    name,
    text,
    limit,
    multiline,
  })
  const words = value => (value || '').split(',').map(s => s.trim()).filter(Boolean)
  const when = n => Number.isFinite(n) ? new Date(n).toISOString() : n || '—'
  // A friendly relative time; the exact instant stays in the item's meta tooltip.
  const ago = (n) => {
    if (!Number.isFinite(n) || !Number.isFinite(now))
      return when(n)
    const seconds = Math.round((n - now) / 1000)
    const size = Math.abs(seconds)
    if (size < 45)
      return t('just now', 'à l’instant')
    // Round first, then promote, so a value never reads "60 min" or "24 h".
    const minutes = Math.round(size / 60)
    const hours = Math.round(size / 3600)
    const whole = Math.round(size / 86400)
    const [amount, en, french] = minutes < 60
      ? [minutes, 'min', 'min']
      : hours < 24 ? [hours, 'h', 'h'] : [whole, whole === 1 ? 'day' : 'days', 'j']
    return seconds < 0 ? t(`${amount} ${en} ago`, `il y a ${amount} ${french}`) : t(`in ${amount} ${en}`, `dans ${amount} ${french}`)
  }

  const object = value => value !== null && typeof value === 'object' && !Array.isArray(value)
  const book = () => m.book || {}
  const utf8 = text => [...text].reduce((n, c) => n + [0x80, 0x800, 0x10000, Infinity].findIndex(limit => c.codePointAt(0) < limit) + 1, 0)
  const slot = () => book().private?.find(item => item.blockId === block.id)
  const shared = () => book().shared?.find(item => item.blockId === block.id)
  // A later message may reuse the block ID: the shared view then discusses an earlier version.
  const moved = () => Boolean(shared()?.blockRevision) && shared().blockRevision !== block.revision
  // Server maps come back with sorted keys. Compare content, not key order.
  const stable = value => JSON.stringify(value, (_, item) => object(item) ? Object.fromEntries(Object.keys(item).sort().map(key => [key, item[key]])) : item)
  const snapshot = (values, scenarios, anchor, note = f.note || '', retention = f.days, pinned = f.pinned || '') => stable([block.revision, values || {}, scenarios || [], anchor || '', note, retention, pinned])
  // A restore brings back values and scenarios, not the selection. Without a current
  // selection the saved one stays: it neither marks the view changed nor is erased by a save.
  const selection = () => block.anchor || slot()?.anchor || ''
  const fingerprint = () => snapshot(block.values, block.scenarios, selection())
  const dirty = () => m.baseline !== fingerprint()
  // Whether the block still lacks the saved values. A restore brings back values and
  // scenarios, not the selection, so the anchor never keeps a restored view "unrestored".
  const unrestoredValues = () => {
    const saved = slot()
    return !!saved && (saved.source !== block.source || stable([saved.values || {}, saved.scenarios || []]) !== stable([block.values || {}, block.scenarios || []]))
  }

  const summary = state => JSON.stringify(state, null, 2)
  const draft = record => JSON.parse(interactive(JSON.stringify({ source: record.source, values: record.values })))
  const parsed = (text) => {
    try {
      return JSON.parse(text)
    }
    catch {
      return text
    }
  }

  const read = ['list', 'query', 'pluginList', 'policy']
  const priv = ['save', 'delete']
  const community = ['publish', 'revoke', 'comment', 'resolve', 'decide']
  const notebook = ['list', ...priv, ...community]
  // Writes whose lost response leaves an unknown outcome. Each carries a requestId.
  const writes = [...priv, ...community, 'prepare']
  // Only reachable through the review step, never as a direct action.
  const reviewed = ['delete', 'publish', 'revoke', 'comment', 'decide', 'configure', 'replace']
  const reset = () => {
    const saved = slot()
    // A saved view stores its expiry, not the retention the reader chose.
    const days = saved && Math.round((saved.expiresAt - saved.updatedAt) / 86400000)
    f.note = saved?.note || ''
    f.days = String(Number.isFinite(days) && days >= 1 ? days : 30)
    f.pinned = saved?.pinned ? 'yes' : ''
    m.autosave = false
    // Without a saved view, compare with the authored defaults: edits made before the
    // workspace opened, or kept after deleting the view, are unsaved changes.
    m.baseline = saved ? snapshot(saved.values, saved.scenarios, saved.anchor) : snapshot({}, [], '')
    if (saved && saved.source !== block.source)
      m.baseline = ''
    // After a reload the block shows its defaults until the saved view is
    // restored. Saving now would replace the view, so it needs a review.
    m.unrestored = !!saved && dirty() && unrestoredValues()
  }

  // Names the rows and columns a refreshed page changed, so the reader knows what to decide again.
  function differences(before = [], after = []) {
    const index = (rows) => {
      const counts = new Map()
      for (const row of rows) {
        const raw = object(row) && row.id != null ? String(row.id).trim() : ''
        if (raw && !raw.startsWith('#'))
          counts.set(raw, (counts.get(raw) || 0) + 1)
      }

      return new Map(rows.map((row, i) => {
        const raw = object(row) && row.id != null ? String(row.id).trim() : ''
        const id = raw && !raw.startsWith('#') && counts.get(raw) === 1 ? raw : `#${i + 1}`
        return [id, row]
      }))
    }

    const earlier = index(before)
    const later = index(after)
    const columns = rows => new Set(rows.flatMap(row => object(row) ? Object.keys(row) : []))
    const was = columns(before)
    const current = columns(after)
    const get = (row, field) => object(row) && Object.hasOwn(row, field) ? row[field] : undefined
    const changed = [...later].flatMap(([id, row]) => {
      const previous = earlier.get(id)
      if (!previous || stable(previous) === stable(row))
        return []
      const fields = [...new Set([...Object.keys(previous || {}), ...Object.keys(row || {})])]
        .filter(field => stable(get(previous, field)) !== stable(get(row, field)))
      return [`${id} (${fields.join(', ')})`]
    })
    const list = (label, items) => items.length ? [`${label} · ${items.slice(0, 20).join(' · ')}`] : []
    return [
      ...list(t('Removed rows', 'Lignes supprimées'), [...earlier.keys()].filter(id => !later.has(id))),
      ...list(t('Added rows', 'Lignes ajoutées'), [...later.keys()].filter(id => !earlier.has(id))),
      ...list(t('Changed fields', 'Champs modifiés'), changed),
      ...list(t('Removed columns', 'Colonnes supprimées'), [...was].filter(c => !current.has(c))),
      ...list(t('New columns', 'Nouvelles colonnes'), [...current].filter(c => !was.has(c))),
    ]
  }

  // A partial batch can still save its pending or failed items, never stale ones.
  const savable = () => (m.results || []).some(item => item.status === 'pending' || item.status === 'failed')
  // A started batch with unsaved items to retry: some saved (partial) or none yet (retryable).
  const resumable = () => m.status === 'partial' || m.status === 'retryable'
  // A revision is confirmed only after its original was shown beside the new text.
  const unreviewed = () => (m.proposal?.items || []).some(item => item.previousId && item.before === undefined)

  // Whether the listed views already show the effect of a lost private write.
  function listed(req) {
    const saved = book().private?.find(item => item.blockId === req?.blockId)
    if (req?.op === 'delete')
      return !saved
    return req?.op === 'save' && !!saved && saved.revision > (req.expectedRevision || 0)
      && saved.source === req.source && saved.note === req.note
      && (saved.anchor || '') === (req.anchor || '') && !!saved.pinned === !!req.pinned
      // A save may change only the retention: the stored expiry shows whether it applied.
      && Math.round((saved.expiresAt - saved.updatedAt) / 86400000) === Number(req.days)
      && stable([saved.values || {}, saved.scenarios || []]) === stable([req.values || {}, req.scenarios || []])
  }

  function leave() {
    delete m.proposal
    delete m.status
    delete m.results
    delete m.own
    delete m.leaving
  }

  function send(args) {
    output.request = { manage: !read.includes(args.op), args }
    m.waiting = args
    m.message = ''
    delete m.alert
  }

  function mutate(op, payload, target = block.id) {
    // Without the agent's access the server accepts only removals of one's own content.
    if (book().writable === false && !['delete', 'revoke'].includes(op))
      return
    const existing = priv.includes(op) ? slot() : book().shared?.find(item => item.blockId === target)
    send({
      op,
      blockId: target,
      expectedRevision: existing?.revision ?? 0,
      requestId: uuid,
      ...payload,
    })
  }

  // A retention the reader typed, or undefined when it is not a whole number in range.
  const days = (text, fallback, max) => {
    const value = Number(text || fallback)
    return Number.isInteger(value) && value >= 1 && value <= max ? value : undefined
  }

  const badDays = max => t(`Enter a whole number of days from 1 to ${max}.`, `Saisissez un nombre entier de jours entre 1 et ${max}.`)

  function save() {
    if (book().writable === false) {
      m.autosave = false
      return
    }

    if (days(f.days, 30, 90) === undefined) {
      m.autosave = false
      m.message = badDays(90)
      return
    }

    m.saving = fingerprint()
    mutate('save', {
      source: block.source,
      values: block.values,
      note: f.note || '',
      anchor: selection(),
      pinned: f.pinned === 'yes',
      days: days(f.days, 30, 90),
      scenarios: block.scenarios || [],
    })
  }

  // A count the reader typed, or undefined when it is not a whole number in range.
  const count = (text, max) => {
    const value = Number(String(text).trim())
    return Number.isInteger(value) && value >= 1 && value <= max ? value : undefined
  }

  // The query for the form, or undefined with a message when a count is unreadable:
  // the server would otherwise silently use its default.
  function setQuery() {
    const limit = count(f.limit || 20, 100)
    if (limit === undefined) {
      m.message = t('Enter a whole number from 1 to 100 for the page size.', 'Saisissez un nombre entier entre 1 et 100 pour la taille de page.')
      return
    }

    const sample = f.sample ? count(f.sample, 1000) : undefined
    if (f.sample && sample === undefined) {
      m.message = t('Enter a whole number from 1 to 1000 for the sample size.', 'Saisissez un nombre entier entre 1 et 1000 pour l’échantillon.')
      return
    }

    const query = {
      op: 'query',
      kind: (f.kind || '').trim() || 'conversation',
      id: (f.id || '').trim() || 'self',
      limit,
    }
    if (f.fields)
      query.fields = words(f.fields)
    if (f.filter)
      query.filter = f.filter
    if (f.sort)
      query.sort = f.sort
    if (f.descending)
      query.descending = true
    if (sample)
      query.sample = sample
    if (f.aggregate)
      query.aggregate = f.aggregate
    return query
  }

  // A response must match the command that is waiting. Anything else has an
  // unknown outcome, never a replacement for the saved book or proposal.
  function shaped(op, data) {
    if (!object(data))
      return false
    if (notebook.includes(op))
      return Array.isArray(data.private) && Array.isArray(data.shared) && (data.actor === undefined || typeof data.actor === 'string')
    if (op === 'query')
      return Array.isArray(data.rows)
    if (op === 'pluginList')
      return typeof data.operation === 'string'
    if (op === 'policy' || op === 'configure')
      return typeof data.enabled === 'boolean'
    return typeof data.token === 'string' && typeof data.status === 'string' && Array.isArray(data.results)
  }

  function failed(req, status, message) {
    m.autosave = false
    delete m.leaving
    const retrying = Boolean(req?.requestId && m.retry?.requestId === req.requestId)
    // A clear answer confirms access; only an unknown outcome, doubtful access or a
    // rate-limited check of a lost write is stale.
    if (!status || status >= 500 || [401, 403, 404, 408, 410].includes(status) || (status === 429 && retrying))
      m.stale = true
    m.message = message
    // Only lost access revokes the workspace: a signed-out session, a deleted
    // conversation, or a list the reader may no longer open. A missing source,
    // a mistyped receipt or a policy refusal keeps drafts and receipt tokens.
    const lost = [401, 410].includes(status) || ([403, 404].includes(status) && req?.op === 'list')
    if (lost) {
      return JSON.stringify({
        model: { revoked: true, message, alert: message },
        view: [{
          text: message,
          style: 'callout',
          tone: 'danger',
          icon: '⛔',
        }],
      })
    }

    const missingReceipt = req?.op === 'status' && (status === 404 || status === 400)
    if (missingReceipt) {
      delete m.proposal
      delete m.status
      delete m.results
    }

    // Only notebook revisions conflict with the private view. A query cursor
    // or a changed action policy reports its own message.
    // A changed discussion never blocks or discards the private draft.
    delete m.keepPrivate
    if (status === 409 && community.includes(req?.op)) {
      m.sharedChanged = true
      delete m.retry
    }
    else if (status === 409 && notebook.includes(req?.op)) {
      m.conflict = true
      delete m.retry
    }
    else if (writes.includes(req?.op) && (!status || status >= 500 || status === 408 || (status === 429 && retrying))) {
      m.retry = req
    }
    else if (writes.includes(req?.op)) {
      // A refused check of a lost write says nothing about the original: access may have
      // changed after it applied. The list shows what is saved; no retry can settle it.
      if ([403, 404].includes(status) && retrying)
        m.message = `${message}\n${t('This does not tell whether the original request applied. Reload to see the saved state.', 'Cela n’indique pas si la requête d’origine a été appliquée. Rechargez pour voir l’état enregistré.')}`
      // The installation answered, so nothing is left to retry.
      delete m.retry
    }

    // Only this failure's (final) message is an error; a later local warning is not.
    m.alert = m.message

    if (req?.op === 'execute' || req?.op === 'cancel')
      m.status = 'unknown'
    if (req?.op === 'query' && m.live) {
      m.errors = Math.min(5, (m.errors || 0) + 1)
      if (status && status < 500 && status !== 408 && status !== 429)
        m.live = false
    }
  }

  function update(data) {
    const req = m.waiting
    if (!req)
      return
    delete m.waiting
    if (!shaped(req.op, data))
      return failed(req, 0, t('Unexpected response. Verify before continuing.', 'Réponse inattendue. Vérifiez avant de continuer.'))
    m.stale = false
    m.message = ''
    if (writes.includes(req.op))
      delete m.retry
    if (notebook.includes(req.op)) {
      const was = slot()
      m.book = data
      // A reopened panel shows its last copy: say how fresh the discussion is.
      m.listedAt = now
      // The current views settle a lost private write only when they show its effect.
      // Otherwise the request stays to check: retrying it applies or replays it once.
      if (req.op === 'list' && listed(m.retry))
        delete m.retry
      if (req.op === 'list' && m.keepPrivate) {
        // Refreshing the discussion keeps the private draft and its state. A private view
        // another device saved meanwhile is a conflict: the draft must not replace it unseen.
        delete m.keepPrivate
        delete m.sharedChanged
        if (was?.revision !== slot()?.revision) {
          m.autosave = false
          m.conflict = true
        }

        return
      }

      if (req.op === 'list' || req.op === 'delete') {
        reset()
        // A save still to check keeps its note and settings rather than the old view's.
        if (m.retry?.op === 'save') {
          f.note = m.retry.note
          f.days = String(m.retry.days)
          f.pinned = m.retry.pinned ? 'yes' : ''
        }
      }
      else if (req.op === 'save') {
        // A replayed save may answer with a view another device saved since: that view is a
        // conflict, not this device's saved state.
        if (data.receipt && data.receipt.revision !== slot()?.revision) {
          delete m.saving
          m.autosave = false
          m.conflict = true
          return
        }

        const checking = !m.saving
        // After a reload the save being checked is in the request, not in m.saving or live form fields.
        m.baseline = m.saving ?? snapshot(req.values, req.scenarios, req.anchor, req.note || '', String(req.days), req.pinned ? 'yes' : '')
        delete m.saving
        // A save checked after a reload holds values the block does not have yet; require
        // restoring or a reviewed replacement before overwriting it. A live save settles it.
        if (checking && dirty() && unrestoredValues()) {
          m.autosave = false
          m.unrestored = true
        }
        else if (!checking) {
          m.unrestored = false
        }

        m.message = t('Saved', 'Enregistré')
      }
      else {
        if (was?.revision !== slot()?.revision) {
          m.autosave = false
          m.conflict = true
        }

        // Only the comment or decision just sent used the response field.
        if (req.op === 'comment' || req.op === 'decide')
          f.response = ''
        delete m.sharedChanged
        m.tab = 'discussion'
        m.message = t('Recorded', 'Enregistré')
      }

      if (req.op === 'list' || req.op === 'delete') {
        m.conflict = false
        if (req.op === 'list')
          delete m.sharedChanged
      }

      return
    }

    if (req.op === 'pluginList') {
      f.kind = 'plugin'
      f.id = data.operation
      m.message = t('Request started. Load the result.', 'Demande lancée. Chargez le résultat.')
    }

    if (req.op === 'query') {
      // Compare a repeated read of the same page only. Another page, query or
      // a plugin read that was still running is not a change in the data.
      const repeated = m.page?.state === 'completed' && data.state === 'completed' && stable(m.query) === stable(req)
      const differed = repeated && stable([m.page.rows, m.page.total, m.page.stats, m.page.revision]) !== stable([data.rows, data.total, data.stats, data.revision])
      if (differed) {
        m.previous = m.page.rows
        m.changed = true
        m.live = false
        // Keep the receipt token for status and cancel, but require a new review.
        m.prepared = ''
      }
      else if (!repeated) {
        // The row diff describes the page it was computed for. Another page or query
        // drops it, but a change already seen still needs the new snapshot accepted.
        delete m.previous
      }

      m.errors = 0
      m.seq = (m.seq || 0) + 1
      m.query = req
      m.page = data
      m.at = now
    }

    if (req.op === 'policy' || req.op === 'configure') {
      m.policy = data
      f.policy = summary(data)
      m.message = req.op === 'configure' ? t('Policy applied', 'Règles appliquées') : ''
    }

    if (req.op === 'prepare') {
      // A replayed requestId returns the receipt in its current state.
      m.proposal = data
      m.status = data.status
      m.prepared = m.preparing
      m.own = data.token
      m.verified = false
      m.tab = 'files'
      delete m.preparing
      delete m.results
    }

    if (['execute', 'status', 'cancel'].includes(req.op)) {
      const { results: _results, status: _status, ...meta } = data
      m.proposal = { ...meta, ...(m.proposal?.items ? { items: m.proposal.items } : {}) }
      m.status = data.status
      m.results = data.results
      m.verified = true
    }

    if (req.op === 'cancel' && m.leaving && m.leaving === req.token)
      leave()
  }

  if (event === 'received')
    update(response)
  if (event === 'failed') {
    const req = m.waiting
    delete m.waiting
    // A failed cancellation keeps the proposal on screen with its receipt to check.
    delete m.leaving
    const revoked = failed(req, failure?.status, failure?.message || t('Request failed', 'Échec de la demande'))
    if (revoked)
      return revoked
  }

  const anchor = block.anchor || ''
  const share = () => ({
    text: f.share || '',
    anchor: f.publicAnchor || '',
    days: days(f.expiry, 7, 30),
    blockRevision: block.revision,
  })
  // The block's state a review showed, so a confirmation never saves edits made after it.
  let reviewedState
  const clearReview = () => {
    reviewedState = m.reviewed
    delete m.confirm
    delete m.review
    delete m.reviewed
  }

  function confirm(next, text) {
    m.confirm = next
    m.review = text
    m.reviewed = fingerprint()
  }

  function apply(action) {
    // Block and comment IDs follow the first colon.
    const colon = action.indexOf(':')
    const op = colon < 0 ? action : action.slice(0, colon)
    const arg = colon < 0 ? undefined : action.slice(colon + 1)
    if (op === 'open' || op === 'reload') {
      // A subscription is opt-in for the visible data tab, never resumed from a cache.
      m.tab = 'private'
      m.live = false
      // Reopening a draft left in conflict keeps it: only an explicit reload discards it.
      if (op === 'open' && m.conflict)
        m.keepPrivate = true
      send({ op: 'list' })
    }

    if (op === 'tab') {
      m.tab = arg
      m.live = false
      m.autosave = false
    }

    if (op === 'copy')
      output.copyLink = block.id
    if (op === 'save' && !m.conflict) {
      if (m.unrestored) {
        if (days(f.days, 30, 90) === undefined) {
          m.autosave = false
          m.message = badDays(90)
        }
        else {
          confirm('replace', `${t('Replace the saved view with the current edits?', 'Remplacer la vue enregistrée par les valeurs actuelles ?')}\n− ${summary(slot()?.values || {})}\n+ ${summary(block.values || {})}`)
        }
      }
      else {
        save()
      }
    }

    if (op === 'replace' && !m.conflict) {
      if (reviewedState !== fingerprint()) {
        m.message = t('The block changed during the review. Save again to review the current values.', 'Le bloc a changé pendant la vérification. Enregistrez à nouveau pour vérifier les valeurs actuelles.')
      }
      else {
        save()
      }
    }

    if (op === 'pin')
      f.pinned = f.pinned ? '' : 'yes'
    if (op === 'auto' && !m.conflict && !m.unrestored)
      m.autosave = !m.autosave
    if (op === 'restore' && slot()) {
      const saved = slot()
      const current = JSON.parse(interactive(JSON.stringify({
        source: block.source,
        previous: saved.source,
        values: saved.values,
        reconcile: true,
      })))
      if (current.error) {
        m.message = current.error
      }
      else {
        const values = { ...saved.values }
        for (const id of current.discarded || [])
          delete values[id]
        output.restore = { values, scenarios: saved.source === block.source ? saved.scenarios || [] : [] }
        if (current.discarded?.length)
          m.message = `${t('Review changed fields', 'Champs à revoir')} · ${current.discarded.join(', ')}`
        m.autosave = false
      }
    }

    if (op === 'compare') {
      m.compare = arg || ''
      m.diff = false
    }

    if (op === 'diff')
      m.diff = !m.diff
    if (op === 'remove')
      confirm('delete', t('Delete your private view permanently?', 'Supprimer définitivement votre vue privée ?'))
    if (op === 'delete')
      mutate(op, {})
    if ((op === 'showShare' || op === 'publish') && share().days === undefined) {
      m.message = badDays(30)
      return
    }

    // Shared text, comments and decisions are never empty: say so before the review.
    if ((op === 'showShare' || op === 'publish') && !share().text.trim()) {
      m.message = t('Write the text to share first.', 'Écrivez d’abord le texte à partager.')
      return
    }

    if (['respond', 'comment', 'decide'].includes(op) && !(f.response || '').trim()) {
      m.message = t('Write a comment or decision first.', 'Écrivez d’abord un commentaire ou une décision.')
      return
    }

    if (op === 'showShare')
      confirm('publish', `${t('All authorized readers of this chat · only this text and anchor', 'Tous les lecteurs autorisés · uniquement ce texte et ce repère')}\n${summary(share())}\n${t('Replacing a publication resets its decision.', 'Le remplacement réinitialise la décision.')}`)
    if (op === 'publish')
      mutate(op, share())
    if (op === 'withdraw')
      confirm(arg ? `revoke:${arg}` : 'revoke', `${t('Remove the shared view and discussion?', 'Supprimer la vue partagée et la discussion ?')}${arg ? `\n${arg}` : ''}`)
    if (op === 'revoke')
      mutate(op, {}, arg || block.id)
    if (op === 'refreshShared') {
      m.keepPrivate = true
      send({ op: 'list' })
    }

    if (op === 'respond' && (arg === 'comment' || arg === 'decide'))
      confirm(arg, f.response + (arg === 'comment' ? `\n${f.publicAnchor || ''}` : ''))
    if (op === 'comment')
      mutate(op, { text: f.response, anchor: f.publicAnchor || '' })
    if (op === 'decide' && !moved())
      mutate(op, { text: f.response, blockRevision: block.revision })
    if (op === 'resolve')
      mutate(op, { commentId: arg })
    if (op === 'retry' && m.retry)
      send(m.retry)
    if (!owner)
      return
    if (op === 'plugin') {
      const page = count(f.pluginPage || 1, 10000)
      if (page === undefined) {
        m.message = t('Enter a whole number from 1 to 10000 for the plugin page.', 'Saisissez un nombre entier entre 1 et 10000 pour la page du plugin.')
        return
      }

      send({
        op: 'pluginList',
        instanceId: (f.instance || '').trim(),
        pluginId: (f.plugin || '').trim(),
        resourceType: (f.resource || '').trim(),
        query: f.search || '',
        page,
      })
    }

    if (op === 'desc')
      f.descending = f.descending ? '' : 'yes'
    if (op === 'load') {
      const query = setQuery()
      if (query)
        send(query)
    }

    if (op === 'next' && m.query && m.page?.nextCursor)
      send({ ...m.query, cursor: m.page.nextCursor })
    if (op === 'live') {
      m.live = !m.live
      if (m.live)
        m.errors = 0
    }

    if (op === 'accept') {
      delete m.previous
      m.changed = false
    }

    if (op === 'recover') {
      const token = (f.token || '').trim()
      if (!token)
        return
      f.token = token
      m.proposal = { token }
      m.status = 'unknown'
      m.prepared = ''
      send({ op: 'status', token })
    }

    if (op === 'policy')
      send({ op })
    if (op === 'reviewPolicy') {
      const next = JSON.parse(f.policy)
      if (!object(next))
        throw new Error('policy')
      confirm('configure', `${summary(m.policy)}\n→\n${f.policy}`)
    }

    if (op === 'configure')
      send({ ...JSON.parse(f.policy), op })
    if (op === 'prepare' && !m.changed) {
      const items = []
      for (let i = 0; i < (m.count || 1); i++) {
        const previousId = (f[`prior${i}`] || '').trim()
        items.push({ title: f[`title${i}`], text: f[`text${i}`], ...(previousId ? { previousId } : {}) })
      }

      if (items.some(item => !(item.title || '').trim() || !(item.text || '').trim())) {
        m.message = t('Give each file a title and content.', 'Donnez un titre et un contenu à chaque fichier.')
        return
      }

      // Titles are stored with a 160-byte limit: accented letters count twice.
      if (items.some(item => utf8(item.title || '') > 160)) {
        m.message = t('Shorten each title to 160 bytes (about 80 accented letters).', 'Raccourcissez chaque titre à 160 octets (environ 80 lettres accentuées).')
        return
      }

      // Bind the review to the inputs at request time. The requestId makes a
      // retry after a lost response return the same receipt.
      m.preparing = fingerprint()
      send({ op, items, requestId: uuid })
    }

    if (op === 'append')
      m.count = Math.min(5, (m.count || 1) + 1)
    if (op === 'pop')
      m.count = Math.max(1, (m.count || 1) - 1)
    if (op === 'fill')
      f.text0 = block.draft
    if (op === 'discard') {
      // A proposal this panel prepared and never saved is cancelled on the way back, so
      // preparing again never leaves open proposals behind to hit the per-chat limit.
      if (m.status === 'prepared' && m.own && m.own === m.proposal?.token) {
        m.leaving = m.own
        send({ op: 'cancel', token: m.own })
      }
      else {
        leave()
      }
    }

    if (['status', 'cancel', 'execute'].includes(op) && m.proposal) {
      if (op === 'execute' && (m.prepared !== fingerprint() || m.changed || unreviewed() || !(m.status === 'prepared' || (resumable() && m.verified && savable()))))
        return
      if (op === 'cancel')
        delete m.leaving
      send({ op, token: m.proposal.token })
    }
  }

  // One request at a time. A slow save must not be resent with the same
  // expectedRevision, and a late response must not be matched to another command.
  if (m.unrestored && (!dirty() || !unrestoredValues()))
    m.unrestored = false
  if (event === 'tick' && !m.waiting) {
    if (m.autosave && dirty() && !m.conflict && !m.retry && !m.unrestored && !m.confirm && block.valid)
      save()
    else if (m.live && !m.changed && owner && m.query)
      send(m.query)
  }
  else if (event && !['tick', 'received', 'failed', 'render'].includes(event)) {
    const next = event === 'confirm' ? m.confirm : reviewed.includes(event.split(':')[0]) ? undefined : event
    clearReview()
    if (next && next !== 'dismiss') {
      try {
        apply(next)
      }
      catch {
        m.message = t('Check the input format.', 'Vérifiez le format des champs.')
      }
    }
  }

  const good = [t('Saved', 'Enregistré'), t('Recorded', 'Enregistré'), t('Policy applied', 'Règles appliquées'), t('Request started. Load the result.', 'Demande lancée. Chargez le résultat.')]
  if (m.message)
    line(m.message, good.includes(m.message) ? { style: 'status', tone: 'ok', icon: '✓' } : { style: 'callout', tone: m.alert === m.message ? 'danger' : 'warn', icon: m.alert === m.message ? '⛔' : '⚠️' })
  if (m.stale)
    line(t('Stale snapshot · refresh to verify access', 'Instantané ancien · actualisez pour vérifier vos droits'), { style: 'callout', tone: 'info', icon: '🕰' })
  if (m.retry) {
    line(t('Unknown outcome. Reconcile this request before editing.', 'Résultat inconnu. Vérifiez la demande avant toute modification.'), { style: 'callout', tone: 'warn', icon: '🤔' })
    button('retry', t('Check original request', 'Vérifier la demande initiale'), { style: 'primary', icon: '🔍' })
    return JSON.stringify(output)
  }

  if (m.confirm) {
    line(`${t('Cairn review', 'Vérification Cairn')} · ${book().actor} → ${chat}`, { style: 'title', icon: '🛡️', card: 'review' })
    line(m.review, { style: 'note', card: 'review' })
    button('confirm', t('Confirm', 'Confirmer'), { style: 'primary', icon: '✅', card: 'review' })
    button('dismiss', t('Back', 'Retour'), { style: 'quiet', icon: '←', card: 'review' })
    return JSON.stringify(output)
  }

  if (!m.book) {
    button('reload', t('Reload', 'Recharger'), { style: 'primary', icon: '↻' })
    return JSON.stringify(output)
  }

  // Without autosave or a subscription, a quiet tick each minute keeps relative times true;
  // it only redraws and never sends a request.
  output.delay = m.autosave ? 3000 : m.live ? 15000 * 2 ** (m.errors || 0) : 60000
  for (const [tab, title, icon] of [['private', t('My view', 'Ma vue'), '✏️'], ['discussion', t('Discussion', 'Discussion'), '💬'], ['data', t('Live data', 'Données'), '📡'], ['files', t('Publish files', 'Fichiers'), '📄'], ['policy', t('Limits', 'Limites'), '⚖️']]) {
    if (owner || ['private', 'discussion'].includes(tab))
      button(`tab:${tab}`, title, { style: 'tab', icon, selected: m.tab === tab })
  }

  line(`${book().actor} · ${chat}`, { style: 'meta', icon: '👤' })
  // A member who may not use this chat's agent reads its discussion but writes nothing.
  const readOnly = book().writable === false
  if (readOnly)
    line(t('Read only · saving, publishing and commenting need access to this chat’s agent. You can still delete your own view or publication.', 'Lecture seule · enregistrer, partager et commenter demandent l’accès à l’agent de cette conversation. Vous pouvez toujours supprimer votre vue ou votre publication.'), { style: 'callout', tone: 'info', icon: '🔒' })
  if (m.conflict)
    line(t('Revision changed. Copy your edits before reloading.', 'Révision modifiée. Copiez vos modifications avant de recharger.'), { style: 'callout', tone: 'warn', icon: '⚠️' })
  button('reload', t('Reload saved state', 'Recharger la version enregistrée'), { style: 'quiet', icon: '↻' })
  if (m.tab === 'private') {
    const saved = slot()
    line(`${t('Private · one slot per block ID in this chat', 'Privé · une version par identifiant de bloc dans cette conversation')} · ${block.id}`, { style: 'meta', icon: '🔐' })
    if (saved) {
      line(t('My saved view', 'Ma vue enregistrée'), { style: 'title', icon: saved.pinned ? '★' : '🗂', card: 'saved' })
      line(`v${saved.revision} · ${ago(saved.updatedAt)} → ${t('expires', 'expire')} ${ago(saved.expiresAt)}`, { style: 'meta', card: 'saved', title: `${when(saved.updatedAt)} → ${when(saved.expiresAt)}` })
      if (saved.pinned || saved.anchor) {
        line(saved.anchor || t('Pinned', 'Épinglé'), {
          style: 'chip',
          tone: saved.pinned ? 'sun' : 'sky',
          icon: saved.pinned ? '★' : undefined,
          card: 'saved',
        })
      }

      button('restore', t('Restore compatible edits', 'Restaurer les valeurs compatibles'), { icon: '↩', card: 'saved' })
      button('copy', t('Copy link to block', 'Copier le lien vers le bloc'), { icon: '🔗', card: 'saved' })
      button('remove', t('Delete', 'Supprimer'), { style: 'danger', icon: '🗑', card: 'saved' })
    }

    for (const other of book().private || [])
      button(`compare:${other.blockId}`, `${t('Compare', 'Comparer')} · ${other.pinned ? '★ ' : ''}${other.blockId}`, { style: 'chip', icon: '↔' })
    const previous = book().private?.find(item => item.blockId === m.compare) || saved
    if (previous) {
      const report = draft(previous)
      line(`${t('Saved recommendation', 'Recommandation enregistrée')} · ${previous.blockId}`, { style: 'title', icon: '🔎', card: 'compare' })
      line(report.summary || '—', { card: 'compare' })
      line(`${t('Saved with edits', 'Avec modifications')}\n${report.draft || summary(previous.values)}\n${previous.note || ''}`, { style: 'note', card: 'compare' })
      line(`${t('Current answer and changes', 'Réponse et modifications actuelles')}\n${block.draft}`, { style: 'note', card: 'compare' })
      button('diff', m.diff ? t('Hide exact differences', 'Masquer le contenu exact') : t('Inspect exact differences', 'Comparer le contenu exact'), { style: 'quiet', icon: '🧐', card: 'compare' })
      if (m.diff) {
        line(`− ${summary({ source: parsed(previous.source), values: previous.values, note: previous.note })}`, { style: 'removed', card: 'compare' })
        line(`+ ${summary({ source: parsed(block.source), values: block.values, note: f.note || '' })}`, { style: 'added', card: 'compare' })
      }
    }

    if (!readOnly) {
      field('note', t('Private draft', 'Brouillon privé'), 20000, true)
      field('days', t('Retention in days · 1–90', 'Durée en jours · 1–90'), 2)
      if (anchor)
        line(`${t('Selection', 'Sélection')} · ${anchor}`, { style: 'chip', tone: 'sky', icon: '📌' })
      button('pin', f.pinned ? t('Unpin', 'Désépingler') : t('Pin when saved', 'Épingler lors de la sauvegarde'), { style: 'quiet', icon: f.pinned ? '★' : '☆' })
      if (m.unrestored)
        line(t('The saved view differs from the block. Restore it, or save to replace it.', 'La vue enregistrée diffère du bloc. Restaurez-la, ou enregistrez pour la remplacer.'), { style: 'callout', tone: 'sun', icon: '🪄' })
      else
        line(dirty() ? t('Unsaved changes', 'Modifications non enregistrées') : t('No local changes', 'Aucune modification locale'), { style: 'status', tone: dirty() ? 'sun' : 'ok', icon: dirty() ? '✎' : '✓' })
      if (!m.conflict && block.valid) {
        button('save', t('Save privately', 'Enregistrer pour moi'), { style: 'primary', icon: '💾' })
        if ((!saved || saved.source === block.source) && !m.unrestored)
          button('auto', m.autosave ? t('Pause autosave', 'Suspendre la sauvegarde') : t('Sync changes while open · 3 s', 'Synchroniser pendant l’ouverture · 3 s'), { icon: m.autosave ? '⏸' : '🔄' })
      }
    }

    line(t('Only saved views sync. Closing discards unsaved notes.', 'Seules les vues enregistrées sont synchronisées. Fermer efface les notes non enregistrées.'), { style: 'meta' })
  }

  if (m.tab === 'discussion') {
    const post = shared()
    line(t('Visible to authorized chat readers. Write a redacted excerpt.', 'Visible des lecteurs autorisés. Rédigez un extrait expurgé.'), { style: 'meta', icon: '👀' })
    if (m.sharedChanged)
      line(t('The discussion changed. Your private draft is kept.', 'La discussion a changé. Votre brouillon privé est conservé.'), { style: 'callout', tone: 'info', icon: '✨' })
    line(`${t('Discussion as of', 'Discussion mise à jour')} ${ago(m.listedAt)}`, { style: 'meta', title: when(m.listedAt) })
    button('refreshShared', t('Reload discussion', 'Recharger la discussion'), { style: 'quiet', icon: '↻' })

    if (!readOnly)
      field('publicAnchor', t('Public reference · row, point or range', 'Repère partagé · ligne, point ou plage'), 512)
    if (post) {
      if (moved())
        line(t('The block changed since this view was shared. Its author can republish it for a decision on the current version.', 'Le bloc a changé depuis ce partage. Son auteur peut le republier pour décider sur la version actuelle.'), { style: 'callout', tone: 'sun', icon: '🪄' })
      line([post.anchor, post.text].filter(Boolean).join('\n'), {
        style: 'bubble',
        who: post.author,
        meta: `${t('shared view', 'vue partagée')} · v${post.sourceRevision} · ${t('expires', 'expire')} ${ago(post.expiresAt)}`,
        title: when(post.expiresAt),
        card: 'thread',
      })
      for (const comment of post.comments || []) {
        line(comment.text, {
          style: 'bubble',
          who: comment.actor,
          meta: [comment.sourceRevision !== post.sourceRevision ? t('Earlier revision', 'Ancienne version') : '', comment.anchor, comment.resolved ? `✓ ${t('resolved', 'résolu')}` : ''].filter(Boolean).join(' · '),
          tone: comment.resolved ? 'ok' : undefined,
          card: 'thread',
        })
        if (!readOnly && !comment.resolved && (owner || [post.author, comment.actor].includes(book().actor)))
          button(`resolve:${comment.id}`, t('Resolve comment', 'Résoudre'), { style: 'quiet', icon: '✓', card: 'thread' })
      }

      if (post.decision) {
        line(post.decision.text, {
          style: 'decision',
          who: post.decision.actor,
          icon: '✅',
          card: 'thread',
        })
      }

      if (!readOnly) {
        field('response', t('Comment or decision', 'Commentaire ou décision'), 4000, true)
        button('respond:comment', t('Review comment', 'Vérifier le commentaire'), { style: 'primary', icon: '💬' })
      }

      if (!post.decision && !readOnly && !moved())
        button('respond:decide', t('Review shared decision · the first person with access to this chat’s agent decides', 'Vérifier la décision partagée · la première personne ayant accès à l’agent de cette conversation décide'), { icon: '✅' })
      // The installation owner moderates every shared view, as the server allows.
      if (post.author === book().actor || owner)
        button('withdraw', t('Revoke access', 'Révoquer'), { style: 'danger', icon: '🚫' })
    }

    // The installation owner sees and can withdraw every shared view of the chat, including
    // views on blocks this message does not show.
    if (owner) {
      for (const other of (book().shared || []).filter(item => item.blockId !== block.id)) {
        line(other.text, {
          style: 'bubble',
          who: other.author,
          meta: `${t('Other shared view', 'Autre vue partagée')} · ${other.blockId} · ${t('expires', 'expire')} ${ago(other.expiresAt)}`,
          title: when(other.expiresAt),
          card: `other:${other.blockId}`,
        })
        button(`withdraw:${other.blockId}`, `${t('Revoke access', 'Révoquer')} · ${other.blockId}`, { style: 'danger', icon: '🚫', card: `other:${other.blockId}` })
      }
    }

    if (!readOnly && (!post || post.author === book().actor)) {
      field('share', t('Shared text only', 'Texte à partager'), 4000, true)
      field('expiry', t('Days · 1–30, default 7', 'Jours · 1–30, 7 par défaut'), 2)
      button('showShare', t('Preview publication', 'Aperçu du partage'), { style: post ? undefined : 'primary', icon: '📣' })
    }
  }

  if (owner && m.tab === 'data') {
    line(t('One read per refresh. Subscriptions pause offscreen and back off on failure.', 'Une lecture par actualisation. Pause hors écran, délai progressif en cas d’erreur.'), { style: 'meta', icon: '📡' })
    field('kind', `${t('Source kind', 'Type de source')} · conversation · plan · wait · job · task · artifact · plugin`)
    field('id', t('Source ID · default self', 'Identifiant source · self par défaut'))
    field('fields', t('Columns separated by commas', 'Colonnes séparées par une virgule'))
    field('filter', t('Filter', 'Filtre'))
    field('sort', t('Sort by', 'Trier par'))
    button('desc', f.descending ? '↓' : '↑', { style: 'chip' })
    field('limit', t('Page size · 1–100', 'Taille de page · 1–100'), 3)
    field('sample', t('Sample size · 1–1000', 'Échantillon · 1–1000'), 4)
    field('aggregate', t('Numeric column for statistics', 'Colonne numérique des statistiques'))
    button('load', t('Load first page', 'Charger la première page'), { style: 'primary', icon: '⬇' })
    if (m.page) {
      line(`#${m.seq} · ${ago(m.at)} · ${m.page.partial ? t('Partial', 'Partiel') : t('Snapshot', 'Instantané')}`, {
        style: 'status',
        tone: m.page.partial ? 'sun' : 'sky',
        icon: m.live ? '🔴' : '📸',
        title: when(m.at),
        card: 'page',
      })
      line(summary(m.query), { style: 'code', card: 'page' })
      if (m.changed && m.previous) {
        line(t('Results changed. Check removed rows, units and recommendations before continuing.', 'Données modifiées. Revérifiez les lignes supprimées, les unités et les recommandations.'), {
          style: 'callout',
          tone: 'warn',
          icon: '⚠️',
          card: 'page',
        })
        for (const text of differences(m.previous, m.page.rows))
          line(text, { style: 'code', card: 'page' })
        line(`− ${summary(m.previous)}`, { style: 'removed', card: 'page' })
      }
      else if (m.changed) {
        // The changed page is no longer shown, so there is no row diff to draw.
        line(t('An earlier read changed. Check this data, units and recommendations, then use the new snapshot.', 'Une lecture précédente a changé. Revérifiez ces données, les unités et les recommandations, puis utilisez les nouvelles données.'), {
          style: 'callout',
          tone: 'warn',
          icon: '⚠️',
          card: 'page',
        })
      }

      if (m.changed) {
        button('accept', t('Use new snapshot', 'Utiliser ces données'), { style: 'primary', icon: '✓', card: 'page' })
      }

      line(`+ ${summary(m.page)}`, { style: 'added', card: 'page' })
      if (m.page.nextCursor)
        button('next', t('Next page', 'Page suivante'), { icon: '→', card: 'page' })
      if (!m.changed)
        button('live', m.live ? t('Pause updates', 'Suspendre') : t('Subscribe · 15 s', 'Suivre · 15 s'), { icon: m.live ? '⏸' : '🔴', card: 'page' })
    }

    line(t('Registered plugin resources · one read using the instance grant', 'Ressources du plugin · une lecture avec les droits de la connexion'), { style: 'title', icon: '🧩' })
    field('plugin', t('Plugin ID · as installed, for example github', 'Identifiant du plugin · tel qu’installé, par exemple github'))
    field('instance', t('Account instance ID', 'Identifiant de connexion'))
    field('resource', t('Resource type', 'Type de ressource'))
    field('search', t('Search', 'Recherche'))
    field('pluginPage', 'Page · 1–10000', 5)
    button('plugin', t('Request list', 'Demander la liste'), { icon: '🧩' })
  }

  if (owner && m.tab === 'files') {
    line(t('Save Markdown artifacts to this chat. Originals remain available. No automatic undo.', 'Enregistrer des fichiers Markdown dans cette conversation. Originaux conservés. Pas d’annulation automatique.'), { style: 'meta', icon: '📄' })
    // Preparing stays blocked until the reader accepts changed live data: say where.
    if (m.changed)
      line(t('Live data changed. Accept it first with “Use new snapshot” on the Live data tab, then prepare again.', 'Les données ont changé. Acceptez-les d’abord avec « Utiliser ces données » dans l’onglet Données, puis préparez à nouveau.'), { style: 'callout', tone: 'warn', icon: '📡' })
    if (m.proposal) {
      const { token, ...review } = m.proposal
      const tones = new Map([
        ['completed', 'ok'],
        ['prepared', 'sky'],
        ['partial', 'sun'],
        ['retryable', 'sun'],
        ['partial-cancelled', 'sun'],
        ['partial-expired', 'sun'],
        ['unknown', 'sun'],
      ])
      const tone = tones.get(m.status) || 'danger'
      line(t('Cairn review · actor, destination, bytes, original and new content', 'Vérification Cairn · auteur, destination, octets, original et nouveau contenu'), { style: 'title', icon: '🛡️', card: 'proposal' })
      line(summary(review), { style: 'code', card: 'proposal' })
      const labels = new Map([
        ['prepared', t('Prepared · ready to confirm', 'Préparé · prêt à confirmer')],
        ['retryable', t('Not saved yet · can retry', 'Pas encore enregistré · nouvel essai possible')],
        ['partial', t('Partly saved', 'Partiellement enregistré')],
        ['completed', t('Saved', 'Enregistré')],
        ['failed', t('Failed', 'Échec')],
        ['cancelled', t('Cancelled', 'Annulé')],
        ['partial-cancelled', t('Partly saved · rest cancelled', 'Partiellement enregistré · reste annulé')],
        ['expired', t('Expired', 'Expiré')],
        ['partial-expired', t('Partly saved · rest expired', 'Partiellement enregistré · reste expiré')],
        ['unknown', t('Unknown outcome · verify the receipt', 'Résultat inconnu · vérifiez le reçu')],
      ])
      const status = labels.get(m.status) || m.status
      line(`${status} · ${token}`, { style: 'status', tone, card: 'proposal' })
      if (m.results)
        line(summary(m.results), { style: 'code', card: 'proposal' })
      const actionable = m.status === 'prepared' || (resumable() && savable())
      if (actionable && (m.prepared !== fingerprint() || m.changed)) {
        line(t('Inputs changed. Prepare again.', 'Données modifiées. Préparez à nouveau.'), {
          style: 'callout',
          tone: 'warn',
          icon: '⚠️',
          card: 'proposal',
        })
      }
      else if (actionable && unreviewed()) {
        line(t('An original is no longer available to compare. Prepare again.', 'Un original n’est plus disponible pour la comparaison. Préparez à nouveau.'), {
          style: 'callout',
          tone: 'warn',
          icon: '⚠️',
          card: 'proposal',
        })
      }
      else if (m.status === 'prepared' || (resumable() && m.verified && savable())) {
        button('execute', resumable() ? t('Retry unsaved items', 'Réessayer les éléments manquants') : t('Confirm and save files', 'Confirmer et enregistrer'), { style: 'primary', icon: '✅', card: 'proposal' })
      }

      button('status', t('Verify receipt', 'Vérifier le reçu'), { icon: '🔍', card: 'proposal' })
      // The receipt cancels whatever is still unsaved, after a partial save too.
      if (m.status === 'prepared' || (resumable() && savable()))
        button('cancel', resumable() ? t('Cancel unsaved items', 'Annuler les éléments restants') : t('Cancel proposal', 'Annuler la proposition'), { style: 'danger', icon: '✖', card: 'proposal' })
      button('discard', t('Back to editor', 'Retour à l’éditeur'), { style: 'quiet', icon: '←', card: 'proposal' })
    }
    else {
      button('fill', t('Use current draft', 'Utiliser le brouillon'), { style: 'quiet', icon: '✨' })
      for (let i = 0; i < (m.count || 1); i++) {
        field(`title${i}`, `${t('File title · 160 bytes', 'Titre · 160 octets')} ${i + 1}`)
        field(`prior${i}`, t('Previous version ID · optional', 'Version précédente · facultatif'))
        field(`text${i}`, t('Markdown content', 'Contenu Markdown'), 49152, true)
      }

      if ((m.count || 1) < 5)
        button('append', t('Add file', 'Ajouter'), { icon: '➕' })
      if (m.count > 1)
        button('pop', t('Remove last file', 'Retirer le dernier'), { style: 'quiet', icon: '➖' })
      if (!m.changed)
        button('prepare', t('Prepare and review', 'Préparer et vérifier'), { style: 'primary', icon: '🔍' })
      field('token', t('Previous receipt ID', 'Identifiant de reçu'))
      button('recover', t('Find receipt', 'Rechercher le reçu'), { style: 'quiet', icon: '🧾' })
    }
  }

  if (owner && m.tab === 'policy') {
    button('policy', t('Read installation policy', 'Lire les règles de l’installation'), { icon: '⚖️' })
    if (m.policy) {
      line(t('Owner only. Disable operations with enabled=false. Bytes, items, queries, plugins and blocked agent IDs apply installation-wide.', 'Propriétaire uniquement. enabled=false désactive les opérations. Limites en octets, éléments, lectures, plugins et agents bloqués pour toute l’installation.'), { style: 'meta', icon: '👑' })
      // The largest valid policy, printed with indentation, stays under 64,000 characters.
      field('policy', t('Policy as JSON · enabled, limits and blocked IDs', 'Règles au format JSON · activation, limites et identifiants bloqués'), 64000, true)
      button('reviewPolicy', t('Review policy change', 'Vérifier la modification'), { style: 'primary', icon: '🛡️' })
    }
  }

  return JSON.stringify(output)
})
