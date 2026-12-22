const $ = (selector) => document.querySelector(selector)
const glyphs = {
  timeline: 'M3 4v16h18M7 8h5m-2 4h7m-3 4h7',
  plus: 'M5 12h14M12 5v14',
  chevron: 'M6 9l6 6 6-6',
  spinner: 'M21.5 12a9.5 9.5 0 1 1-9.5-9.5',
  canceled: 'M21.5 12a9.5 9.5 0 1 1-19 0 9.5 9.5 0 1 1 19 0M5.3 18.7 18.7 5.3',
  list: 'M9 6h12M9 12h12M9 18h12M3 6h.5M3 12h.5M3 18h.5',
  repo: 'M5 20V5a2 2 0 0 1 2-2h12v18H7a2 2 0 1 1 0-4h12M9 3v7l2-1.8 2 1.8V3',
  branch: 'M6 3v12M6 15c0-6 12 0 12-7M9 18a3 3 0 1 1-6 0 3 3 0 1 1 6 0M21 5a3 3 0 1 1-6 0 3 3 0 1 1 6 0',
  commit: 'M2 12h5m10 0h5M17 12a5 5 0 1 1-10 0 5 5 0 1 1 10 0',
  next: 'M5 5v14l10-7zM19 5v14',
  stop: 'M6 6h12v12H6z',
  clock: 'M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M12 7v5l3 2',
  check: 'M4 12l5 5L20 6',
  ok: 'M21.5 12a9.5 9.5 0 1 1-19 0 9.5 9.5 0 1 1 19 0M7.5 12l3 3 6-6',
  redo: 'M3 10a9 9 0 0 1 15-5l3 3m0-5v5h-5M21 14A9 9 0 0 1 6 19l-3-3m0 5v-5h5',
  reject: 'M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M9 9l6 6m0-6-6 6',
  x: 'M6 6l12 12M6 18 18 6',
  arrow: 'M5 12h14M13 6l6 6-6 6',
  tree: 'M9 3h6v5H9zM3 16h6v5H3zM15 16h6v5h-6zM12 8v4m-6 4v-4h12v4',
  shield: 'M12 2l8 3v6q0 7-8 11-8-4-8-11V5zM8 12l3 3 5-6',
  code: 'M7 7l-5 5 5 5m10-10 5 5-5 5M14 4l-4 16',
  file: 'M6 3h8l5 5v13H5V3zM14 4v5h5M9 13h6m-6 4h4',
  comment: 'M5 4h14a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H10l-5 4v-4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2z',
  search: 'M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0M15 15l6 6',
  stack: 'M12 2 2 7l10 5 10-5zM2 12l10 5 10-5M2 17l10 5 10-5',
  flask: 'M9 3h6m-5 0v7L4 20q0 1 1 1h14q1 0 1-1l-6-10V3M8 14h8',
  cube: 'M12 2 3 7v10l9 5 9-5V7zM3 7l9 5 9-5M12 12v10',
  db: 'M4 6a8 3 0 1 1 16 0 8 3 0 1 1-16 0M4 6v12a8 3 0 1 0 16 0V6M4 12a8 3 0 1 0 16 0',
  play: 'M6 4v16l13-8z',
  terminal: 'M4 5l7 7-7 7m8 0h8',
}
const icon = (name) =>
  `<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="${glyphs[name]}"/></svg>`
const escapeText = (value) =>
  String(value)
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;')
const button = (action, label, glyph = '', style = 'btn', attrs = '') =>
  `<button type="button" class="${style}" data-action="${action}" ${attrs}>${glyph ? icon(glyph) : ''}${label}</button>`
const pad = (i) => String(i).padStart(2, '0')
const clock = (date) => date.toTimeString().slice(0, 8)
const dateTime = (date) =>
  `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${clock(date)}`
const badge = (text, color, glyph, extra = '') =>
  `<span class="status ${color} ${extra}">${icon(glyph)}${text}</span>`

const esc = escapeText
const markdown = new marked.Marked({
  breaks: true,
  renderer: {
    html: ({ text }) => esc(text),
    image: ({ text }) => esc(text),
    link({ href, tokens }) {
      // Leave local paths and non-web URLs as text. The workbench uses the URL fragment for sign-in.
      return /^https?:\/\//i.test(href) ? false : this.parser.parseInline(tokens)
    },
    heading({ tokens, depth }) {
      const level = Math.min(6, depth + 2)
      return `<h${level}>${this.parser.parseInline(tokens)}</h${level}>`
    },
  },
})
function output(text, inline = false) {
  const html = DOMPurify.sanitize(inline ? markdown.parseInline(text) : markdown.parse(text), {
    ALLOWED_TAGS: [
      'p', 'br', 'hr', 'h3', 'h4', 'h5', 'h6', 'strong', 'em', 'del', 'a', 'pre', 'code',
      'blockquote', 'ol', 'ul', 'li', 'input', 'table', 'thead', 'tbody', 'tr', 'th', 'td',
    ],
    ALLOWED_ATTR: ['href', 'title', 'start', 'align', 'type', 'disabled', 'checked'],
    ALLOW_DATA_ATTR: false,
  })
  return inline ? html : `<div class="output">${html}</div>`
}
const token = location.hash.slice(1) || sessionStorage.getItem('spectl-token')
if (location.hash) {
  sessionStorage.setItem('spectl-token', token)
  history.replaceState(null, '', location.pathname)
}
async function api(path, body, key) {
  const headers = { Authorization: 'Bearer ' + token }
  if (body) {
    headers['Content-Type'] = 'application/json'
    if (key) headers['Idempotency-Key'] = key
  }
  const response = await fetch('/api/v1/' + path, {
    headers,
    method: body ? 'POST' : 'GET',
    body: JSON.stringify(body),
  }).catch(() => {
    throw new Error('Cannot reach the local spectl server. Open the latest link printed by spectl workflow web.')
  })
  if (response.status === 401) throw new Error('Open the full link printed by spectl in your terminal.')
  if (!response.ok)
    throw new Error(
      (await response.json().catch(() => null))?.error || 'Request failed. Check the local spectl server.',
    )
  return response.json()
}

let workspace,
  task,
  tasks = [],
  lanes = [],
  tab = 0,
  selected = '',
  diff,
  diffError = '',
  epoch = 0
