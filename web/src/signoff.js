import { agent, badge, button, esc } from './ui.js'
import { running } from './lanes.js'

export const plural = (n, word) => n + ' ' + word + (n === 1 ? '' : 's')

const results = {
  passed: ['Passed', 'good', 'ok'],
  failed: ['Failed', 'bad', 'reject'],
  stopped: ['Stopped', 'muted', 'stop'],
}

function latest(items) {
  const byShard = new Map()
  for (const item of items) {
    const last = byShard.get(item.shard)
    if (!last || item.round >= last.round) byShard.set(item.shard, item)
  }
  return [...byShard.values()]
}

// Lists who built, tested and reviewed a task. A shard and round narrow it to one review.
export function signatures(task, lanes, { shard, round } = {}) {
  const inScope = (a) => (!shard || a.shard === shard) && (!round || a.round === round)
  const pieces = [...new Map(lanes.flatMap((l) => l.pieces).filter((p) => p.historical ? !shard : inScope(p))
    .map((p) => [p.key, p])).values()]
  const shards = task.shards.filter((s) => !shard || s.id === shard)
  const plans = task.trace.shards.filter((s) => !shard || s.id === shard)
  const absent = running(task) ? ['Waiting', 'muted', 'clock'] : ['Not run', 'muted', 'clock']
  const signed = []

  function implementation(stage, role) {
    const own = pieces.filter((p) => p.kind === 'implement' && p.stage === stage.name && p.role === role.name)
    const assigned = shards.filter((s) => s.role === role.name)
    if (!own.length && !assigned.length && stage.roles.length > 1) return
    const last = own.at(-1)
    const n = round || Math.max(0, ...assigned.map((s) => s.round))
    let result = absent
    if (own.some((p) => p.type === 'live')) result = ['Running', 'active', 'spinner']
    else if (last?.type === 'block') result = results.failed
    else if (n) result = ['Completed', 'muted', 'check']
    const note = [assigned.length > 1 && plural(assigned.length, 'shard'), n > 1 && plural(n, 'round')]
    return { by: 'Implemented-by', name: role.name, agent: agent(task, stage, role.name, true), result, note: note.filter(Boolean).join(', '), part: last }
  }

  function verification() {
    const own = pieces.filter((p) => p.kind === 'verify')
    const integrated = shard ? [] : own.filter((p) => !p.shard)
    const parts = integrated.length ? [integrated.at(-1)] : latest(own)
    const part = parts.find((p) => p.type === 'block') || parts.find((p) => p.type === 'live') || parts.at(-1)
    const commands = parts.flatMap((p) => p.response?.commands || p.liveChecks || [])
    const names = [...new Set(commands.filter((c) => c.phase === 'check').map((c) => c.name))]
    const specs = new Set(parts.flatMap((p) => p.response?.scenarios || []).map((s) => s.specId)).size
    if (specs) names.push(plural(specs, 'spec'))
    const summary = shard && shards[0]?.rounds.find((r) => r.round === round)?.verifySummary
    let result = absent
    if (part) result = { live: ['Running', 'active', 'spinner'], ok: results.passed, block: results.failed }[part.type] || results.stopped
    else if (!shard && task.integratedVerify) result = task.integratedVerify.passed ? results.passed : results.failed
    else if (summary) result = summary.startsWith('FAILED') ? results.failed : results.passed
    const rebase = !shard && task.trace.rebase
    if (rebase) result = results.passed
    return { by: 'Tested-by', name: names.join(', ') || 'spectl', result, note: rebase ? 'after rebase' : '', detail: rebase?.summary, part }
  }

  function review(stage, role) {
    if (plans.length && plans.every((s) => s.reviewRoles && !s.reviewRoles.includes(role.name))) return
    const own = pieces.filter((p) => p.kind === 'review' && p.stage === stage.name && p.role === role.name)
    const verdicts = latest(task.trace.reviews.filter((v) => v.role === role.name && inScope(v))).map((v) => v.verdict)
    const last = own.at(-1)
    const findings = verdicts.flatMap((v) => v.findings)
    const blocking = findings.filter((f) => f.severity !== 'P3').length
    const advisory = findings.length - blocking
    let result = absent
    if (own.some((p) => p.type === 'live')) result = ['Reviewing', 'active', 'spinner']
    else if (verdicts.length) result = blocking || verdicts.some((v) => !v.approved)
      ? ['Changes requested', 'changes', 'comment'] : ['Approved', 'good', 'ok']
    else if (last) result = { ok: ['Approved', 'good', 'ok'], changes: ['Changes requested', 'changes', 'comment'], block: results.failed }[last.type] || results.stopped
    const note = [blocking && blocking + ' blocking', advisory && plural(advisory, 'suggestion')]
    return { by: 'Reviewed-by', name: role.name, agent: agent(task, stage, role.name, true), result, note: note.filter(Boolean).join(', '), part: last }
  }

  for (const stage of task.stages) {
    if (stage.kind === 'implement') signed.push(...stage.roles.map((r) => implementation(stage, r)))
    if (stage.kind === 'verify') signed.push(verification())
    if (stage.kind === 'review') signed.push(...stage.roles.map((r) => review(stage, r)))
  }
  return signed.filter(Boolean)
}

export function trailers(signed, target) {
  return `<dl class="trailers">${signed.map((s, i) => {
    const action = target(s, i)
    const result = badge(...s.result) + (s.note ? `<span class="note-text" title="${esc(s.note)}">${esc(s.note)}</span>` : '')
    const label = `${s.by.replace('-', ' ')} ${s.name}: ${s.result[0]}${s.note ? ', ' + s.note : ''}`
    return `<div><dt>${s.by}:</dt><dd class="by" title="${esc(s.name)}"><span>${esc(s.name)}</span>${s.agent || ''}</dd>
      <dd>${action ? button(action, result, '', 'trailer-link', `aria-label="${esc(label)}"`) : result}</dd>
      ${s.detail ? `<dd class="detail">${esc(s.detail)}</dd>` : ''}</div>`
  }).join('')}</dl>`
}

// Abbreviates a path the way git does, keeping the file name.
export function shortPath(path, limit = 28) {
  if (path.length <= limit) return path
  const parts = path.split('/')
  let short = parts.pop()
  while (parts.length && short.length + parts.at(-1).length + 5 <= limit) short = parts.pop() + '/' + short
  return '.../' + short
}

export function diffStat(files, range) {
  const width = 14
  const most = Math.max(1, ...files.map((f) => f.added + f.deleted))
  const scale = Math.min(1, width / most)
  const marks = (n) => n && Math.max(1, Math.round(n * scale))
  const sum = (key) => files.reduce((n, f) => n + f[key], 0)
  const rows = files.map((f, i) => `<li>${button('file-' + i,
    `<span class="path">${esc(shortPath(f.name))}</span><span class="count">${f.binary ? 'Bin' : f.added + f.deleted}</span>
     <span class="marks" aria-hidden="true"><span class="good">${'+'.repeat(marks(f.added))}</span><span class="bad">${'-'.repeat(marks(f.deleted))}</span></span>`,
    '', 'index-row', `title="${esc(f.name)}" aria-label="${esc(f.name)}, ${plural(f.added, 'line')} added, ${f.deleted} deleted"`)}</li>`)
  return `<section class="index" aria-label="Changed files"><p>${range}</p>
    <ul>${rows.join('')}</ul>
    <p>${plural(files.length, 'file')} changed <span class="good">+${sum('added')}</span> <span class="bad">−${sum('deleted')}</span></p></section>`
}
