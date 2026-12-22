import 'highlight.js/styles/github.css'
import 'diff2html/bundles/css/diff2html.min.css'
import 'prism-themes/themes/prism-coldark-cold.css'
import './app.css'
import { api as requestApi } from './api.js'
import { githubLink, referenceCard, sourceLink, suggestWorkflow } from './github.js'
import { $, agent, badge, button, clock, dateTime, empty, esc, glyphFor, icon, runtimeLabel, syncReviewFindings, title } from './ui.js'
import { highlight, output, syntax } from './output.js'
import { patch } from './patch.js'
import { canDeleteTask, changesRequested, current, isBugFix, makeLanes, pending, reviewOnly, roundRecord, runDiagnostics, running, source, state, workflowType } from './lanes.js'
import { graph, interval, timeline } from './graph.js'
import { failureLine, failureOutput, finalAnswer, findingDetails, liveOutput, replayTable, responseDetails, reviewFindings, verificationSummary } from './evidence.js'
import { patchHtml, reviewFile } from './diff.js'
import { commentList, editLine, feedbackRequest } from './feedback.js'
import { addProjectForm, initialSelection, projectLabel, recentTasks } from './projects.js'

let projects = [],
  project,
  suggestedPath,
  workspace,
  task,
  lanes = [],
  tab = 'graph',
  selected = '',
  reviewDiff,
  diff,
  draft,
  diffError = '',
  updated,
  epoch = 0
const projectApi = (id, path, ...args) => requestApi('projects/' + id + '/' + path, ...args)
const api = (...args) => projectApi(project.id, ...args)
const addPanel = $('#add-project')
const drafts = new Map()
const launches = new Map()
const reviews = (l, p) => task.trace.reviews.filter((v) => v.shard === l.shard?.id && v.round === p.round)

const views = {
  graph: { glyph: 'tree', render: () => graph(task, lanes, selected, inspect) },
  timeline: { glyph: 'timeline', render: () => timeline(task, lanes, selected, inspect) },
  review: { glyph: 'shield', render: review },
  changes: { glyph: 'code', render: changes },
}

function viewChanges(label = 'View changes') {
  return task.workflow.tabs.includes('changes') ? button('tab-changes', label, 'code', 'btn step') : ''
}

const viewKey = (p) => task.runId + ' ' + p?.key