const running = (t) => ['running', 'stopping', 'finalizing'].includes(t.hostState)
const pending = (t) => t.delivery === 'pending_review'
const source = (t) => ({ web: 'Web', cli: 'CLI', legacy: 'Imported' })[t.source]
function state(t) {
  if (t.hostState === 'interrupted') return ['Interrupted', 'bad', 'stop']
  if (t.hostState === 'stopping') return ['Stopping', 'muted', 'stop']
  if (t.hostState === 'finalizing') return ['Finishing', 'active', 'clock']
  if (running(t)) return ['Running', 'active', 'play']
  if (t.delivery === 'rebasing') return ['Rebasing and verifying', 'active', 'clock']
  if (pending(t)) return ['Ready for review', 'good', 'shield']
  if (t.delivery === 'landed') return ['Merged', 'good', 'ok']
  if (t.delivery === 'landing') return ['Merging', 'active', 'clock']
  if (t.delivery === 'applied') return ['Applied', 'good', 'ok']
  if (t.state === 'CANCELLED') return ['Canceled', 'muted', 'stop']
  if (t.state === 'PASSED') return ['Passed', 'good', 'ok']
  return ['Failed', 'bad', 'reject']
}
function runtimeLabel(runtime, model, compact = false) {
  if (!runtime) return ''
  const name = { claude: 'Claude', codex: 'Codex', spectl: 'spectl', custom: 'Custom' }[runtime] || 'Custom'
  const logo =
    runtime === 'claude' || runtime === 'codex'
      ? `<img src="/${runtime}.svg" alt="">`
      : runtime === 'spectl'
        ? '<img src="/logo.png" alt="">'
        : icon('terminal')
  const detail = runtime === 'spectl' ? '' : model || 'Default model'
  const full = esc(detail ? name + ' · ' + detail : name)
  return `<span class="runtime" title="${full}" aria-label="${full}">${logo}<span>${compact && detail ? esc(detail) : full}</span></span>`
}
function agent(stage, role, compact = false) {
  const runtime = stage?.roles.find((r) => r.name === role)?.runtime
  const models = task.trace.models
  const model = models ? models.find((m) => m.stage === stage?.name && m.role === role)?.model : 'Not recorded'
  return runtimeLabel(runtime, model, compact)
}
const title = (s) => s.charAt(0).toUpperCase() + s.slice(1)
const roundRecord = (l, p) => l.shard?.rounds.find((r) => r.round === p.round)
const reviews = (l, p) => task.trace.reviews.filter((v) => v.shard === l.shard?.id && v.round === p.round)
// Older runs reported the same missing workflow as both removed and deleted.
function runDiagnostics({ diagnostics, baseGitSha }) {
  const missing = diagnostics.find(
    (d) =>
      d.code === 'GUARDRAIL_VIOLATION' &&
      d.file &&
      d.message === `protected workflows file '${d.file}' was removed`,
  )
  if (!missing) return diagnostics
  const { file, code } = missing
  const duplicate = `protected file '${file}' was deleted`
  const message = `The isolated worktree was missing '${file}'. Check that the file exists in the base commit (${baseGitSha.slice(0, 9)}) before retrying.`
  return diagnostics
    .filter((d) => d.code !== code || d.file !== file || d.message !== duplicate)
    .map((d) => (d === missing ? { ...d, message } : d))
}
function isBugFix() {
  return task.shards.length === 1 &&
    (task.workflowType === 'fixes' || task.stages.some((s) => s.name === 'reproduce')) &&
    !task.stages.some((s) => s.kind === 'review' || s.kind === 'design')
}
function makeLanes() {
  const rows = []
  const stages = task.stages
  const fix = isBugFix()
  // A guardrail could previously end a run before its active shard was marked rejected.
  const unfinished = task.shards.filter((s) => s.state === 'RUNNING' || s.state === 'REJECTED')
  const shardStage = stages.find((s) => s.kind === 'implement') || stages.find((s) => s.kind === 'review')
  const stageByName = (name) => stages.find((s) => s.name === name)
  function add(stage, role, column, name, shard) {
    const pieces = []
    const tracks = []
    task.trace.activities.forEach((a, i) => {
      if (fix) {
        if (a.stage !== stage.name || a.role !== role.name) return
      } else if (shard ? a.shard !== shard.id : a.shard || a.stage !== stage.name || a.role !== role.name) return
      const activityStage = stageByName(a.stage)
      const { kind } = activityStage
      const integrated = fix && kind === 'verify' && !a.shard
      // Older tasks recorded one final integration check without its implementation round.
      const round = integrated && !role.round && !a.response ? task.shards[0].round :
        shard || (kind === 'verify' && fix) ? a.round : 0
      const start = a.startMs / 1000,
        end = a.endMs == null ? task.at : a.endMs / 1000
      let track = tracks.findIndex((t) => t <= start)
      if (track === -1) track = tracks.length
      tracks[track] = end
      const type =
        a.passed == null ? (a.endMs == null && running(task) ? 'live' : 'stopped') : a.passed ? 'ok' : 'block'
      const short = integrated ? 'Integration' :
        kind === 'implement' ? (round > 1 ? 'Rework' : 'Code') : title(activityStage.name)
      pieces.push({
        ...a,
        key: 'p' + i,
        kind,
        start,
        end,
        track,
        round,
        type,
        short,
        reviewRole: kind === 'review' && activityStage.roles.length > 1 ? esc(a.role) : '',
        label: (round ? 'R' + round + ' · ' : '') + short + (type === 'block' ? ' rejected' : ''),
      })
    })
    if (shard && !pieces.length) {
      for (const r of shard.rounds)
        pieces.push({
          key: 'h' + rows.length + 'r' + r.round,
          round: r.round,
          type: r.state === 'PASSED' ? 'ok' : 'block',
          role: role.name,
          stage: stage.name,
          short: title(r.state.toLowerCase()),
          historical: true,
        })
    }
    const last =
      pieces.find((p) => p.type === 'live') ||
      pieces.findLast((p) => p.round === pieces.at(-1).round && p.type === 'block') ||
      pieces.at(-1)
    const state = shard?.state || role.state
    const failed =
      task.state === 'ERROR' &&
      (state === 'REJECTED' ||
        (stage.state === 'REJECTED' && shard && unfinished.length === 1 && unfinished[0] === shard))
    if (!fix && failed && last?.type === 'ok' && shard && !shard.rounds.some((r) => r.round === last.round)) {
      last.type = 'block'
      last.label += task.diagnostics[0]?.code === 'GUARDRAIL_VIOLATION' ? ' · Check failed' : ' · Failed'
    }
    let status = ['Waiting', 'muted', 'clock']
    if (state === 'PASSED') status = ['Passed', 'good', 'check']
    else if (failed) status = ['Failed', 'bad', 'reject']
    else if (last?.type === 'live')
      status = [
        last.short,
        last.round > 1 ? 'heat' : 'active',
        last.round > 1 ? 'redo' : last.kind === 'review' ? 'shield' : 'play',
      ]
    else if (last?.type === 'stopped') status = ['Stopped', 'muted', 'stop']
    else if (last?.type === 'block' || ['REJECTED', 'FAST_FAIL'].includes(state))
      status = [task.state === 'ERROR' ? 'Failed' : 'Rejected', 'bad', 'reject']
    else if (last?.type === 'ok' && !shard) status = ['Complete', 'good', 'check']
    else if (!running(task)) status = ['Stopped', 'muted', 'stop']
    const stageName = esc(title(stage.name))
    const showRole = stage.roles.length > 1 && stage.roles.some((r) => r.name === role.name)
    rows.push({
      id: rows.length,
      stage,
      stageName,
      stageLabel: showRole ? `${stageName} <span class="stage-role">${esc(role.name)}</span>` : stageName,
      role: role.name,
      column,
      name: esc(name),
      shard,
      pieces,
      failure: failed ? task.diagnostics[0]?.message : null,
      last,
      primary: shard?.rounds.some((r) => r.round === last?.round)
        ? pieces.find((a) => a.round === last.round && a.kind === 'implement') || last
        : last,
      status,
      tracks: Math.max(1, tracks.length),
      waiting: shard ? 'Waiting for dependencies' : 'Not started',
    })
  }
  let col = 0
  for (const stage of stages.filter((s) => ['research', 'design'].includes(s.kind))) {
    for (const role of stage.roles) {
      add(stage, role, col, stage.kind === 'design' && stage.roles.length === 1 ? 'Plan' : title(role.name))
      if (task.trace.stages.find((s) => s.id === stage.name)?.mode === 'sequential') col++
    }
    col = rows.length ? rows.at(-1).column + 1 : col
  }
  if (shardStage) {
    if (!task.shards.length) add(shardStage, { name: 'Awaiting plan' }, col, 'Shards')
    for (const shard of task.shards) {
      const plan = task.trace.shards.find((s) => s.id === shard.id)
      add(shardStage, { name: shard.role }, col + shard.wave - 1, plan?.title || shard.id, shard)
    }
    col = rows.at(-1).column + 1
  }
  for (const stage of stages.filter((s) => s.kind === 'verify')) add(stage, stage.roles[0], col++, 'Integration')
  return rows
}
function current() {
  const row =
    lanes.find((l) => l.pieces.some((p) => p.key === selected)) ||
    lanes.find((l) => l.shard?.round > 1 && l.last?.type === 'live') ||
    lanes.find((l) => l.last?.type === 'live') ||
    lanes.find((l) => l.failure && l.last) ||
    lanes.find((l) => l.shard?.round > 1 && l.last) ||
    lanes.find((l) => l.shard && l.last) ||
    lanes.findLast((l) => l.last)
  return [row, row?.pieces.find((p) => p.key === selected) || row?.primary]
}
function render() {
  if (!task) return
  const focus = document.activeElement.dataset.action
  const expanded = [...document.querySelectorAll('.inspector details[open]')].map((d) => d.id)
  const previous = $('.live-output')
  const offset = previous && previous.scrollTop + previous.clientHeight < previous.scrollHeight - 1
    ? previous.scrollTop : null
  const scroll = $('.canvas-scroll')?.scrollLeft || 0
  lanes = makeLanes()
  const [label, color, glyph] = state(task)
  const nav = ['Graph', 'Timeline', 'Review', 'Changes']
  document.title = nav[tab] + ' · ' + task.goal + ' · spectl'
  const controls =
    task.hostState === 'running'
      ? button('stop', 'Stop', 'stop')
      : pending(task) || task.delivery === 'rebasing'
        ? tab === 3 ? '' : button('tab3', 'View changes', 'code', 'btn step')
        : running(task) ? '' : button('retry', 'Run again', 'redo')
  $('#main').innerHTML = `
    <header class="between intro">
      <div>
        <div class="group"><h1>${esc(task.goal)}</h1>${badge(label, color, glyph, 'titleStatus')}</div>
        <div class="meta">
          <span class="mono">${esc(task.runId)}</span><span>${source(task)}</span>
          <span>${icon('tree')}${esc(task.workflowType)}</span>
          <span class="base mono" title="Original workflow base">${icon('commit')}${esc(task.baseGitSha.slice(0, 9))}</span>
          <span>${icon('clock')}Started <time>${dateTime(task.start)}</time></span>
        </div>
      </div>
      <div class="row actions">${controls}</div>
    </header>
    <div class="row tabs" role="group" aria-label="Task views">
      ${nav.map((n, i) => button('tab' + i, n, ['tree', 'timeline', 'shield', 'code'][i], 'tab', i === tab ? 'aria-current="page"' : '')).join('')}
    </div>
    ${task.diagnostics.map((d) => `<div class="note bad"><b>${esc(d.code)}</b><p>${esc(d.message)}</p></div>`).join('')}
    ${
      task.state === 'ERROR' && task.stages.every((s) => s.state === 'PENDING') && !task.trace.activities.length
        ? empty('Workflow could not start', 'No agents ran. Resolve the error above before starting a new task.')
        : [graph, timeline, review, changes][tab]()
    }`
  if ($('.canvas-scroll')) $('.canvas-scroll').scrollLeft = scroll
  for (const id of expanded) document.getElementById(id)?.setAttribute('open', '')
  const live = $('.live-output')
  if (live) live.scrollTop = previous?.id === live.id && offset != null ? offset : live.scrollHeight
  if (focus && !dialog.open)
    document.querySelector(`[data-action="${CSS.escape(focus)}"]`)?.focus({ preventScroll: true })
}

