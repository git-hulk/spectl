import { $, agent, badge, button, clock, dateTime, empty, esc, glyphFor, icon } from './ui.js'
import { changesRequested, current, isBugFix, roundRecord, running, state } from './lanes.js'

const instant = (task, seconds) => new Date(task.start.getTime() + Math.round(seconds * 1000))
function timestamp(task, seconds) {
  const date = instant(task, seconds)
  const value = date.toDateString() === task.start.toDateString() ? clock(date) : dateTime(date)
  return value + (task.at < 60 ? '.' + Math.floor(date.getMilliseconds() / 100) : '')
}
export const interval = (task, p) => timestamp(task, p.start) + ' – ' + timestamp(task, p.end)

export function timeline(task, lanes, selected, inspect) {
  const [focus, part] = current(lanes, selected)
  const atPercent = (t) => (100 * t) / (task.at || 1) + '%'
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
  let ticks = ''
  for (let s = 0; s < task.at * (1 - tickWidth / width); s += step) {
    ticks += `<time style="left:${atPercent(s)}">${clock(instant(task, s))}</time>`
  }
  function bar(p, tracks) {
    const label = p.label + ' · ' + esc(p.role) + ' · ' + interval(task, p)
    return `<div class="piece" style="top:${((p.track + 0.5) * 100) / tracks}%;left:${atPercent(p.start)};width:${atPercent(p.end - p.start)}">
      <button type="button" data-action="pick-${p.key}" class="bar ${p.type}" aria-label="${label}" title="${label}" aria-pressed="${p.key === selected}">
        ${icon(glyphFor(p))}<span class="long">${p.label}</span><span class="brief">${p.short}</span>
      </button></div>`
  }
  function lane(l) {
    const tracks = []
    for (const p of l.pieces) {
      const track = tracks.findIndex((t) => t <= p.start)
      p.track = track === -1 ? tracks.length : track
      tracks[p.track] = p.end
    }
    const detail = l.stage.kind === 'review' && !l.group ? esc(task.branch) : agent(task, l.stage, l.role, true) || esc(l.role)
    const name = `<span class="name"><span><b>${l.stageLabel}</b><small>${detail}</small></span></span>${badge(...l.status)}`
    const label = l.last
      ? button('pick-' + l.last.key, name, '', 'identity')
      : `<div class="identity">${name}</div>`
    const note = task.state === 'CANCELLED' ? 'Task canceled' : running(task) ? l.waiting : 'Not started'
    return `<div style="min-height:${Math.max(1, tracks.length) * 36 + 12}px" class="lane ${l === focus ? 'selected' : ''}">
      ${label}<div class="track">${l.last ? l.pieces.map((p) => bar(p, tracks.length)).join('') : `<span class="waiting">${note}</span>`}</div></div>`
  }
  return `<section class="panel" aria-label="Execution timeline">
    <div id="timeline">
      <div class="lane ruler">
        <div class="identity"><span>Stage</span><span>Status</span></div>
        <div class="track">${ticks}<time class="now">${clock(instant(task, task.at))}</time></div>
      </div>
      ${lanes.map(lane).join('')}
    </div>
    <div id="inspector" data-key="${task.runId} ${part?.key}" class="inspector" aria-live="polite">${inspect()}</div>
  </section>`
}