function failureSummary(message) {
  // The runner appends output to failures for the next agent. Only show the reason here.
  if (!message.includes('exited with code')) return message
  for (const { response } of task.trace.activities) {
    for (const failure of response?.failures || []) {
      const reason = failure.match(/^.*?verify check '.*?' exited with code -?\d+(?=: )/)
      if (reason) message = message.replaceAll(failure, () => reason[0])
    }
  }
  return message.replace(/((?:verify check|role) '[^']+') exited with code -?\d+(?:: [\s\S]*)?/g, '$1 failed')
}

function instructions(task) {
  // Earlier linked tasks stored the URL or the user's instructions in goal.
  return task.trace.githubInstructions ?? (task.goal === task.trace.githubSource?.url ? '' : task.goal)
}

function render() {
  if (!task) return
  const active = document.activeElement
  const details = [...document.querySelectorAll('#inspector details[open][id]')].map((d) => d.id)
  const previous = $('.live-output')
  const offset = previous && previous.scrollTop + previous.clientHeight < previous.scrollHeight - 1
    ? previous.scrollTop : null
  lanes = makeLanes(task)
  const [label, color, glyph] = state(task)
  const diagnostics = task.diagnostics.filter((d) => d.code !== 'REVIEW_REJECTED')
  const ref = task.trace.githubSource
  const link = ref && githubLink(ref.url)
  const heading = ref?.title || task.goal
  const followUp = task.trace.followUp
  document.title = title(tab) + ' · ' + heading + ' · spectl'
  const controls =
    task.hostState === 'running'
      ? button('stop', 'Stop', 'stop')
      : pending(task) || task.delivery === 'rebasing'
        ? tab === 'changes' ? '' : viewChanges()
        : running(task) ? '' : button('retry', changesRequested(task) ? 'Review again' : 'Run again', 'redo')
  patch($('#main'), `
    <header class="between intro">
      <div>
        <div class="group"><h1>${esc(heading)}</h1>${badge(label, color, glyph, 'titleStatus')}</div>
        ${ref && instructions(task) ? `<p class="task-instructions">${esc(instructions(task))}</p>` : ''}
        <div class="meta">
          ${projects.length > 1 ? `<span class="task-project">${icon('repo')}${esc(projectLabel(projects, project))}</span>` : ''}
          ${link ? sourceLink(link) : ''}
          ${task.previousTaskAvailable ? button('task-' + esc(followUp.runId), 'Previous task', 'branch', 'link') : ''}
          ${followUp?.comments.length ? button('sent-comments', 'Inline comments (' + followUp.comments.length + ')', 'comment', 'link') : ''}
          <span class="mono">${esc(task.runId)}</span><span>${source(task)}</span>
          <span>${icon('tree')}${esc(task.workflow.label)}</span>
          <span class="base mono" title="Original workflow base">${icon('commit')}${esc(task.baseGitSha.slice(0, 9))}</span>
          <span>${icon('clock')}Started <time>${dateTime(task.start)}</time></span>
        </div>
      </div>
      <div class="row actions">${controls}</div>
    </header>
    <div class="row tabs" role="group" aria-label="Task views">
      ${task.workflow.tabs.map((name) =>
        button('tab-' + name, title(name), views[name].glyph, 'tab', name === tab ? 'aria-current="page"' : ''),
      ).join('')}
    </div>
    ${diagnostics.map((d) => {
      const line = failureLine(d.message)
      return `<div class="note bad"><b>${esc(d.code)}</b><p>${esc(failureSummary(d.message))}${line ? `<br><code>${esc(line)}</code>` : ''}</p></div>`
    }).join('')}
    ${
      task.state === 'ERROR' && task.stages.every((s) => s.state === 'PENDING') && !task.trace.activities.length
        ? empty('Workflow could not start', 'No agents ran. Resolve the error above before starting a new task.', tab !== 'graph')
        : views[tab].render()
    }`)
  if (tab === 'review' && reviewedPR()) updateReviewSelection()
  if (tab === 'changes' && $('.editable-patch')) {
    for (const index of draft.comments.keys()) editLine(draft, index)
  }
  highlight($('#main'))
  for (const id of details) {
    const d = document.getElementById(id)
    if (d) d.open = true
  }
  const live = $('.live-output')
  if (live) live.scrollTop = previous?.id === live.id && offset != null ? offset : live.scrollHeight
  if (active.dataset.action && !active.isConnected && !dialog.open) {
    const target = `[data-action="${CSS.escape(active.dataset.action)}"]`
    const region = active.closest('#inspector') ? '#inspector ' : ''
    ;($(region + target) || $(target))?.focus({ preventScroll: true })
  }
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
  const [text, color, glyph] = !r || l.status[1] === 'changes' ? l.status :
    r.state === 'PASSED' ? ['Passed', 'good', 'ok'] : ['Rejected', 'bad', 'reject']
  return badge('Round ' + p.round + ' · ' + text, color, glyph)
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
function fixHistory(selectedPart) {
  const lane = lanes.find((l) => l.shard)
  const scripts = task.trace.activities.filter((a) => a.stage === 'reproduce' && a.passed && a.response?.regressionScript)
  const checks = lanes.find((l) => l.stage.kind === 'verify')?.pieces || []
  const rounds = [...new Set([...lane.shard.rounds, ...lane.pieces].map((a) => a.round))].sort((a, b) => a - b)
  const route = tab === 'graph' ? button('tab-timeline', 'Show in timeline', 'timeline', 'link') :
    button('tab-graph', 'Show in graph', 'tree', 'link')

  function activity(label, part, summary, fallback) {
    const type = part?.type || fallback
    const status = {
      ok: [label === 'Implement' ? 'Completed' : 'Passed', 'good', 'check'],
      block: ['Failed', 'bad', 'reject'],
      live: ['Running', 'active', 'spinner'],
      stopped: ['Stopped', 'muted', 'stop'],
      waiting: ['Waiting', 'muted', 'clock'],
      skipped: ['Not run', 'muted', 'clock'],
      unknown: ['Not recorded', 'muted', 'clock'],
    }[type]
    const heading = `<strong>${label}</strong>${badge(...status)}`
    const time = part ? interval(task, part) : ''
    const control = time ? button('pick-' + part.key, heading, '', 'activity-btn',
      `aria-pressed="${selectedPart === part}" title="${label} · Round ${part.round} · ${time}"`) : heading
    const text = part?.response?.summary || summary
    let body = ''
    if (label !== 'Implement') body = verificationSummary(part, summary, task.trace.followUp?.regression ? 'review' : 'history')
    else if (text) body = finalAnswer(task.runId, text, part?.key, part ? responseDetails(part) : '')
    return `<div class="round-activity context-text"><div class="group">${control}
      ${selectedPart === part && time ? `<time class="sub" aria-live="off">${time}</time>` : ''}</div>${body}</div>`
  }

  function entry(n) {
    const record = lane.shard.rounds.find((r) => r.round === n)
    const impl = lane.pieces.find((a) => a.round === n && !a.historical)
    const check = checks.find((a) => a.round === n && a.shard)
    const combined = checks.find((a) => a.round === n && !a.shard)
    const latest = n === rounds.at(-1)
    const active = latest && running(task) && !record
    const finalCheck = latest && (combined || (!checks.length && record)) && task.integratedVerify
    let result = active ? ['Running', 'active', 'spinner'] : lane.status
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
      ${liveOutput(task.runId, impl, check, combined)}
      ${replayTable(task.runId, scripts, impl, check, combined)}
      ${reasons.length ? `<div class="round-feedback"><strong>${icon(next ? 'redo' : 'reject')}${feedback}</strong>
        ${reasons.map((s) => `<pre>${syntax(failureSummary(s))}</pre>${failureOutput(s, check, combined)}`).join('')}</div>` : ''}
    </section>`
  }

  return `<div class="between"><div class="group"><h2>Round history</h2>
    <span class="sub role">${esc(lane.role)} ${agent(task, lane.stage, lane.role)}</span></div>
    <div class="route">${route}${task.candidateSha ? viewChanges() : ''}</div>
    </div>${rounds.map(entry).join('')}`
}
function inspect() {
  const [l, p] = current(lanes, selected)
  if (!p) return '<p>No activities recorded yet.</p>'
  if (isBugFix(task) && (l.shard || l.stage.kind === 'verify')) return fixHistory(p)
  const r = roundRecord(l, p)
  const stage = task.stages.find((s) => s.name === p.stage)
  const role = p.role
  let note, verdict, blocker, issue
  if (stage.kind === 'verify') {
    note = l.shard ? r?.verifySummary : task.integratedVerify?.summary
    if (p.type === 'block') blocker = r?.blockingFindings?.[0]
  } else if (stage.kind === 'review') {
    verdict = reviews(l, p).find((v) => v.role === role)?.verdict
    note = verdict?.verificationNote || (p.historical && stage.roles.find((a) => a.name === role)?.note)
  } else if (stage.kind === 'implement') note = r?.implementSummary
  else note = stage.roles.find((a) => a.name === role)?.note

  let prior = ''
  if (tab === 'graph' && l.shard && stage.kind === 'implement') {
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
  if (p.type === 'live') content = liveOutput(task.runId, p)
  else if (stage.kind === 'verify') content = verificationSummary(p, note)
  else if (summary) content = finalAnswer(task.runId, summary, p.key, responseDetails(p, verdict))
  if (verdict) content += reviewFindings(task.runId, p.key, verdict.findings, workspace.fixSummary)
  if (failure) content += `<p>${syntax(failureSummary(failure))}</p>${failureOutput(failure, p)}`
  else if (issue)
    content += `<div class="row finding">${prior}<span class="severity">${issue.severity}</span><strong>${output(issue.title, true)}</strong>
    <code class="file">${icon('file')}${esc(issue.file)}${issue.line ? ':' + issue.line : ''}</code></div>`
  else if (blocker) content += prior + output(failureSummary(blocker)) + failureOutput(blocker, p)
  const jump =
    tab === 'graph'
      ? button('tab-timeline', 'Show in timeline', 'timeline', 'link')
      : button('tab-graph', 'Show in graph', 'tree', 'link')
  const open = p.round
    ? button('tab-review', 'Open review' + icon('arrow'), '', 'btn step')
    : pending(task)
      ? viewChanges()
      : stage.kind === 'verify' && task.delivery === 'landed' && task.candidateSha
        ? viewChanges('View merged changes')
        : ''
  const color = { block: 'bad', ok: 'good', changes: 'changes' }[p.type] || 'active'
  return `<div class="between"><div class="group"><h2>${l.name}</h2>
    ${(tab === 'graph' || failure) && p.round && !l.group ? roundStatus(l, p) : badge(esc(p.label || p.short), color, glyphFor(p))}
    <span class="sub role">${esc(role)} ${agent(task, stage, role)}</span><time class="sub" aria-live="off">${p.historical ? '' : interval(task, p)}</time>
    </div>${roundButtons(l, p)}</div>
    ${turnButtons(l.group || l, p)}
    <div class="evidence"><div class="context-text">${content || esc(p.label || p.short)}</div><div class="route">${jump}${open}</div></div>`
}
function reviewedPR() {
  return task.hostState === 'finished' && ['PASSED', 'FAST_FAIL'].includes(task.state) && task.trace.pullRequest
}

function githubActions() {
  const pr = reviewedPR()
  if (!pr) return ''
  const approved = pr.reviews.some((r) => r.event === 'APPROVE')
  const latest = pr.reviews.at(-1)
  return `<div class="group github-actions">
    ${latest ? `<a href="${esc(pr.url)}#pullrequestreview-${latest.id}" target="_blank" rel="noreferrer">View posted review</a>` : ''}
    ${button('github-comment', 'Comment', 'comment')}
    ${approved ? badge('Approved on GitHub', 'good', 'ok') : button('github-approve', 'Approve', 'check')}
  </div>`
}

function updateReviewSelection(changed) {
  const comment = $('[data-action="github-comment"]')
  if (!comment) return []
  const findings = syncReviewFindings(reviewDiff, document.querySelectorAll('#inspector [data-finding]'), changed)
  comment.disabled = reviewDiff && reviewDiff.patch === undefined && !reviewDiff.error
  comment.innerHTML = icon('comment') + 'Comment' + (findings.length ? ' (' + findings.length + ')' : '')
  return findings
}

function findingHeading(f) {
  return `<span class="review-heading">${output(workspace.reviewLabels[f.severity], true)}
    <strong>${output(f.title, true)}</strong></span>`
}

function groupedFindings(items) {
  if (!items.length) return []
  const { shard, round } = items[0]
  const raw = items.flatMap(({ role, verdict, excerpts }) =>
    verdict.findings.map((f, i) => ({ ...f, role, excerpt: excerpts?.[i] })))
  return task.findingGroups.filter((g) => g.shard === shard && g.round === round)
    .map(({ index, members, severity }) => ({
      ...raw[index], index, members, severity,
      roles: [...new Set(members.map((i) => raw[i].role))],
    }))
}

function reviewComment(issue, author) {
  const { line, severity, index, members } = issue
  const blocking = severity !== 'P3'
  const location = line ? (issue.side === 'LEFT' ? 'Old line ' : 'Line ') + esc(line) : 'File comment'
  const pr = reviewedPR()
  const posted = pr && pr.reviews.find((r) => r.findings.some((i) => members.includes(i)))
  const share = !pr ? '' : posted
    ? `<a class="share" href="${esc(pr.url)}#pullrequestreview-${posted.id}" target="_blank" rel="noreferrer">Posted on GitHub</a>`
    : `<label class="share"><input type="checkbox" data-finding="${index}" data-severity="${esc(severity)}"> Include in GitHub review</label>`
  return `<article class="comment${blocking ? ' blocking' : ''}" data-key="${index}">
    ${icon('comment')}<div class="group">${author}<small>${location}</small>
      <small class="mini">${blocking ? 'Blocking' : 'Advisory'}</small>${share}</div>
    ${findingHeading(issue)}
    ${findingDetails(issue, workspace.fixSummary)}</article>`
}

function reviewCode(shard, round, files, count) {
  const path = `runs/${task.runId}/review-diffs/${encodeURIComponent(shard)}/${round}`
  if (reviewDiff?.path !== path) {
    const request = { path, anchors: new Map(), choices: new Map() }
    reviewDiff = request
    api(path)
      .then(({ patch }) => { request.patch = patch })
      .catch((e) => { request.error = e.message })
      .finally(() => { if (reviewDiff === request && tab === 'review') render() })
  }
  if (reviewDiff.patch === undefined && !reviewDiff.error)
    return '<div class="review-info" role="status">Loading reviewed changes…</div>'
  const key = `${count}:${reviewedPR() ? task.revision : ''}`
  if (reviewDiff.html && reviewDiff.key === key) return reviewDiff.html
  reviewDiff.anchors.clear()
  let code = ''
  if (reviewDiff.patch) {
    try {
      code = `<div class="patch review-patch">${patchHtml(reviewDiff.patch, { files, anchors: reviewDiff.anchors })}</div>`
    } catch (e) {
      reviewDiff.error = e.message
    }
  }
  if (reviewDiff.error) code = `<div class="note">${esc(reviewDiff.error)}</div>`
  code += [...files].map(([file, findings]) => reviewFile(file, findings)).join('')
  if (reviewDiff.patch) {
    reviewDiff.key = key
    reviewDiff.html = code
  }
  return code
}

function review() {
  let [l, p] = current(lanes, selected)
  if (l?.group) l = l.group
  const shards = [...new Set(lanes.filter((r) => r.shard && r.last).map((r) => r.group || r))]
  if (!shards.length && ['research', 'design'].includes(p?.kind))
    return `<section class="panel"><div id="inspector" data-key="${viewKey(p)}" class="inspector" aria-live="polite">${inspect()}</div></section>`
  if (!shards.length) return empty('No reviews yet', 'Select a shard once implementation begins.')
  if (isBugFix(task))
    return `<section class="panel"><div id="inspector" data-key="${viewKey(p)}" class="inspector" aria-live="polite">${fixHistory(p)}</div></section>`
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
  const turns = l.pieces.filter((a) => a.round === p.round)
  const check = turns.find((a) => a.kind === 'verify')
  const integration = lanes.find((a) => a.stage.kind === 'verify')?.last
  const progress = liveOutput(task.runId, ...turns, integration)
  function reviewChecks(label, part, fallback) {
    const results = verificationSummary(part, fallback, 'review')
    return results ? `<div class="review-info review-checks"><strong>${label}</strong>
      ${results}</div>` : ''
  }
  const files = new Map()
  const notes = []
  const authors = new Map()
  for (const { role, verdict } of items) {
    const reviewer = task.stages.find((s) => s.kind === 'review' && s.roles.some((r) => r.name === role))
    const author = `<span class="role"><b>${esc(role)}</b> ${agent(task, reviewer, role)}</span>`
    authors.set(role, author)
    const approved = verdict.approved && !verdict.findings.some((f) => f.severity !== 'P3')
    const decision = approved ? badge('Approved', 'good', 'ok') :
      l.stage.kind === 'review' ? badge('Changes requested', 'changes', 'comment') : badge('Changes requested', 'bad', 'reject')
    const key = `review-${l.shard.id}-${p.round}-${role}`
    notes.push(`<div class="review-note"><div class="group">${author}${decision}</div>
      ${finalAnswer(task.runId, verdict.verificationNote, key)}</div>`)
  }
  for (const issue of groupedFindings(items)) {
    const file = issue.file.replace(/^\.\//, '')
    if (!files.has(file)) files.set(file, [])
    const author = issue.roles.length === 1 ? authors.get(issue.role) :
      `<span class="role"><b>${esc(issue.roles.join(', '))}</b></span>`
    files.get(file).push({ issue, index: issue.index, excerpt: issue.excerpt, comment: reviewComment(issue, author) })
  }
  const feedback = [...(r?.blockingFindings || []), ...(r?.advisoryFindings || [])].map(failureSummary)
  if (!notes.length) {
    const message =
      (p.round === l.last.round && l.failure) ||
      feedback.join('\n') ||
      (r
        ? 'No reviewer findings recorded.'
        : running(task)
          ? 'Waiting for checks and review.'
          : 'This round did not finish.')
    const failures = p.round === l.last.round && l.failure ? [l.failure] : r?.blockingFindings || []
    notes.push(`<div class="review-note">${output(failureSummary(message))}
      ${failures.map((s) => failureOutput(s, check, integration)).join('')}</div>`)
  }
  const other = items.length ? feedback.filter((f) => !items.some((v) => f.includes('][' + v.role + ']'))) : []
  return `<section class="panel" aria-label="Inline code review">${nav}
    <div id="inspector" data-key="${esc(task.runId + ' ' + l.shard.id + ' ' + p.round)}" aria-live="polite">
      <div class="between proof-header"><div class="group"><h2>${l.name}</h2>${roundStatus(l, p)}
        ${p.round !== l.last.round ? '<small>Past round</small>' : ''}</div>${roundButtons(l, p)}${githubActions()}</div>
      ${l.stage.kind === 'review' ? '' : `<div class="review-info">
        <div class="group"><span class="role">${icon('code')} Implementation · ${esc(l.role)} ${agent(task, l.stage, l.role)}</span></div>
        ${!files.size && r?.implementSummary ? finalAnswer(task.runId, r.implementSummary, `implement-${l.shard.id}-${p.round}`) : ''}
      </div>${reviewChecks('Verify', check, r?.verifySummary)}`}
      ${progress ? `<div class="review-info">${progress}</div>` : ''}
      ${turns.some((a) => a.kind === 'review') || items.length ? reviewCode(l.shard.id, p.round, files, items.length) : ''}
      ${notes.join('')}${other.map((s) => `<div class="note">${output(s)}</div>`).join('')}
      ${reviewChecks('Integration', integration, task.integratedVerify?.summary)}
      <div class="review-end"><div class="group">${button('tab-graph', 'Back to graph', 'tree', 'link') + button('tab-timeline', 'Show in timeline', 'timeline', 'link')}</div>
        <div class="group">${output(state(task)[0])}${task.candidateSha ? viewChanges() : ''}</div></div>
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
  const editable = pending(task) && !diff?.rebasing && task.stages.some((s) => s.kind === 'implement')
  const count = draft && [...draft.comments.values()].filter((c) => c.body.trim()).length
  const ask = editable ? button('ask-agent', `Ask agent<span id="comment-count">${count ? ' (' + count + ')' : ''}</span>`, 'comment') : ''
  if (diffError) return `<div class="empty"><p>${esc(diffError)}</p>${button('tab-changes', 'Retry', 'redo')} ${ask}</div>`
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
      action = button('tab-changes', 'Recheck', 'redo')
      note = '<div class="note">Choose an available local branch to merge into.</div>'
    } else if (branch.headSha !== diff.baseSha) {
      action = button('rebase', 'Rebase &amp; Verify', 'redo', 'btn primary')
      note = `<div class="note">${esc(branch.name)} is at <code>${branch.headSha.slice(0, 10)}</code>. Replay these changes there and run only verification before merging.</div>`
    } else if (branch.current && !diff.clean) {
      action = button('tab-changes', 'Recheck', 'redo')
      note = '<div class="note bad">Commit or stash local changes before merging into the current branch.</div>'
    } else {
      action = button('merge', 'Merge into ' + esc(branch.name), 'branch', 'btn primary')
    }
    if (diff.rebaseError)
      note = `<div class="note bad" role="alert"><p>${esc(failureSummary(diff.rebaseError))}</p>${failureOutput(diff.rebaseError)}${button('tab-changes', 'Recheck', 'redo', 'link')}</div>`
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
    </div>${note}
    ${ask || (task.trace.followUp && !task.trace.rebase) ? `<div class="between feedback-bar">
      <div class="group">${ask}${ask ? '<span class="muted">Send a message or use + beside a line to add a comment.</span>' : ''}</div>
      ${task.trace.followUp && !task.trace.rebase ? button('compare-task', 'Compare with previous task', 'code', 'link') : ''}
    </div>` : ''}
    <div class="patch ${editable ? 'editable-patch' : ''}" data-key="${editable}">${diff.html}</div></section>`
}
async function loadDiff() {
  const version = epoch
  const runId = task.runId
  const owner = project.id + ' ' + runId
  draft = drafts.get(owner)
  if (draft?.candidateSha !== task.candidateSha) {
    draft = { candidateSha: task.candidateSha, comments: new Map(), message: '', key: crypto.randomUUID() }
    drafts.set(owner, draft)
  }
  const previous = diff?.candidateSha === task.candidateSha ? diff?.destination?.name : null
  diff = null
  diffError = ''
  render()
  if (!task.candidateSha) return
  try {
    const data = await api('runs/' + runId + '/changes')
    if (version !== epoch || task.runId !== runId || tab !== 'changes' || task.candidateSha !== data.candidateSha) return
    const lines = []
    diff = {
      ...data,
      lines,
      destination: data.branches.find((b) => b.name === (previous || data.branch)),
      html: patchHtml(data.patch, { lines: pending(task) ? lines : null }),
    }
  } catch (e) {
    if (version === epoch && task.runId === runId) diffError = e.message
  }
  render()
}

const dialog = $('#modal')
let target
function popup(title, html, confirm = '', action = '', danger = false) {
  dialog.innerHTML = `<div class="between sectionHd"><h2 id="dialogTitle">${title}</h2>${button('close', icon('x'), '', 'close', 'aria-label="Close"')}</div>
    ${html}<p role="alert" hidden></p>${action ? `<footer>${button('close', 'Cancel')}${button(action, confirm, '', 'btn ' + (danger ? 'danger' : 'primary'))}</footer>` : ''}`
  dialog.showModal()
}
function askAgent() {
  const current = draft
  const owner = project.id + ' ' + task.runId
  const request = feedbackRequest(task, current, workspace.workflowDigest)
  const { comments, candidateSha } = request.followUp
  popup('Ask agent to make changes', `<div class="content feedback">
    <p>Start a linked task from <code>${candidateSha.slice(0, 10)}</code> using ${esc(task.workflow.label)}. The original task stays available for comparison.</p>
    ${commentList(comments)}
    <label for="agent-message">Message${comments.length ? ' (optional)' : ''}</label>
    <textarea id="agent-message" autofocus placeholder="Describe what you want to change">${esc(current.message)}</textarea>
    </div>`, 'Send to agent', 'send-feedback')
  const message = $('#agent-message')
  const send = dialog.querySelector('[data-action="send-feedback"]')
  send.disabled = !comments.length && !request.goal
  message.oninput = () => {
    current.message = message.value
    current.key = crypto.randomUUID()
    request.goal = current.message.trim()
    send.disabled = !comments.length && !request.goal
  }
  send.onclick = async (event) => {
    event.stopPropagation()
    send.disabled = message.disabled = true
    send.textContent = 'Starting…'
    try {
      const { runId } = await api('runs', request, current.key)
      drafts.delete(owner)
      if (dialog.open && message.isConnected) await selectTask(runId)
    } catch (error) {
      if (!dialog.open || !message.isConnected) return
      send.disabled = message.disabled = false
      send.textContent = 'Send to agent'
      showError(error)
    }
  }
}
function githubReview(approve) {
  const pr = reviewedPR()
  const items = groupedFindings(task.trace.reviews.filter((r) => r.shard === 'branch' && r.round === 1))
  target = { revision: task.revision, headRefOid: pr.headRefOid, event: approve ? 'APPROVE' : 'COMMENT', findings: [] }
  const location = (f) => esc(f.file) + (f.line ? ':' + f.line : '') + (f.side === 'LEFT' ? ' (old)' : '')
  const blockers = items.filter((f) => f.severity !== 'P3')
  let preview = ''
  if (approve && task.state === 'FAST_FAIL') {
    const warning = blockers.length ? `${blockers.length} blocking finding${blockers.length === 1 ? '' : 's'}` : 'Changes requested'
    preview = `<div class="note bad"><b>${warning}</b>
      <p>Approving on GitHub will leave the local verdict unchanged.</p>
      ${blockers.map((f) => `<p><strong>[${esc(f.severity)}] ${esc(f.title)}</strong><br><code>${location(f)}</code></p>`).join('')}
      ${task.trace.reviews.filter((r) => !r.verdict.approved && r.verdict.findings.every((f) => f.severity === 'P3'))
        .map((r) => `<p>${esc(r.role)} · ${esc(r.verdict.verificationNote)}</p>`).join('')}</div>`
  } else if (!approve) {
    const boxes = document.querySelectorAll('#inspector [data-finding]')
    preview = Array.from(boxes, (box) => {
      const index = Number(box.dataset.finding)
      const f = items.find((item) => item.index === index)
      const where = reviewDiff.anchors.has(index) ? 'Inline' : 'In summary'
      return `<div class="github-preview"><label><input type="checkbox" data-finding="${index}" ${box.checked ? 'checked' : ''}>
        <span><small>${where} · ${location(f)} · ${esc(f.roles.join(', '))}</small>${findingHeading(f)}</span></label>
        <div>${findingDetails(f, workspace.fixSummary)}</div></div>`
    }).join('')
    if (preview) preview = '<p>P0, P1 and P2 findings are selected by default. P3 findings are optional.</p>' + preview
  }
  popup(
    approve ? 'Approve pull request?' : 'Comment on GitHub',
    `<div class="content github-review">
      <a href="${esc(pr.url)}" target="_blank" rel="noreferrer">${esc(pr.url)}</a>
      <p>Submit as the signed-in GitHub CLI user on commit <code>${esc(pr.headRefOid.slice(0, 10))}</code>.</p>
      ${approve && $('#inspector [data-finding]:checked') ? '<p>Approval will not post the selected findings.</p>' : ''}
      ${preview}
      <label for="review-body">${approve ? 'Approval message (optional)' : 'Review summary'}</label>
      <textarea id="review-body" placeholder="Optional message"></textarea>
    </div>`,
    approve ? 'Confirm approval' : 'Post summary only',
    'post-github-review',
  )
  if (!approve) {
    const body = $('#review-body')
    const submit = dialog.querySelector('[data-action="post-github-review"]')
    body.oninput = () => { submit.disabled = !target.findings.length && !body.value.trim() }
    function update(changed) {
      target.findings = updateReviewSelection(changed)
      const count = target.findings.length
      submit.textContent = count ? `Post review (${count})` : 'Post summary only'
      body.oninput()
      body.placeholder = !count ? 'Write a comment' :
        target.findings.every((f) => f.inline) ? 'See inline comments.' : 'Add an optional message'
    }
    for (const box of dialog.querySelectorAll('[data-finding]')) box.onchange = () => update(box)
    update()
  }
}
async function newTask(retry, id = project?.error ? null : project?.id, text = '', selectedWorkflow) {
  const version = epoch
  const picker = dialog.open && $('#new-project')
  const local = id && await projectApi(id, 'workspace')
  if (version !== epoch || (picker && (!picker.isConnected || !dialog.open || picker.value !== id))) return
  if (id && id === project?.id) updateWorkspace(local)
  const owner = retry ? id + ' ' + task.runId : ''
  const saved = launches.get(owner) || (retry
    ? { goal: instructions(task), url: task.trace.githubSource?.url, workflow: task.workflowType }
    : { goal: '' })
  selectedWorkflow ||= saved.workflow
  popup(
    'New task',
    `<div class="content new-task">
    <div id="reference" aria-live="polite"></div>
    <label for="goal">Task goal</label>
    <textarea id="goal" autofocus>${esc(text || saved.goal)}</textarea>
    <div class="group">
      <div id="projectChoice">
        <label for="new-project">Project</label>
        <select id="new-project"></select>
      </div>
      <div id="workflowChoice">
        <div class="between"><label for="workflow">Workflow</label><span id="suggested" class="muted"></span></div>
        <select id="workflow"></select>
      </div>
    </div>
    <div id="checkout"></div>
    <div id="workflowFields">
      <dl id="destination"></dl>
      <p id="referenceHint" hidden></p>
      <details><summary>Workflow details</summary><dl id="plan"></dl><p id="taskHint"></p></details>
    </div>
  </div>`,
    'Start task',
    'launch',
  )
  const goal = $('#goal'), workflow = $('#workflow'), card = $('#reference'), submit = $('[data-action=launch]')
  let ws, original, manual, link, preview, launchKey
  function setWorkspace(next) {
    if (ws === next) return
    ws = next
    if (!ws) return
    manual = ws === local && ws.workflows.some((w) => w.name === selectedWorkflow)
    workflow.innerHTML = ws.workflows.map((w) => {
      const selected = manual ? selectedWorkflow === w.name : w.isDefault
      return `<option value="${esc(w.name)}" ${selected ? 'selected' : ''}>${esc(workflowType(w.name, w.type).label)}</option>`
    }).join('')
    original = workflow.value
  }
  setWorkspace(local)
  const choice = $('#new-project')
  choice.onchange = async () => {
    dialog.inert = true
    try {
      await newTask(false, choice.value, goal.value)
    } catch (error) {
      choice.value = id
      validate()
      showError(error)
    } finally {
      dialog.inert = false
    }
  }

  function plan() {
    const checkout = preview?.checkout
    $('label[for=goal]').textContent = link ? 'Instructions (optional)' : 'Task goal'
    $('#projectChoice').hidden = retry || !(link ? checkout : id)
    choice.disabled = !!link || projects.length < 2
    choice.innerHTML = projects.map((p) =>
      `<option value="${p.id}" ${p.error ? 'disabled' : ''}>${esc(projectLabel(projects, p))}</option>`,
    ).join('')
    choice.value = checkout?.id || id
    if (checkout && !choice.value) choice.add(new Option(checkout.path.split('/').at(-1), checkout.id, true, true))

    const info = $('#checkout')
    info.innerHTML = checkout ? `<code>${esc(checkout.path)}</code>` : ''
    const ready = ws && !ws.errors.length && (!link || preview)
    $('#workflowChoice').hidden = $('#workflowFields').hidden = !ready
    if (!ready) {
      goal.placeholder = link ? 'Add any requirements or constraints' : 'Paste a GitHub Issue or PR URL'
      submit.textContent = link?.pr ? 'Start review' : 'Start task'
      if (!link && ws?.errors.length) {
        info.innerHTML = `<p class="bad">${esc(ws.errors.join('\n'))}</p><p>Check the branch and configuration. Use Add project to initialize missing workflows.</p>${button('recheck-' + id, 'Recheck', '', 'link')}`
      } else if (checkout) {
        info.innerHTML += `<p role="status">${icon('spinner')} ${checkout.needsClone ? 'Cloning repository…' : 'Preparing project…'}</p>`
      } else if (!link) {
        info.textContent = 'A GitHub link selects the project automatically and clones the repository if needed.'
      }
      return validate()
    }
    if (checkout) info.innerHTML += '<p class="muted trust">Only run trusted workflows. Agents and checks use your permissions.</p>'
    const suggestion = !manual && link && suggestWorkflow(ws.workflows, link.pr, preview?.labels)
    if (!manual && (!link || preview || suggestion)) workflow.value = suggestion?.name || original
    $('#suggested').textContent = suggestion ? 'Suggested' : ''
    const flow = ws.workflows.find((w) => w.name === workflow.value)
    const review = reviewOnly(flow.stages)
    const pr = review && link?.pr
    goal.placeholder = link
      ? review ? 'What should reviewers focus on?' : 'Add any requirements or constraints'
      : 'Describe a task or paste a GitHub Issue or PR URL'
    submit.textContent = review ? 'Start review' : 'Start task'
    const destination = pr
      ? `PR #${link.number} · ${preview ? esc(preview.source.headRefOid.slice(0, 9)) : 'Awaiting preview'}`
      : `${esc(ws.branch)} · ${ws.baseSha.slice(0, 9)}`
    $('#destination').innerHTML = `<dt>${review ? 'Review target' : 'Target'}</dt><dd><code>${destination}</code></dd>`
    const hint = $('#referenceHint')
    hint.hidden = !link || link.pr === review
    hint.textContent = review
      ? 'Review local branch changes against this issue.'
      : 'Use this PR as a reference for changes in the local repository.'
    $('#taskHint').textContent = pr
      ? 'Review this PR in a separate worktree. Posting to GitHub requires confirmation.'
      : review
        ? 'Review committed changes on the current branch.'
        : 'Changes stay local until you approve the merge.'
    const stageSummary = (s) =>
      s.roles?.length
        ? s.roles
            .map((r) => `<span class="role">${esc(r.name)} ${runtimeLabel(r.runtime, r.model)}</span>`)
            .join('')
        : esc([...(s.checks || []), s.profile].filter(Boolean).join(', ') || 'No checks')
    $('#plan').innerHTML = flow.stages.map((s) => `<dt>${esc(title(s.name))}</dt><dd>${stageSummary(s)}</dd>`).join('')
    validate()
  }
  function validate() {
    launchKey = crypto.randomUUID()
    launches.set(owner, { goal: goal.value, url: link?.url, workflow: manual ? workflow.value : undefined })
    const another = githubLink(goal.value)
    const alert = $('#modal [role=alert]')
    alert.hidden = !(another && (link || githubLink(another.instructions)))
    alert.textContent = alert.hidden ? '' : 'Attach one GitHub link per task. Remove a link to continue.'
    submit.disabled = !ws || !!ws.errors.length || !!another || (link ? !preview : !goal.value.trim())
  }
  function renderCard(error) {
    card.innerHTML = link ? referenceCard(link, preview, error) : ''
    if (link) {
      $('#removeLink').onclick = () => {
        link = preview = null
        setWorkspace(local)
        renderCard()
        goal.focus()
        detect()
      }
      if (error) $('#retryLink').onclick = () => load(link)
    }
    plan()
  }
  async function load(candidate) {
    link = candidate
    renderCard()
    const active = () => dialog.open && goal.isConnected && link === candidate
    let result, next = local, error
    try {
      const body = { url: candidate.url }
      result = retry ? await projectApi(id, 'github-preview', body)
        : await requestApi('projects/github-preview', body)
      if (!active()) return
      const checkout = result.checkout
      const prepare = checkout && (!checkout.existing || checkout.needsInit)
      if (prepare) {
        preview = result
        setWorkspace(null)
        renderCard()
        const added = await requestApi('projects', {
          path: checkout.path, url: candidate.url, initialize: checkout.needsClone || checkout.needsInit,
        })
        if (!active()) return
        checkout.id = added.id
      }
      if (checkout && (prepare || checkout.id !== id || local.errors.length)) {
        next = await projectApi(checkout.id, 'workspace')
      }
      if (next.errors.length) throw new Error(next.errors.join('\n'))
    } catch (e) {
      error = e.message
    }
    if (!active()) return
    preview = error ? null : result
    if (preview) setWorkspace(next)
    renderCard(error)
  }
  function detect(event) {
    if (!dialog.open || !goal.isConnected) return
    const candidate = !link && githubLink(goal.value)
    // For typing, wait until the field changes so a partial number never becomes a reference.
    if (!candidate || githubLink(candidate.instructions) || (event?.inputType === 'insertText' && event.data?.length === 1)) return validate()
    goal.value = candidate.instructions
    load(candidate)
  }
  workflow.onchange = () => {
    manual = true
    plan()
  }
  goal.oninput = detect
  goal.onchange = detect
  submit.onclick = async (event) => {
    event.stopPropagation()
    const content = goal.closest('.new-task')
    const label = submit.textContent
    content.inert = submit.disabled = true
    const checkout = preview?.checkout
    const targetId = checkout?.id || id
    let started
    try {
      submit.textContent = link ? 'Checking GitHub…' : 'Starting…'
      started = await projectApi(targetId, 'runs', {
        branch: ws.branch, baseSha: ws.baseSha, workflowDigest: ws.workflowDigest,
        source: preview?.source, workflow: workflow.value, goal: goal.value.trim(),
      }, launchKey)
      launches.delete(owner)
      if (!dialog.open || !goal.isConnected) return
      if (checkout) await refresh(targetId, '', started.runId)
      else await selectTask(started.runId, targetId)
    } catch (e) {
      if (!dialog.open || !goal.isConnected) return
      content.inert = submit.disabled = false
      submit.textContent = label
      if (!started && link && e.status === 409) {
        preview = null
        renderCard(e.message)
        $('#retryLink').focus()
      } else showError(e)
    }
  }
  const savedLink = saved.url && githubLink(saved.url)
  if (savedLink) load(savedLink)
  else {
    plan()
    detect()
  }
}
function updateWorkspace(ws) {
  workspace = ws
  const adding = !addPanel.hidden
  const repo = $('#repo')
  repo.disabled = adding || !project
  repo.title = adding ? 'Add project' : project?.path || ''
  repo.innerHTML = adding ? icon('folder') + '<b>Add project</b>' : project
    ? icon('repo') + '<b>' + esc(project.name) + '</b><span class="slash">/</span>' +
      icon('branch') + '<span class="mono">' + esc(project.error ? 'Unavailable' : ws?.branch || 'No branch') + '</span>'
    : ''
}
function showError(e) {
  if (!dialog.open && $('#offline').textContent.startsWith(e.message)) return
  const alert = dialog.open ? $('#modal [role=alert]') : $('#error')
  alert.textContent = e.message
  alert.hidden = false
}
function taskRow(t, compact, pid) {
  const ref = t.githubSource
  const link = ref && githubLink(ref.url)
  const goal = esc(link ? `#${link.number} ${ref.title}` : t.goal)
  const owner = t.projectId && projects.find((p) => p.id === t.projectId)
  const name = owner ? esc(projectLabel(projects, owner)) + ' · ' : ''
  const details = `${name}${esc(source(t))} · ${esc(workflowType(t.workflowType, t.workflowKind).label)} · ${dateTime(new Date(t.startedAt))}`
  const [label, color] = state(t)
  const result = t.state === 'CANCELLED' ? 'canceled' : { good: 'ok', bad: 'reject', active: 'spinner', changes: 'comment' }[color]
  const status = result ? badge(compact ? '' : label, color, result) : `<span class="status ${color}">${label}</span>`
  const current = `data-project="${pid}" aria-current="${addPanel.hidden && project?.id === pid && task?.runId === t.runId}"`
  const row = button(
    'task-' + esc(t.runId),
    compact ? `${status}<b>${goal}</b>` : `<span><b>${goal}</b><small>${details}</small></span>${status}`,
    '',
    'taskRow',
    compact ? `${current} aria-label="${goal} · ${label}" title="${goal}&#10;${label} · ${details}"` : current,
  )
  const remove = compact && canDeleteTask(t)
    ? button('delete-' + esc(t.runId), '', 'trash', 'delete-task',
      `data-project="${pid}" aria-label="Delete task ${goal}" title="Delete task"`) : ''
  if (!link && !remove) return row
  const anchor = !link ? '' : compact
    ? `<a class="open-source" href="${esc(link.url)}" aria-label="Open ${esc(link.repo)} #${link.number} on GitHub" target="_blank" rel="noreferrer">${icon('external')}</a>`
    : sourceLink(link)
  return `<div class="linked-task">${row}${anchor}${remove}</div>`
}
function taskRows(list, compact = false, pid = project?.id) {
  return list.map((t) => taskRow(t, compact, t.projectId || pid)).join('') || '<div class="empty">No tasks yet.</div>'
}
function projectButton(p) {
  const n = p.runs.filter(running).length
  const count = p.error ? '<small class="bad">Unavailable</small>' : n ? `<small>${n} active</small>` : ''
  const active = addPanel.hidden && p.id === project?.id
  return button('project-' + p.id, `<b>${esc(projectLabel(projects, p))}</b>${count}`, 'repo', 'project-link',
    `title="${esc(p.path)}" aria-current="${active}"`)
}
function renderSidebar() {
  const add = button('add-project', 'Add project', 'folder', 'project-link', `aria-current="${!addPanel.hidden}"`)
  const suggest = suggestedPath && !projects.some((p) => p.path === suggestedPath)
    ? button('add-current', 'Add ' + esc(suggestedPath.split('/').at(-1)), 'plus', 'project-link', `title="${esc(suggestedPath)}"`) : ''
  const groups = projects.map((p) => {
    const label = projectButton(p)
    if (!p.runs.length) return label
    return `<details data-key="${p.id}" open>
      <summary data-action="fold-${p.id}">${label}${icon('chevron')}</summary>${taskRows(p.runs, true, p.id)}</details>`
  }).join('')
  $('#activeCount').textContent = projects.reduce((n, p) => n + p.runs.filter(running).length, 0) + ' active'
  patch($('#tasks'), add + suggest + groups)
}
function overview(message = '') {
  document.title = project.name + ' · spectl'
  const errors = project.error ? [project.error] : workspace.errors
  $('#main').innerHTML = `<section class="project-home">
    ${message ? `<div class="note good">${icon('ok')} ${esc(message)}</div>` : ''}
    <div class="between intro"><h1>${esc(project.name)}</h1>${button('remove-project', 'Remove project', '', 'quiet')}</div>
    <code>${esc(project.path)}</code>
    ${errors.length ? `<div class="note bad"><h2>${project.error ? 'Unavailable' : 'Workflow setup'}</h2>
      <p>${esc(errors.join(' '))}</p>${button('add-current', 'Check directory', 'folder', 'link', 'data-selected="true"')}</div>` :
      `<h2>Workflows</h2>${workspace.workflows.map((w) =>
        button('workflow-' + esc(w.name), `<b>${esc(workflowType(w.name, w.type).label)}</b>${w.isDefault ? '<small>Default</small>' : ''}<span>${icon('plus')} New task</span>`,
          'tree', 'workflow-row')).join('')}`}
    <h2>Recent tasks</h2><div id="recent">${taskRows(project.runs)}</div></section>`
}
function hideAdd() {
  addPanel.hidden = true
  addPanel.replaceChildren()
  $('#main').hidden = false
  updateWorkspace(workspace)
  renderSidebar()
}
function showAdd(initial) {
  ++epoch
  dialog.close()
  addPanel.hidden = false
  $('#main').hidden = true
  updateWorkspace(workspace)
  renderSidebar()
  const parent = project && !project.error && project.path.slice(0, project.path.lastIndexOf('/') + 1)
  addProjectForm(addPanel, initial || parent || '~/', requestApi, async (result) => {
    await refresh(result.id, result.initialized ? 'Created workflows.yaml and added missing role skills.' : '')
  }, project ? hideAdd : null)
}
function setTask(data) {
  const start = new Date(data.status.startedAt)
  const { workflowType: name, stages } = data.status
  // The initial reservation precedes the first snapshot of the workflow.
  const launch = running(data) && !stages.length ? workspace.workflows.find((w) => w.name === name) : null
  task = {
    ...data,
    ...data.status,
    workflow: workflowType(name, data.trace.workflowKind ?? launch?.type ?? (data.trace.followUp?.regression ? 'fixes' : undefined), launch?.stages ?? stages),
    diagnostics: runDiagnostics(data.status),
    start,
    at: Math.max(data.status.elapsedMs, running(data) ? Date.now() - start : 0) / 1000,
  }
  if (!task.workflow.tabs.includes(tab)) tab = 'graph'
  renderSidebar()
}
async function selectTask(runId, id = project.id, message = '') {
  const version = ++epoch
  const next = projects.find((p) => p.id === id)
  if (!next) return
  const [ws, data] = next.error ? [] : await Promise.all([
    projectApi(id, 'workspace'),
    runId && projectApi(id, 'runs/' + runId),
  ])
  if (version !== epoch) return
  ++epoch // Ignore any poll that started while the new project was loading.
  dialog.close()
  tab = 'graph'
  selected = ''
  reviewDiff = diff = draft = task = null
  project = next
  workspace = ws
  hideAdd()
  sessionStorage.setItem('spectl-project', id)
  sessionStorage.setItem('spectl-run', runId || '')
  if (!data) return overview(message)
  setTask(data)
  render()
}
async function refresh(preferred, message, runId) {
  const currentEpoch = preferred ? ++epoch : epoch
  const result = await requestApi('projects')
  if (currentEpoch !== epoch) return
  projects = result.projects
  suggestedPath = result.suggestedPath
  if (preferred) return selectTask(runId, preferred, message)
  if (!project && dialog.open) return
  const next = projects.find((p) => p.id === project?.id)
  if (!next) {
    if (!projects.length) {
      if (project) {
        ++epoch
        dialog.close()
        project = task = workspace = null
        $('#main').replaceChildren()
      }
      if (addPanel.hidden) showAdd(suggestedPath)
      return
    }
    const initial = initialSelection(projects, result.currentId, sessionStorage.getItem('spectl-project'), sessionStorage.getItem('spectl-run'))
    return selectTask(initial.runId, initial.id)
  }
  if (next.error !== project.error) return selectTask(null, next.id)
  const previous = task?.trace.followUp?.runId
  const checkPrevious = previous && project.runs.some((r) => r.runId === previous) && !next.runs.some((r) => r.runId === previous)
  project = next
  renderSidebar()
  if (!task) {
    const recent = $('#recent')
    if (recent) recent.innerHTML = taskRows(project.runs)
    return
  }
  const row = project.runs.find((r) => r.runId === task.runId)
  // Live output is transient and does not advance the stored task revision.
  const live = running(task) && tab !== 'changes' &&
    task.trace.activities.some((a) => a.endMs == null)
  if (live || !row || checkPrevious || row.revision > task.revision) {
    let data
    try {
      data = await api('runs/' + task.runId)
    } catch (e) {
      if (currentEpoch !== epoch) return
      // An older task can fall outside the recent list. Check its detail before closing it.
      if (!row && e.status === 409) return selectTask(null, project.id, 'Task removed from history.')
      throw e
    }
    if (currentEpoch !== epoch || data.revision < task.revision) return
    const oldCandidate = task.candidateSha
    setTask(data)
    if (tab === 'changes' && (task.candidateSha !== oldCandidate || (diff && task.branch !== diff.branch))) return loadDiff()
    render()
  } else if (running(task) && tab !== 'review') {
    task.at = Math.max(task.at, (Date.now() - task.start) / 1000)
    render()
  }
}
function connection(message = '') {
  const alert = $('#offline')
  if (alert.textContent !== message) alert.textContent = message
  alert.hidden = !message
}
async function poll() {
  try {
    await refresh()
    updated = new Date()
    connection()
  } catch (e) {
    $('#activeCount').textContent = 'Not updating'
    connection(e.message + (updated ? ' Last updated ' + clock(updated) + '.' : ''))
  }
  const streaming = tab !== 'changes' && task?.trace.activities.some((a) => a.liveChecks || a.liveCommands)
  setTimeout(poll, streaming ? 500 : running(task || {}) ? 1000 : 3000)
}
async function act(action, control) {
  if (action === 'history') {
    popup('All tasks', `<div class="project-list">${button('add-project', 'Add project', 'folder', 'project-link')}
      ${projects.map(projectButton).join('')}</div>${taskRows(recentTasks(projects))}`)
  } else if (action === 'add-project') showAdd(suggestedPath && !projects.some((p) => p.path === suggestedPath) ? suggestedPath : null)
  else if (action === 'add-current') showAdd(control.dataset.selected ? project.path : suggestedPath)
  else if (action === 'overview') await selectTask(null)
  else if (action.startsWith('project-')) await selectTask(null, action.slice(8))
  else if (action.startsWith('workflow-')) await newTask(false, project.id, '', action.slice(9))
  else if (action.startsWith('recheck-')) await newTask(false, action.slice(8))
  else if (action === 'remove-project') {
    popup('Remove ' + esc(project.name) + '?',
      `<div class="content"><code>${esc(project.path)}</code><p>Only the workspace entry will be removed. Files, task history and running tasks stay intact.</p></div>`,
      'Remove project', 'forget-' + project.id, true)
  } else if (action.startsWith('forget-')) {
    await projectApi(action.slice(7), 'remove', {})
    dialog.close()
    await refresh()
  } else if (action.startsWith('delete-')) {
    const owner = projects.find((p) => p.id === control.dataset.project)
    const run = owner?.runs.find((r) => r.runId === action.slice(7))
    if (!run || !canDeleteTask(run)) return
    target = { pid: owner.id, runId: run.runId, revision: run.revision }
    popup('Delete task?',
      `<div class="content delete-confirm">
        <strong>${esc(run.goal)}</strong>
        <small>${esc(projectLabel(projects, owner))} · ${dateTime(new Date(run.startedAt))}</small>
        <p>This permanently deletes the task and its reviews from Web and CLI history. Project files and Git commits stay intact.</p>
        ${pending(run) ? '<p>You will no longer be able to merge these changes from this task.</p>' : ''}
      </div>`, 'Delete task', 'confirm-delete', true)
  } else if (action === 'confirm-delete') {
    const { pid, runId, revision } = target
    await projectApi(pid, 'runs/' + runId + '/delete', { revision })
    dialog.close()
    ++epoch
    if (project?.id === pid && task?.runId === runId) await refresh(pid, 'Task deleted.')
    else await refresh()
  } else if (action === 'new' || action === 'retry') await newTask(action === 'retry')
  else if (action === 'close') dialog.close()
  else if (action.startsWith('task-')) await selectTask(action.slice(5), control.dataset.project)
  else if (action.startsWith('tab-')) {
    const name = action.slice(4)
    if (!task.workflow.tabs.includes(name)) return
    tab = name
    if (tab === 'changes') await loadDiff()
    else render()
  } else if (action.startsWith('pick-')) {
    selected = action.slice(5)
    render()
  } else if (action.startsWith('line-')) {
    const index = Number(action.slice(5))
    editLine(draft, index, diff.lines[index])
  } else if (action === 'ask-agent') {
    askAgent()
  } else if (action === 'sent-comments') {
    popup('Inline comments', `<div class="content">${commentList(task.trace.followUp.comments)}</div>`)
  } else if (action === 'compare-task') {
    const previous = diff
    const { patch } = await api('runs/' + task.runId + '/follow-up-diff')
    if (diff === previous && tab === 'changes') popup('Changes since previous task', `<div class="patch">${patchHtml(patch)}</div>`)
  } else if (action === 'github-comment' || action === 'github-approve') {
    githubReview(action === 'github-approve')
  } else if (action === 'post-github-review') {
    const body = $('#review-body')
    const content = dialog.querySelector('.github-review')
    const submit = dialog.querySelector('[data-action="post-github-review"]')
    const label = submit.textContent
    content.inert = true
    submit.textContent = 'Submitting…'
    try {
      await api('runs/' + task.runId + '/github-reviews', { ...target, body: body.value })
    } finally {
      content.inert = false
      submit.textContent = label
    }
    if (body.isConnected) dialog.close()
    await refresh()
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
    if (diff === selection && tab === 'changes') render()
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
  if (event.target.matches('#inspector [data-finding]')) {
    updateReviewSelection(event.target)
    return
  }
  if (event.target.id !== 'merge-branch') return
  diff.destination = diff.branches.find((b) => b.name === event.target.value)
  diff.rebaseError = ''
  render()
  $('#merge-branch')?.focus({ preventScroll: true })
})
document.addEventListener('click', async (event) => {
  const control = event.target.closest('button[data-action]')
  if (!control || control.disabled) return
  $('#error').hidden = true
  if (!control.closest('#tasks,.tabs')) control.disabled = true
  try {
    await act(control.dataset.action, control)
  } catch (e) {
    showError(e)
  } finally {
    control.disabled = false
  }
})
window.addEventListener('resize', () => {
  if (task && (tab === 'graph' || tab === 'timeline')) render()
})
$('.brand button').innerHTML = icon('plus')
$('#alerts button').innerHTML = icon('x')
$('#tools').innerHTML =
  button('history', 'All tasks', 'list', 'quiet') + button('new', 'New task', 'plus', 'btn primary')
poll()
