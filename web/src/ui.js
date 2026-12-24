export const $ = (selector) => document.querySelector(selector)
const glyphs = {
  pen: 'M4 20l1-5L16 4l4 4L9 19zM14 6l4 4',
  folder: 'M3 5a1 1 0 0 1 1-1h6l2 3h8a1 1 0 0 1 1 1v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z',
  up: 'M12 20V4m-7 7 7-7 7 7',
  timeline: 'M3 4v16h18M7 8h5m-2 4h7m-3 4h7',
  plus: 'M5 12h14M12 5v14',
  chevron: 'M6 9l6 6 6-6',
  spinner: 'M21.5 12a9.5 9.5 0 1 1-9.5-9.5',
  canceled: 'M21.5 12a9.5 9.5 0 1 1-19 0 9.5 9.5 0 1 1 19 0M5.3 18.7 18.7 5.3',
  list: 'M9 6h12M9 12h12M9 18h12M3 6h.5M3 12h.5M3 18h.5',
  repo: 'M5 20V5a2 2 0 0 1 2-2h12v18H7a2 2 0 1 1 0-4h12M9 3v7l2-1.8 2 1.8V3',
  branch: 'M6 3v12M6 15c0-6 12 0 12-7M9 18a3 3 0 1 1-6 0 3 3 0 1 1 6 0M21 5a3 3 0 1 1-6 0 3 3 0 1 1 6 0',
  issue: 'M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M13 12a1 1 0 1 1-2 0 1 1 0 1 1 2 0',
  pr: 'M5 7v10M3 5a2 2 0 1 0 4 0 2 2 0 1 0-4 0M3 19a2 2 0 1 0 4 0 2 2 0 1 0-4 0M17 19a2 2 0 1 0 4 0 2 2 0 1 0-4 0M19 17V9a4 4 0 0 0-4-4h-3m3-3-3 3 3 3',
  external: 'M14 4h6v6M20 4l-10 10M10 5H5v14h14v-5',
  commit: 'M2 12h5m10 0h5M17 12a5 5 0 1 1-10 0 5 5 0 1 1 10 0',
  next: 'M5 5v14l10-7zM19 5v14',
  stop: 'M6 6h12v12H6z',
  trash: 'M3 6h18M9 6V3h6v3M5 6l1 14a1 1 0 0 0 1 1h10a1 1 0 0 0 1-1l1-14M10 10v7m4-7v7',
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
  terminal: 'M4 5l7 7-7 7m8 0h8',
}
export function icon(name) {
  const spin = name === 'spinner' ? ' class="spinner"' : ''
  return `<svg${spin} aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="${glyphs[name]}"/></svg>`
}
export const esc = (value) =>
  String(value)
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;')
export const button = (action, label, glyph = '', style = 'btn', attrs = '') =>
  `<button type="button" class="${style}" data-action="${action}" ${attrs}>${glyph ? icon(glyph) : ''}${label}</button>`

export function syncReviewFindings(diff, boxes, changed) {
  if (changed) diff.choices.set(Number(changed.dataset.finding), changed.checked)
  // Only unposted findings have checkboxes in the current diff.
  const findings = []
  for (const box of boxes) {
    const index = Number(box.dataset.finding)
    box.checked = diff.choices.get(index) ?? ['P0', 'P1', 'P2'].includes(box.dataset.severity)
    if (box.checked) findings.push({ index, inline: diff.anchors.get(index) })
  }
  return findings
}

const pad = (i) => String(i).padStart(2, '0')
export const clock = (date) => date.toTimeString().slice(0, 8)
export const dateTime = (date) =>
  `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${clock(date)}`
// Shows the time for today's tasks and the date for older ones.
export function when(date, now = new Date()) {
  if (date.toDateString() === now.toDateString()) return clock(date).slice(0, 5)
  const year = date.getFullYear() === now.getFullYear() ? undefined : 'numeric'
  return date.toLocaleDateString('en-US', { month: 'short', day: 'numeric', year })
}
export const badge = (text, color, glyph, extra = '') =>
  `<span class="status ${color} ${extra}">${icon(glyph)}${text}</span>`

export function runtimeLabel(runtime, model, compact = false) {
  if (!runtime) return ''
  const name = { claude: 'Claude', codex: 'Codex', spectl: 'spectl', custom: 'Custom' }[runtime] || 'Custom'
  const logo =
    runtime === 'claude' || runtime === 'codex'
      ? `<img src="/${runtime}.svg" alt="">`
      : runtime === 'spectl'
        ? '<img src="/logo.png" alt="">'
        : icon('terminal')
  const detail = runtime === 'spectl' ? '' : model ?? 'Default model'
  const full = esc(detail ? name + ' · ' + detail : name)
  return `<span class="runtime" title="${full}" aria-label="${full}">${logo}<span>${compact && detail ? esc(detail) : full}</span></span>`
}
export function agent(task, stage, role, compact = false) {
  const runtime = stage?.roles.find((r) => r.name === role)?.runtime
  const models = task.trace.models
  const model = models ? models.find((m) => m.stage === stage?.name && m.role === role)?.model : 'Not recorded'
  return runtimeLabel(runtime, model, compact)
}
export const title = (s) => s.charAt(0).toUpperCase() + s.slice(1)
export const glyphFor = (p) =>
  ({
    live: p.short.toLowerCase().includes('review') ? 'shield' : p.round > 1 ? 'redo' : 'spinner',
    ok: 'check',
    changes: 'comment',
    block: 'reject',
    stopped: 'stop',
  })[p.type]
export function empty(heading, msg, back = true) {
  return `<div class="empty"><h2>${esc(heading)}</h2><p>${esc(msg)}</p>${back ? button('tab-graph', 'Back to graph', 'tree') : ''}</div>`
}