const atPercent = (t) => (100 * t) / (task.at || 1) + '%'
const instant = (seconds) => new Date(task.start.getTime() + Math.round(seconds * 1000))
function timestamp(seconds) {
  const date = instant(seconds)
  const value = date.toDateString() === task.start.toDateString() ? clock(date) : dateTime(date)
  return value + (task.at < 60 ? '.' + Math.floor(date.getMilliseconds() / 100) : '')
}
const interval = (p) => timestamp(p.start) + ' – ' + timestamp(p.end)
const glyphFor = (p) =>
  ({
    live: p.short.toLowerCase().includes('review') ? 'shield' : p.round > 1 ? 'redo' : 'play',
    ok: 'check',
    block: 'reject',
    stopped: 'stop',
  })[p.type]
function timeline() {
  if (!task.trace.activities.length)
    return empty(
      'No recorded intervals',
      running(task) ? 'Waiting for the first activity.' : 'This task has no timing data.',
    )
  const main = $('#main')
  const style = getComputedStyle(main)
  const px = (name) => parseFloat(style.getPropertyValue(name))
  const width = main.clientWidth - px('--left') - px('--side') - px('--right')
  const tickWidth = 80
  const target = Math.max(2, Math.min(8, Math.floor(width / tickWidth)))
  const step =
    [1, 2, 5, 10, 15, 20, 30, 60, 90, 120, 180].find((n) => n * target >= task.at * 0.9) ||
    Math.ceil(task.at / target)
  let ticks = '',
    grid = ''
  for (let s = 0; s < task.at * (1 - tickWidth / width); s += step) {
    const left = atPercent(s)
    ticks += `<time style="left:${left}">${clock(instant(s))}</time>`
    grid += `<i class="gridline" style="left:${left}"></i>`
  }
  function bar(l, p) {
    const label = p.label + ' · ' + esc(p.role) + ' · ' + interval(p)
    return `<div class="piece" style="top:${((p.track + 0.5) * 100) / l.tracks}%;left:${atPercent(p.start)};width:${atPercent(p.end - p.start)}">
      <button type="button" data-action="pick-${p.key}" class="bar ${p.type}" aria-label="${label}" title="${label}" aria-pressed="${p.key === selected}">
        ${icon(glyphFor(p))}<span class="long">${p.label}${p.reviewRole ? ' · ' + p.reviewRole : ''}</span><span class="brief">${p.reviewRole || p.short}</span>
      </button></div>`
  }
  function lane(l) {
    const detail = l.stage.kind === 'review' ? esc(task.branch) : agent(l.stage, l.role, true) || esc(l.role)
    const name = `<span class="name"><span><b>${l.stageLabel}</b><small>${detail}</small></span></span>${badge(...l.status)}`
    const label = l.last
      ? button('pick-' + l.last.key, name, '', 'identity')
      : `<div class="identity">${name}</div>`
    const note = task.state === 'CANCELLED' ? 'Task canceled' : running(task) ? l.waiting : 'Not started'
    return `<div style="min-height:${l.tracks * 36 + 12}px" class="lane ${l === current()[0] ? 'selected' : ''}">
      ${label}<div class="track">${grid}${l.last ? l.pieces.map((p) => bar(l, p)).join('') : `<span class="waiting">${note}</span>`}</div></div>`
  }
  return `<section class="panel" aria-label="Execution timeline">
    <div id="timeline">
      <div class="lane ruler">
        <div class="identity"><span>Stage</span><span>Status</span></div>
        <div class="track">${grid}${ticks}<time class="now">${clock(instant(task.at))}</time></div>
      </div>
      ${lanes.map(lane).join('')}
    </div>
    <div id="inspector" class="inspector" aria-live="polite">${inspect()}</div>
  </section>`
}