export function graph(task, lanes, selected, inspect) {
  const [focus, part] = current(lanes, selected)
  if (!lanes.length)
    return empty('No execution graph', running(task) ? 'Preparing the workflow.' : 'No stages were started.', false)
  const small = $('#main').getBoundingClientRect().width <= 730
  const rows = lanes.filter((l) => l.shard)
  const ready = task.shards.filter((s) => s.state === 'PASSED').length
  const count = Math.max(...lanes.map((l) => l.column)) + 1
  const columns = Array.from({ length: count }, (_, i) => lanes.filter((l) => l.column === i))
  const wide = Math.max(3, ...columns.map((c) => c.length))
  // Reserve a quarter of a column beyond each endpoint.
  const span = count + 1.5
  const size = small ? Math.max(396, 117 * span) : 130 * wide
  const point = (column, cross = 51) => {
    const pos = ((column + 0.25) * 100) / span
    return small ? { x: cross, y: pos } : { x: pos, y: cross }
  }
  const start = point(0)
  const end = point(count + 1)
  for (const [i, column] of columns.entries()) {
    column.forEach((l, j) => {
      const cross = 51 + (j - (column.length - 1) / 2) * (small ? 100 / wide : 90 / wide)
      Object.assign(l, point(i + 1, cross))
    })
  }
  function endpoint(label, p) {
    return `<span class="endpoint" style="left:${p.x}%;top:${p.y}%">${label}</span>`
  }
  function route(a, b) {
    const mid = (a.x + b.x) / 2,
      h = (a.y + b.y) / 2
    const d = small ? `M${a.x} ${a.y} V${h} H${b.x} V${b.y}` : `M${a.x} ${a.y} H${mid} V${b.y} H${b.x}`
    const target = b === end ? a : b
    return `<path d="${d}" class="${target.status[1]}${!target.last ? ' future' : target === focus ? ' toward' : ''}"/>`
  }
  const parents = new Set(lanes.flatMap((l) => l.parents))
  let links = ''
  // Keep failures and requests for changes visible on shared segments.
  const priority = (l) => l.status[1] === 'bad' ? 2 : l.status[1] === 'changes' ? 1 : 0
  for (const l of lanes.toSorted((a, b) => priority(a) - priority(b))) {
    for (const p of l.parents.length ? l.parents : [start]) links += route(p, l)
    if (!parents.has(l)) links += route(l, end)
  }
  let loops = '',
    history = ''
  for (const row of rows) {
    const prev = row.pieces.findLast((p) => p.round < row.shard.round &&
      (p.type === 'block' || (isBugFix(task) && roundRecord(row, p)?.state === 'REJECTED')))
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
    const style = `style="--x:${l.x}%;--y:${l.y}%;--w:${small ? 93 / wide : Math.min(19.6, 88 / span)}%" title="${l.stageName} · ${esc(role)} · ${sub}"`
    const classes = `vertex ${cls} ${l.shard ? 'shard' : ''}`
    const content = `<span><b>${l.stageLabel}</b>${agent(task, stage, role, true)}
      <small>${icon(glyph)}<span>${sub}</span></small></span>`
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
  const feedback = lanes.find((l) => l.status[1] === 'changes')
  const progress = changesRequested(task) ? '' : task.shards.length
    ? ready + ' of ' + task.shards.length + (task.shards.length === 1 ? ' shard' : ' shards') + ' passed'
    : 'Waiting for shards'
  return `<section class="panel flow-panel" aria-label="Workflow dependency graph">
    <div class="canvas">
      <div class="maphead"><div class="row"><strong>${title}</strong><span>${progress}</span></div>
        <div class="group">${badge('Complete', 'good', 'ok')}${feedback ? badge(...feedback.status) : ''}
          ${lanes.some((l) => l.status[1] === 'bad') ? badge('Failed', 'bad', 'reject') : ''}
          ${live.map((s) => badge(s, s === 'Rework' ? 'heat' : 'active', s === 'Review' ? 'shield' : s === 'Rework' ? 'redo' : 'spinner')).join('')}</div>
      </div>
      <div class="canvas-scroll"><div class="flow" style="height:${size}px;min-width:${small ? (wide > 3 ? wide * 116 : 0) : span * 152}px">
        <svg class="wires" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">${links}${loops}</svg>
        ${endpoint('Start', start)}${lanes.map(node).join('')}${endpoint('End', end)}${history}
      </div></div>
    </div>
    <div id="inspector" data-key="${task.runId} ${part?.key}" class="inspector" aria-live="polite">${inspect()}</div>
  </section>`
}