function graph() {
  if (!lanes.length)
    return empty('No execution graph', running(task) ? 'Preparing the workflow.' : 'No stages were started.')
  const [focus, part] = current()
  const small = $('#main').getBoundingClientRect().width <= 730
  const rows = lanes.filter((l) => l.shard)
  const ready = rows.filter((l) => l.shard.state === 'PASSED').length
  const columns = Array.from({ length: lanes.at(-1).column + 1 }, (_, i) => lanes.filter((l) => l.column === i))
  const wide = Math.max(3, ...columns.map((c) => c.length))
  const count = columns.length
  const size = small ? Math.max(396, 117 * count) : 130 * wide
  for (const [i, column] of columns.entries()) {
    column.forEach((l, j) => {
      const x = count === 1 ? 50 : (small ? 10 : 10.4) + ((small ? 80 : 79.2) * i) / (count - 1)
      const y = 51 + (j - (column.length - 1) / 2) * (small ? 100 / wide : 90 / wide)
      l.x = small ? y : x
      l.y = small ? x : y
    })
  }
  function route(a, b) {
    const mid = (a.x + b.x) / 2,
      h = (a.y + b.y) / 2
    const d = small ? `M${a.x} ${a.y} V${h} H${b.x} V${b.y}` : `M${a.x} ${a.y} H${mid} V${b.y} H${b.x}`
    return `<path d="${d}" class="${!b.last ? 'future' : b === focus ? 'toward' : ''}"/>`
  }
  const links = lanes
    .map((l) => {
      if (!l.column) return ''
      const required = task.trace.shards.find((s) => s.id === l.shard?.id)?.requires
      let parents = columns[l.column - 1]
      if (required?.length) parents = rows.filter((r) => required.includes(r.shard.id))
      if (l.stage.kind === 'verify' && rows.length)
        parents = rows.filter((r) => !task.trace.shards.some((s) => s.requires.includes(r.shard.id)))
      return parents.map((p) => route(p, l)).join('')
    })
    .join('')
  let loops = '',
    history = ''
  for (const row of rows) {
    const prev = row.pieces.findLast((p) => p.round < row.shard.round &&
      (p.type === 'block' || (isBugFix() && roundRecord(row, p)?.state === 'REJECTED')))
    if (!prev) continue
    const top = row.y - (100 * (small ? 53 : 59)) / size
    const dx = Math.min(8, 36 / count)
    if (!small) loops += `<path class="loop" d="M${row.x - dx} ${row.y} V${top} H${row.x + dx} V${row.y}"/>`
    history += button(
      'pick-' + prev.key,
      (small ? 'R' : 'Round ') + prev.round + ' rejected',
      'reject',
      'map-back',
      `style="left:${row.x}%;top:${top}%" aria-pressed="${prev === part}"`,
    )
  }
  function node(l) {
    const [status, cls, glyph] = l.status
    const p = l.last
    const active = p?.type === 'live'
    const stage = active ? task.stages.find((s) => s.name === p.stage) : l.stage
    const role = active ? p.role : l.role
    const sub = p?.round ? `${small ? 'R' : 'Round '}${p.round} · ${status}` : status
    const progress = active && p.reviewRole
      ? `R${p.round} · <span class="review-stage">${status} · </span>${p.reviewRole}`
      : sub
    const style = `style="--x:${l.x}%;--y:${l.y}%;width:${small ? 93 / wide : Math.min(19.6, 77 / count)}%" title="${l.stageName} · ${esc(role)} · ${sub}"`
    const classes = `vertex ${cls} ${l.shard ? 'shard' : ''}`
    const content = `<span><b>${l.stageLabel}</b>${agent(stage, role, true)}
      <small>${icon(glyph)}<span>${progress}</span></small></span>`
    return p
      ? button('pick-' + l.primary.key, content, '', classes, `${style} aria-pressed="${focus === l}"`)
      : `<div class="${classes}" ${style}>${content}</div>`
  }
  const live = [...new Set(lanes.filter((l) => l.last?.type === 'live').map((l) => l.status[0]))]
  const parallel = rows.filter((l) => l.last?.type === 'live').length > 1
  const title = running(task)
    ? parallel
      ? 'Parallel execution'
      : esc(live.join(' · ') || task.currentStage || 'Preparing')
    : state(task)[0]
  return `<section class="panel flow-panel" aria-label="Workflow dependency graph">
    <div class="canvas">
      <div class="maphead"><div class="row"><strong>${title}</strong><span>${rows.length ? ready + ' of ' + rows.length + (rows.length === 1 ? ' shard' : ' shards') + ' passed' : 'Waiting for shards'}</span></div>
        <div class="group">${badge('Complete', 'good', 'ok')}${lanes.some((l) => l.status[1] === 'bad') ? badge('Failed', 'bad', 'reject') : ''}${live.map((s) => badge(s, s === 'Rework' ? 'heat' : 'active', s === 'Review' ? 'shield' : s === 'Rework' ? 'redo' : 'play')).join('')}</div>
      </div>
      <div class="canvas-scroll"><div class="flow" style="height:${size}px;min-width:${small ? (wide > 3 ? wide * 116 : 0) : count * 170}px">
        <svg class="wires" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">${links}${loops}</svg>
        ${lanes.map(node).join('')}${history}
      </div></div>
    </div>
    <div id="inspector" class="inspector" aria-live="polite">${inspect()}</div>
  </section>`
}

function roundButtons(l, p) {
  const rounds = [...new Set(l.pieces.map((q) => q.round).filter(Boolean))]
  if (rounds.length < 2) return ''
  return `<div class="row rounds" role="group" aria-label="Select a round">${rounds
    .map((n) => {
      const last =
        l.pieces.findLast((q) => q.round === n && q.type === 'block') || l.pieces.findLast((q) => q.round === n)
      const color = { live: 'active', ok: 'good', block: 'bad', stopped: 'muted' }[last.type]
      const sameRole = l.pieces.find((q) => q.round === n && q.stage === p.stage && q.role === p.role)
      return button(
        'pick-' + (sameRole || last).key,
        `<span class="${color}">${icon(glyphFor(last))}</span>Round ${n}`,
        '',
        'round-btn ' + color,
        `aria-pressed="${p.round === n}"`,
      )
    })
    .join('')}</div>`
}
function roundStatus(l, p) {
  const r = roundRecord(l, p)
  const text = r ? (r.state === 'PASSED' ? 'Passed' : 'Rejected') : l.status[0]
  return badge(
    'Round ' + p.round + ' · ' + text,
    ...(r ? (r.state === 'PASSED' ? ['good', 'ok'] : ['bad', 'reject']) : l.status.slice(1)),
  )
}
function turnButtons(l, p) {
  const turns = l.pieces.filter((a) => a.round === p.round)
  if (turns.length < 2) return ''
  return `<div class="group turns" role="group" aria-label="Select an activity">${turns
    .map((a) =>
      button(
        'pick-' + a.key,
        a.kind === 'verify' ? 'Verify' : title(a.kind) + ' · ' + esc(a.role),
        glyphFor(a),
        a.type,
        `aria-pressed="${a === p}"`,
      ),
    )
    .join('')}</div>`
}
function runtimeCommand(args) {
  if (!args?.length) return ''
  const quote = (arg) => /^[\w@%+=:,./-]+$/.test(arg) ? arg : "'" + arg.replaceAll("'", "'\\''") + "'"
  const command = args.map((arg) => `<span>${esc(quote(arg))}</span>`).join(' ')
  return `<div class="runtime-command" aria-label="Runtime command">${icon('terminal')}<code>${command}</code></div>`
}
function liveOutput(p) {
  let html = p.liveOutput ? `<pre class="mono"><span>${esc(p.liveOutput)}</span></pre>` : ''
  if (p.earlierCommandsOmitted) html += '<small>Earlier commands omitted</small>'
  for (const { command, output, passed } of p.liveCommands || []) {
    const status = passed == null
      ? badge('Running', 'active', 'play')
      : passed ? badge('Ran', 'good', 'check') : badge('Failed', 'bad', 'reject')
    html += `<div class="tool-call"><div>${status}<code>${esc(command)}</code></div>
      ${output ? `<pre class="mono"><span>${esc(output)}</span></pre>` : ''}</div>`
  }
  return `<div class="live-output" role="log" aria-label="Live output" id="live-${esc(task.runId)}-${p.key}">
    ${runtimeCommand(p.command)}${html || '<p>Waiting for response…</p>'}</div>`
}
function responseDetails(p, verdict) {
  const response = p.response || {}
  let html = ''
  for (const field of ['citations', 'constraints', 'contracts', 'assumptions']) {
    const items = response[field]
    if (items?.length)
      html += `<h3>${title(field)}</h3><ul>${items.map((text) => `<li>${output(text)}</li>`).join('')}</ul>`
  }
  if (response.selfVerified != null)
    html += `<h3>Self-verified</h3><p>${response.selfVerified ? 'Yes' : 'No'}</p>`
  if (verdict) html += `<h3>Review decision</h3><p>${p.passed ? 'Approved' : 'Changes requested'}</p>`
  for (const f of verdict?.findings || []) {
    html += `<div class="row finding${f.severity === 'P3' ? ' advisory' : ''}"><span class="severity">${esc(f.severity)}</span><strong>${output(f.title, true)}</strong>
      <code class="file">${esc(f.file)}${f.line ? ':' + f.line : ''}</code></div>${output(f.detail)}`
  }
  if (!html) return ''
  return `<details id="response-${esc(task.runId)}-${p.key}"><summary>Response details</summary>${html}</details>`
}
function fixHistory(selectedPart) {
  const lane = lanes.find((l) => l.shard)
  const checks = lanes.find((l) => l.stage.kind === 'verify')?.pieces || []
  const rounds = [...new Set([...lane.shard.rounds, ...lane.pieces].map((a) => a.round))].sort((a, b) => a - b)
  const route = tab === 0 ? button('tab1', 'Show in timeline', 'timeline', 'link') :
    button('tab0', 'Show in graph', 'tree', 'link')

  function activity(label, part, summary, fallback) {
    const type = part?.type || fallback
    const status = {
      ok: [label === 'Implement' ? 'Completed' : 'Passed', 'good', 'check'],
      block: ['Failed', 'bad', 'reject'],
      live: ['Running', 'active', 'play'],
      stopped: ['Stopped', 'muted', 'stop'],
      waiting: ['Waiting', 'muted', 'clock'],
      skipped: ['Not run', 'muted', 'clock'],
      unknown: ['Not recorded', 'muted', 'clock'],
    }[type]
    const heading = `<strong>${label}</strong>${badge(...status)}`
    const time = part ? interval(part) : ''
    const control = time ? button('pick-' + part.key, heading, '', 'activity-btn',
      `aria-pressed="${selectedPart === part}" title="${label} · Round ${part.round} · ${time}"`) : heading
    const text = part?.response?.summary || summary
    let body = ''
    if (type === 'live' && part.command) body = liveOutput(part)
    else if (text) body = output(text) + (part ? responseDetails(part) : '')
    return `<div class="round-activity context-text"><div class="group">${control}
      ${selectedPart === part && time ? `<time class="sub">${time}</time>` : ''}</div>${body}</div>`
  }

  function entry(n) {
    const record = lane.shard.rounds.find((r) => r.round === n)
    const impl = lane.pieces.find((a) => a.round === n && !a.historical)
    const check = checks.find((a) => a.round === n && a.shard)
    const combined = checks.find((a) => a.round === n && !a.shard)
    const latest = n === rounds.at(-1)
    const active = latest && running(task) && !record
    const finalCheck = latest && (combined || (!checks.length && record)) && task.integratedVerify
    let result = active ? ['Running', 'active', 'play'] : lane.status
    if (record) result = record.state === 'PASSED' ? ['Passed', 'good', 'ok'] : ['Rejected', 'bad', 'reject']
    if (record?.state === 'FAST_FAIL' || finalCheck?.passed === false) result = ['Failed', 'bad', 'reject']
    const verify = record?.verifySummary
    const failed = verify?.startsWith('FAILED')
    const fallback = verify ? (failed ? 'block' : 'ok') : active ? 'waiting' : 'skipped'
    const reasons = record?.blockingFindings || combined?.response?.failures || check?.response?.failures ||
      (finalCheck?.passed === false ? [finalCheck.summary] : latest && lane.failure ? [lane.failure] : [])
    const next = rounds.includes(n + 1)
    const feedback = next ? 'Feedback to Implement · Round ' + (n + 1) : 'Failure details'
    return `<section class="round-entry" aria-label="Round ${n}" ${selectedPart?.round === n ? 'aria-current="step"' : ''}>
      <div class="round-label"><h3>Round ${n}</h3>${badge(...result)}</div>
      ${activity('Implement', impl, record?.implementSummary, record?.implementSummary ? 'ok' : 'unknown')}
      <div class="round-checks">
        ${activity('Verify', check, failed ? '' : verify, fallback)}
        ${combined || finalCheck ? activity('Integration', combined, finalCheck?.passed && finalCheck.summary, finalCheck?.passed ? 'ok' : 'block') : ''}
      </div>
      ${reasons.length ? `<div class="round-feedback"><strong>${icon(next ? 'redo' : 'reject')}${feedback}</strong>
        ${reasons.map((s) => `<pre>${esc(s)}</pre>`).join('')}</div>` : ''}
    </section>`
  }

  return `<div class="between"><div class="group"><h2>Round history</h2>
    <span class="sub role">${esc(lane.role)} ${agent(lane.stage, lane.role)}</span></div>
    <div class="route">${route}${task.candidateSha ? button('tab3', 'View changes', 'code', 'btn step') : ''}</div>
    </div>${rounds.map(entry).join('')}`
}
function inspect() {
  const [l, p] = current()
  if (!p) return '<p>No activities recorded yet.</p>'
  if (isBugFix() && (l.shard || l.stage.kind === 'verify')) return fixHistory(p)
  const r = roundRecord(l, p)
  const stage = task.stages.find((s) => s.name === p.stage)
  const role = p.role
  let note, verdict, blocker, issue
  if (stage.kind === 'verify') {
    note = l.shard ? r?.verifySummary : task.integratedVerify?.summary
    if (p.type === 'block') blocker = r?.blockingFindings?.[0]
  } else if (stage.kind === 'review') {
    verdict = reviews(l, p).find((v) => v.role === role)?.verdict
    note = verdict?.verificationNote
  } else if (stage.kind === 'implement') note = r?.implementSummary
  else note = stage.roles.find((a) => a.name === role)?.note

  let prior = ''
  if (tab === 0 && l.shard && stage.kind === 'implement') {
    const rejected = r?.blockingFindings?.length ? r : l.shard.rounds.find((a) => a.round === p.round - 1)
    blocker = rejected?.blockingFindings?.[0]
    if (blocker) {
      issue = reviews(l, rejected).flatMap((v) => v.verdict.findings).find((f) => f.severity !== 'P3')
      if (rejected !== r) prior = '<span class="muted">Previous blocker</span>'
    }
  }
  const failure = p === l.last && l.failure
  const summary = p.response?.summary || note
  let content = ''
  if (p.type === 'live' && p.command) content = liveOutput(p)
  else if (summary) content = `<div aria-label="Final Answer">${output(summary)}</div>`
  if (p.type !== 'live') content += responseDetails(p, verdict)
  if (failure) content += `<p>${esc(failure)}</p>`
  else if (issue)
    content += `<div class="row finding">${prior}<span class="severity">${issue.severity}</span><strong>${output(issue.title, true)}</strong>
    <code class="file">${icon('file')}${esc(issue.file)}${issue.line ? ':' + issue.line : ''}</code></div>`
  else if (blocker) content += prior + output(blocker)
  const jump =
    tab === 0
      ? button('tab1', 'Show in timeline', 'timeline', 'link')
      : button('tab0', 'Show in graph', 'tree', 'link')
  const open = p.round
    ? button('tab2', 'Open review' + icon('arrow'), '', 'btn step')
    : pending(task)
      ? button('tab3', 'View changes', 'code', 'btn step')
      : stage.kind === 'verify' && task.delivery === 'landed' && task.candidateSha
        ? button('tab3', 'View merged changes', 'code', 'btn step')
        : ''
  return `<div class="between"><div class="group"><h2>${l.name}</h2>
    ${(tab === 0 || failure) && p.round ? roundStatus(l, p) : badge(esc(p.label || p.short), p.type === 'block' ? 'bad' : p.type === 'ok' ? 'good' : 'active', glyphFor(p))}
    <span class="sub role">${esc(role)} ${agent(stage, role)}</span><time class="sub">${p.historical ? '' : interval(p)}</time>
    </div>${roundButtons(l, p)}</div>
    ${turnButtons(l, p)}
    <div class="evidence"><div class="context-text">${content || esc(p.label || p.short)}</div><div class="route">${jump}${open}</div></div>`
}
function empty(heading, msg) {
  return `<div class="empty"><h2>${esc(heading)}</h2><p>${esc(msg)}</p>${tab ? button('tab0', 'Back to graph', 'tree') : ''}</div>`
}

function reviewFile(file, findings) {
  const lines = new Map()
  let standalone = ''
  for (const { issue, excerpt, author } of findings) {
    const { line, severity } = issue
    const inline = excerpt?.some(([n]) => n === line)
    const blocking = severity !== 'P3'
    const comment = `<article class="comment${blocking ? ' blocking' : ''}">
      ${icon('comment')}<div class="group">${author}<small>${line ? 'Line ' + esc(line) : 'File comment'}</small>
        <small class="mini"><span class="severity">${esc(severity)}</span>${blocking ? 'Blocking' : 'Advisory'}</small></div>
      <h4 class="thread-head">${output(issue.title, true)}</h4>
      ${output(issue.detail)}</article>`
    if (!inline) {
      standalone += comment
      continue
    }
    for (const [n, text] of excerpt) {
      if (!lines.has(n)) lines.set(n, { text, comments: '' })
    }
    lines.get(line).comments += comment
  }
  let code = ''
  let previous
  for (const [n, { text, comments }] of [...lines].sort(([a], [b]) => a - b)) {
    if (previous && n > previous + 1) code += '<div class="code-gap">…</div>'
    code += `<div class="code-line${comments ? ' marked' : ''}"><code>${n}</code><code>${esc(text)}</code></div>`
    if (comments) code += `<div class="thread" role="group" aria-label="Comments on line ${n}">${comments}</div>`
    previous = n
  }
  return `<section class="review-file"><h3 class="row">${icon('file')}<code>${esc(file)}</code></h3>
    ${code ? `<div class="codebox">${code}</div>` : ''}${standalone}</section>`
}

function review() {
  let [l, p] = current()
  const shards = lanes.filter((r) => r.shard && r.last)
  if (!shards.length) return empty('No reviews yet', 'Select a shard once implementation begins.')
  if (isBugFix())
    return `<section class="panel"><div id="inspector" class="inspector" aria-live="polite">${fixHistory(p)}</div></section>`
  if (!l?.shard) {
    l = shards[0]
    p = l.last
    selected = p.key
  }
  const nav = `<div class="segment-switch" role="group" aria-label="Choose a shard to review">${shards
    .map((r) =>
      button(
        'pick-' + r.last.key,
        `<b>${r.name}</b>${badge(...r.status)}`,
        '',
        'shard-link',
        `aria-pressed="${l === r}"`,
      ),
    )
    .join('')}</div>`
  const r = roundRecord(l, p)
  const items = reviews(l, p)
  const checks = r?.verifySummary
  const files = new Map()
  const notes = []
  for (const { role, verdict, excerpts } of items) {
    const reviewer = task.stages.find((s) => s.kind === 'review' && s.roles.some((r) => r.name === role))
    const author = `<span class="role"><b>${esc(role)}</b> ${agent(reviewer, role)}</span>`
    verdict.findings.forEach((issue, i) => {
      if (!files.has(issue.file)) files.set(issue.file, [])
      files.get(issue.file).push({ issue, excerpt: excerpts?.[i], author })
    })
    const approved = verdict.approved && !verdict.findings.some((f) => f.severity !== 'P3')
    notes.push(`<div class="review-note"><div class="group">${author}
      ${approved ? badge('Approved', 'good', 'ok') : badge('Changes requested', 'bad', 'reject')}</div>
      ${output(verdict.verificationNote)}</div>`)
  }
  const feedback = [...(r?.blockingFindings || []), ...(r?.advisoryFindings || [])]
  if (!notes.length) {
    const message =
      (p.round === l.last.round && l.failure) ||
      feedback.join('\n') ||
      (r
        ? 'No reviewer findings recorded.'
        : running(task)
          ? 'Waiting for checks and review.'
          : 'This round did not finish.')
    notes.push(`<div class="review-note">${output(message)}</div>`)
  }
  const other = items.length ? feedback.filter((f) => !items.some((v) => f.includes('][' + v.role + ']'))) : []
  return `<section class="panel" aria-label="Inline code review">${nav}
    <div id="inspector" aria-live="polite">
      <div class="between proof-header"><div class="group"><h2>${l.name}</h2>${roundStatus(l, p)}
        ${p.round !== l.last.round ? '<small>Past round</small>' : ''}</div>${roundButtons(l, p)}</div>
      ${l.stage.kind === 'review' ? '' : `<div class="review-info">
        <div class="group"><span class="role">${icon('code')} Implementation · ${esc(l.role)} ${agent(l.stage, l.role)}</span>
          ${checks ? `<div class="mini">${icon('flask')} ${output(checks)}</div>` : ''}</div>
        ${!files.size && r?.implementSummary ? output(r.implementSummary) : ''}
      </div>`}
      ${[...files].map(([file, findings]) => reviewFile(file, findings)).join('')}
      ${notes.join('')}${other.map((s) => `<div class="note">${output(s)}</div>`).join('')}
      <div class="review-end"><div class="group">${button('tab0', 'Back to graph', 'tree', 'link') + button('tab1', 'Show in timeline', 'timeline', 'link')}</div>
        <div class="group">${output(task.integratedVerify?.summary || state(task)[0])}${task.candidateSha ? button('tab3', 'View changes', 'code', 'btn step') : ''}</div></div>
    </div></section>`
}

function changes() {
  if (!task.candidateSha) {
    const message = {
      applied: 'The CLI applied a patch to your checkout.',
      no_changes: 'The task made no code changes.',
      landed: 'The CLI merged the commits locally.',
    }
    return empty(
      'No candidate to review',
      message[task.delivery] ||
        (running(task)
          ? 'Changes will appear after the configured checks pass.'
          : 'This task has no retained commits.'),
    )
  }
  if (diffError) return `<div class="empty"><p>${esc(diffError)}</p>${button('tab3', 'Retry', 'redo')}</div>`
  if (!diff) return empty('Loading changes', 'Comparing the base and candidate commits.')
  const merged = task.delivery === 'landed'
  const branch = diff.destination
  let picker = '', action = '', note = ''
  if (task.delivery === 'rebasing' || diff.rebasing) {
    note = '<div class="note" role="status">Replaying the reviewed commits and running integration checks in an isolated worktree…</div>'
  } else if (pending(task)) {
    picker = `<label class="merge-target" for="merge-branch">Target branch
      <select id="merge-branch">
        ${branch ? '' : '<option selected disabled>Choose a local branch</option>'}
        ${diff.branches.map((b) =>
          `<option value="${esc(b.name)}"${b === branch ? ' selected' : ''}${b.busy ? ' disabled' : ''}>${esc(b.name)}${b.busy ? ' (in another worktree)' : b.current ? ' (current)' : ''}</option>`,
        ).join('')}
      </select></label>`
    if (!branch || branch.busy) {
      action = button('tab3', 'Recheck', 'redo')
      note = '<div class="note">Choose an available local branch to merge into.</div>'
    } else if (branch.headSha !== diff.baseSha) {
      action = button('rebase', 'Rebase &amp; Verify', 'redo', 'btn primary')
      note = `<div class="note">${esc(branch.name)} is at <code>${branch.headSha.slice(0, 10)}</code>. Replay these changes there and run only verification before merging.</div>`
    } else if (branch.current && !diff.clean) {
      action = button('tab3', 'Recheck', 'redo')
      note = '<div class="note bad">Commit or stash local changes before merging into the current branch.</div>'
    } else {
      action = button('merge', 'Merge into ' + esc(branch.name), 'branch', 'btn primary')
    }
    if (diff.rebaseError)
      note = `<div class="note bad" role="alert"><p>${esc(diff.rebaseError)}</p>${button('tab3', 'Recheck', 'redo', 'link')}</div>`
  }
  const checks = task.trace.rebase
    ? 'Rebased and verified'
    : task.integratedVerify ? 'Integration checks passed' : 'Workflow passed'
  return `<section class="panel">
    <div class="between sectionHd"><div><h2>${merged ? 'Merged into local ' + esc(diff.branch) : 'Candidate ready for review'}</h2>
      <p class="group"><code title="${diff.baseSha} → ${diff.candidateSha}">${diff.baseSha.slice(0, 10)} → ${diff.candidateSha.slice(0, 10)}</code>
      ${badge(checks, 'good', 'ok')}</p>
      ${task.trace.rebase ? `<small>${esc(task.trace.rebase.summary)}</small>` : ''}</div>
      ${picker ? `<div class="group merge-controls">${picker}${action}</div>` : ''}
    </div>${note}<div class="patch">${diff.html}</div></section>`
}
async function loadDiff() {
  const runId = task.runId
  const previous = diff?.candidateSha === task.candidateSha ? diff?.destination?.name : null
  diff = null
  diffError = ''
  render()
  if (!task.candidateSha) return
  try {
    const data = await api('runs/' + runId + '/changes')
    if (task.runId !== runId || tab !== 3) return
    const html = Diff2Html.html(data.patch, {
      drawFileList: false,
      outputFormat: 'line-by-line',
      matching: 'lines',
      diffStyle: 'word',
      matchingMaxComparisons: 2500,
      maxLineLengthHighlight: 2000,
      colorScheme: 'light',
    })
    diff = {
      ...data,
      destination: data.branches.find((b) => b.name === (previous || data.branch)),
      html: DOMPurify.sanitize(html, {
        FORBID_TAGS: ['style', 'img', 'a', 'input', 'form'],
        FORBID_ATTR: ['style'],
      }),
    }
  } catch (e) {
    if (task.runId === runId) diffError = e.message
  }
  render()
}

const dialog = $('#modal')
let launchKey, target
function popup(title, html, confirm = '', action = '', danger = false) {
  dialog.innerHTML = `<div class="between sectionHd"><h2 id="dialogTitle">${title}</h2>${button('close', icon('x'), '', 'close', 'aria-label="Close"')}</div>
    ${html}<p role="alert" hidden></p>${action ? `<footer>${button('close', 'Cancel')}${button(action, confirm, '', 'btn ' + (danger ? 'danger' : 'primary'))}</footer>` : ''}`
  dialog.showModal()
}
async function newTask(retry) {
  const ws = await api('workspace')
  updateWorkspace(ws)
  if (ws.errors.length) {
    popup(
      'Workflow setup',
      `<div class="content"><p>${esc(ws.errors.join('\n'))}</p><p>Check your branch and configuration. To create workflows.yaml, run <code>spectl workflow init</code> in the repository root, then review and commit <code>workflows.yaml</code> and <code>.agents/skills/spectl-*</code>.</p></div>`,
      'Recheck',
      'new',
    )
    return
  }
  target = { branch: ws.branch, baseSha: ws.baseSha, workflowDigest: ws.workflowDigest }
  popup(
    'New task',
    `<div class="content">
    <label for="goal">Task goal</label>
    <textarea id="goal" autofocus placeholder="For example, add pagination to the order list">${retry ? esc(task.goal) : ''}</textarea>
    <label for="workflow">Workflow</label>
    <select id="workflow">${ws.workflows.map((w) => `<option ${(retry ? task.workflowType === w.name : w.isDefault) ? 'selected' : ''}>${esc(w.name)}</option>`).join('')}</select>
    <div id="plan"></div>
    <p>This task starts from the selected commit and excludes uncommitted edits. Changes stay local until you approve the merge.</p>
  </div>`,
    'Start task',
    'launch',
  )
  function preview() {
    const flow = ws.workflows.find((w) => w.name === $('#workflow').value)
    const stageSummary = (s) =>
      s.roles?.length
        ? s.roles
            .map((r) => `<span class="role">${esc(r.name)} ${runtimeLabel(r.runtime, r.model)}</span>`)
            .join('')
        : esc([...(s.checks || []), s.profile].filter(Boolean).join(', ') || 'No checks')
    $('#plan').innerHTML = `<dl><dt>Target</dt><dd><code>${esc(ws.branch)} · ${ws.baseSha.slice(0, 9)}</code></dd>
      ${flow.stages.map((s) => `<dt>${esc(title(s.name))}</dt><dd>${stageSummary(s)}</dd>`).join('')}</dl>`
    validate()
  }
  function validate() {
    launchKey = crypto.randomUUID()
    $('[data-action=launch]').disabled = !$('#goal').value.trim()
  }
  $('#workflow').onchange = preview
  $('#goal').oninput = validate
  preview()
}
function updateWorkspace(ws) {
  workspace = ws
  const branch = ws.branch || 'No branch'
  $('#repo').title = ws.name + ' / ' + branch
  $('#repo').innerHTML =
    icon('repo') +
    '<b>' +
    esc(ws.name) +
    '</b><span class="slash">/</span>' +
    icon('branch') +
    '<span class="mono">' +
    esc(branch) +
    '</span>'
}
function showError(e) {
  const alert = dialog.open ? $('#modal [role=alert]') : $('#error')
  alert.textContent = e.message
  alert.hidden = false
}
function taskRow(t, compact) {
  const goal = esc(t.goal)
  const details = `${esc(source(t))} · ${esc(t.workflowType)} · ${dateTime(new Date(t.startedAt))}`
  const [label, color] = state(t)
  const result = t.state === 'CANCELLED' ? 'canceled' : { good: 'ok', bad: 'reject', active: 'spinner' }[color]
  const status = result ? badge(compact ? '' : label, color, result) : `<span class="status ${color}">${label}</span>`
  const current = `aria-current="${task?.runId === t.runId}"`
  return button(
    'task-' + esc(t.runId),
    compact ? `${status}<b>${goal}</b>` : `<span><b>${goal}</b><small>${details}</small></span>${status}`,
    '',
    'taskRow',
    compact ? `${current} aria-label="${goal} · ${label}" title="${goal}&#10;${label} · ${details}"` : current,
  )
}
function taskRows(list, compact = false) {
  return list.map((t) => taskRow(t, compact)).join('') || '<div class="empty">No tasks yet.</div>'
}
const day = new Intl.DateTimeFormat('en', { dateStyle: 'medium' })
function renderSidebar() {
  const sidebar = $('#tasks')
  const scroll = sidebar.scrollTop
  const focus = sidebar.contains(document.activeElement) && document.activeElement.dataset.action
  const folded = new Set(Array.from(sidebar.querySelectorAll('details:not([open]) summary'), (s) => s.dataset.action))
  const now = new Date()
  const today = day.format(now)
  const yesterday = day.format(now.setDate(now.getDate() - 1))
  const groups = Map.groupBy(tasks, (t) => day.format(new Date(t.startedAt)))
  let html = ''
  for (const [date, list] of groups) {
    const heading = date === today ? 'Today' : date === yesterday ? 'Yesterday' : date
    html += `<details ${folded.has(date) ? '' : 'open'}>
      <summary data-action="${date}">${heading}${icon('chevron')}</summary>${taskRows(list, true)}</details>`
  }
  $('#activeCount').textContent = tasks.filter(running).length + ' active'
  sidebar.innerHTML = html || taskRows([])
  sidebar.scrollTop = scroll
  if (focus) sidebar.querySelector(`[data-action="${CSS.escape(focus)}"]`)?.focus({ preventScroll: true })
}
function setTask(data) {
  const start = new Date(data.status.startedAt)
  task = {
    ...data,
    ...data.status,
    diagnostics: runDiagnostics(data.status),
    start,
    at: Math.max(data.status.elapsedMs, running(data) ? Date.now() - start : 0) / 1000,
  }
  renderSidebar()
}
async function selectTask(id) {
  const currentEpoch = ++epoch
  const data = await api('runs/' + id)
  if (epoch !== currentEpoch) return
  dialog.close()
  tab = 0
  selected = ''
  diff = null
  setTask(data)
  sessionStorage.setItem('spectl-run', id)
  render()
}
async function refresh() {
  const currentEpoch = epoch
  const list = await api('runs')
  if (currentEpoch !== epoch) return
  tasks = list
  renderSidebar()
  if (!task) {
    if (dialog.open) return
    const active =
      tasks.find((r) => r.runId === sessionStorage.getItem('spectl-run')) ||
      tasks.find(running) ||
      tasks.find(pending) ||
      tasks[0]
    if (active) await selectTask(active.runId)
    else
      $('#main').innerHTML =
        `<section class="empty"><h1>${workspace.errors.length ? 'Set up workflows' : 'Start your first task'}</h1>
      <p>${workspace.errors.length ? esc(workspace.errors.join(' ')) : 'Choose a workflow to follow its agents, review their findings and merge changes locally.'}</p>
      ${workspace.errors.length ? '<p>Run <code>spectl workflow init</code> in your repository, then review and commit <code>workflows.yaml</code> and <code>.agents/skills/spectl-*</code>.</p>' : ''}
      ${button('new', workspace.errors.length ? 'Check setup' : 'New task', 'plus', 'btn primary')}</section>`
    return
  }
  const row = list.find((r) => r.runId === task.runId)
  // Live output is transient and does not advance the stored task revision.
  const live = running(task) && tab < 2 && task.trace.activities.some((a) => a.command && a.endMs == null)
  if (live || !row || row.revision > task.revision) {
    const data = await api('runs/' + task.runId)
    if (currentEpoch !== epoch || data.revision < task.revision) return
    const oldCandidate = task.candidateSha
    setTask(data)
    if (tab === 3 && (task.candidateSha !== oldCandidate || (diff && task.branch !== diff.branch))) return loadDiff()
    render()
  } else if (running(task) && tab !== 2) {
    task.at = Math.max(task.at, (Date.now() - task.start) / 1000)
    render()
  }
}
async function poll() {
  try {
    if (!workspace || (!task && !dialog.open)) updateWorkspace(await api('workspace'))
    await refresh()
    $('#error').hidden = true
  } catch (e) {
    showError(e)
  }
  setTimeout(poll, running(task || {}) ? 1000 : 3000)
}
async function act(action) {
  if (action === 'history') {
    popup('All tasks', taskRows(await api('runs')))
  } else if (action === 'new' || action === 'retry') await newTask(action === 'retry')
  else if (action === 'close') dialog.close()
  else if (action.startsWith('task-')) await selectTask(action.slice(5))
  else if (action === 'launch') {
    const { runId } = await api(
      'runs',
      { ...target, workflow: $('#workflow').value, goal: $('#goal').value.trim() },
      launchKey,
    )
    await selectTask(runId)
  } else if (action.startsWith('tab')) {
    tab = Number(action.slice(3))
    if (tab === 3) await loadDiff()
    else render()
  } else if (action.startsWith('pick-')) {
    selected = action.slice(5)
    render()
  } else if (action === 'stop') {
    popup(
      'Stop this task?',
      '<div class="content"><p>Running agents will stop. Temporary worktrees will be removed. Completed reviews will remain available.</p></div>',
      'Stop task',
      'cancel',
      true,
    )
  } else if (action === 'cancel') {
    await api('runs/' + task.runId + '/cancellations', {})
    dialog.close()
    await refresh()
  } else if (action === 'rebase') {
    const selection = diff
    const { branch, baseSha, candidateSha, destination } = selection
    selection.rebasing = true
    render()
    try {
      await api('runs/' + task.runId + '/rebases', {
        branch, baseSha, candidateSha, targetBranch: destination.name, headSha: destination.headSha,
      })
    } catch (e) {
      selection.rebaseError = e.message
    } finally {
      selection.rebasing = false
    }
    await refresh()
    if (diff === selection && tab === 3) render()
  } else if (action === 'merge') {
    const { branch, baseSha, candidateSha, destination } = diff
    target = { branch, baseSha, candidateSha, targetBranch: destination.name, targetCurrent: destination.current }
    popup(
      'Merge into ' + esc(target.targetBranch) + '?',
      `<div class="content"><p>Fast-forward this local branch to the reviewed commit. ${target.targetCurrent ? 'Your working tree will update.' : 'Your current checkout will stay unchanged.'} Nothing will be pushed.</p>
      <dl><dt>Base</dt><dd><code>${target.baseSha}</code></dd><dt>Candidate</dt><dd><code>${target.candidateSha}</code></dd></dl></div>`,
      'Confirm merge',
      'land',
    )
  } else if (action === 'land') {
    await api('runs/' + task.runId + '/landings', target)
    dialog.close()
    await refresh()
    updateWorkspace(await api('workspace'))
  }
}
document.addEventListener('change', (event) => {
  if (event.target.id !== 'merge-branch') return
  diff.destination = diff.branches.find((b) => b.name === event.target.value)
  diff.rebaseError = ''
  render()
  $('#merge-branch')?.focus({ preventScroll: true })
})
document.addEventListener('click', async (event) => {
  const control = event.target.closest('button[data-action]')
  if (!control || control.disabled) return
  if (!control.closest('#tasks')) control.disabled = true
  try {
    await act(control.dataset.action)
  } catch (e) {
    showError(e)
  } finally {
    control.disabled = false
  }
})
window.addEventListener('resize', () => {
  if (task && tab < 2) render()
})
$('.brand button').innerHTML = icon('plus')
$('#tools').innerHTML =
  button('history', 'All tasks', 'list', 'quiet') + button('new', 'New task', 'plus', 'btn primary')
poll()
