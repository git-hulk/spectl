import 'highlight.js/styles/github.css'
import 'diff2html/bundles/css/diff2html.min.css'
import './app.css'
import { api as requestApi } from './api.js'
import { githubLink, referenceCard, referenceToggle, suggestWorkflow } from './github.js'
import { descriptionBrief, referencePanel, remarks } from './reference.js'
import { $, agent, badge, button, clock, dateTime, empty, esc, glyphFor, icon, runtimeLabel, syncReviewFindings, title } from './ui.js'
import { highlight, output } from './output.js'
import { patch } from './patch.js'
import { canDeleteTask, changesRequested, current, firstView, isBugFix, makeLanes, pending, ready, reviewOnly, roundRecord, runDiagnostics, running, source, state, workflowType } from './lanes.js'
import { graph, interval, timeline } from './graph.js'
import { brief, diagnostic, failureOutput, finalAnswer, findingDetails, liveOutput, replayTable, responseDetails, reviewFindings, roundFailures, verificationSummary } from './evidence.js'
import { changedFiles, patchHtml, reviewFile } from './diff.js'
import { commentList, composer, editLine, feedbackRequest, written } from './feedback.js'
import { addProjectForm, initialSelection, linkedTask, projectLabel, recentTasks, taskLink } from './projects.js'
import { diffStat, plural, resultList, shortPath, taskResults } from './results.js'
import { inboxRow, searchTasks, taskFilters, taskTable, taskTitle } from './tasks.js'
import { runtimeList } from './runtimes.js'
import { pullRequestDraft, taskSummary, versionRow, versionToOpen } from './versions.js'

// The GitHub panel covers part of the task in a narrower window.
const besideTask = matchMedia('(min-width:1400px)')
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
  // How many versions there were when the user chose to go on with an older one.
  kept,
  // The state on GitHub of the pull request that this task opened, once it is known.
  prState,
  updated,
  github = { open: besideTask.matches && !localStorage.getItem('spectl-github-closed') },
  epoch = 0
const projectApi = (id, path, ...args) => requestApi('projects/' + id + '/' + path, ...args)
const api = (...args) => projectApi(project.id, ...args)
const addPanel = $('#add-project')
const listPanel = $('#all-tasks')
const runtimePanel = $('#runtimes')
const panels = [addPanel, listPanel, runtimePanel]
const search = { query: '', filter: 'all' }
const drafts = new Map()
const launches = new Map()
const reviews = (l, p) => task.trace.reviews.filter((v) => v.shard === l.shard?.id && v.round === p.round)

const views = {
  changes,
  review,
  graph: () => graph(task, lanes, selected, inspect),
  timeline: () => timeline(task, lanes, selected, inspect),
}

function viewChanges(label = 'View changes', style = 'btn') {
  return task.workflow.tabs.includes('changes') ? button('tab-changes', label, '', style) : ''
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

function renderGithub() {
  const ref = task?.trace.githubSource
  const panel = $('#github-panel')
  panel.hidden = !ref || !github.open || panelOpen()
  if (panel.hidden) return
  patch(panel, referencePanel(ref, task.trace.githubDetails, github))
  highlight(panel)
}
function readGithub() {
  const ref = task.trace.githubSource
  if (!github.open || !ref) return
  const request = github = { open: true }
  // Leave the task view alone in case someone is writing an inline comment.
  const show = () => { if (github === request) renderGithub() }
  api('github-preview', { url: ref.url })
    .then((latest) => { request.latest = latest })
    .catch((e) => { request.error = e.message })
    .then(show)
  api('runs/' + task.taskId + '/github-comments')
    .then((result) => { request.comments = remarks(result, ref.url) })
    .catch((e) => { request.commentsError = e.message })
    .then(show)
}

function render() {
  if (!task) return
  // The graph and timeline measure the space beside the panel.
  renderGithub()
  const active = document.activeElement
  const fromActionBar = active.closest('.action-bar')
  const details = [...document.querySelectorAll('#inspector details[open][id]')].map((d) => d.id)
  const previous = $('.live-output')
  const offset = previous && previous.scrollTop + previous.clientHeight < previous.scrollHeight - 1
    ? previous.scrollTop : null
  lanes = makeLanes(task)
  const [label, color, glyph] = state(taskSummary(task))
  const diagnostics = task.diagnostics.filter((d) => d.code !== 'REVIEW_REJECTED')
  const ref = task.trace.githubSource
  const link = ref && githubLink(ref.url)
  const heading = ref?.title || task.goal
  document.title = title(tab) + ' · ' + heading + ' · spectl'
  const controls =
    task.hostState === 'running'
      ? button('stop', 'Stop', 'stop')
      : ready(task) || task.delivery === 'rebasing'
        ? tab === 'changes' ? '' : viewChanges('View changes', 'btn primary')
        : running(task) ? ''
          : task.version === 1 ? button('retry', changesRequested(task) ? 'Review again' : 'Run again', 'redo')
            : task.versions.some((v) => running(v) || v.delivery === 'landed') ? '' : button('ask-again-' + task.runId, 'Ask again')
  patch($('#main'), `
    <header class="subject">
      <h1 tabindex="-1">${esc(heading)}</h1>
      ${controls ? `<div class="actions">${controls}</div>` : ''}
      ${ref && instructions(task) ? `<p class="task-instructions">${esc(instructions(task))}</p>` : ''}
      <div class="meta">
        ${badge(label, color, glyph)}
        ${button('overview', `${esc(projectLabel(projects, project))} / ${esc(task.branch)}`, '', 'link', 'title="Open project"')}
        ${link ? referenceToggle(link, github.open) : ''}
        <span>${esc(task.workflow.label)}</span>
        <span>${source(task)} <code>${esc(task.runId)}</code></span>
        <span>Base <code title="Original workflow base">${esc(task.baseGitSha.slice(0, 9))}</code></span>
        <span>Started <time>${dateTime(task.start)}</time></span>
      </div>
    </header>
    ${versionRow(task, task.candidateSha && !task.trace.rebase)}
    <div class="tabs" role="group" aria-label="Task views">
      ${Object.keys(views).filter((name) => task.workflow.tabs.includes(name)).map((name) =>
        button('tab-' + name, title(name), '', 'tab', name === tab ? 'aria-current="page"' : ''),
      ).join('')}
    </div>
    ${diagnostics.map((d) => diagnostic(d, task)).join('')}
    ${
      task.state === 'ERROR' && task.stages.every((s) => s.state === 'PENDING') && !task.trace.activities.length
        ? empty('Workflow could not start', 'No agents ran. Resolve the error above before starting a new task.', tab !== 'graph')
        : views[tab]()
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
    const landing = $(region + target) || $(target) || (fromActionBar && $('.action-bar')) || $('.tab[aria-current]')
    landing?.focus({ preventScroll: true })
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
    const reasons = [record?.blockingFindings, combined?.response?.failures, check?.response?.failures].find((list) => list?.length) ||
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
        ${roundFailures(reasons, check, combined)}</div>` : ''}
    </section>`
  }

  return `<div class="between"><div class="group"><h2>Round history</h2>
    <span class="sub role">${esc(lane.role)} ${agent(task, lane.stage, lane.role)}</span></div>
    ${task.candidateSha ? viewChanges() : ''}</div>${rounds.map(entry).join('')}`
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
  if (verdict) content += reviewFindings(task.runId, p.key, verdict.findings)
  if (failure) content += roundFailures([failure], p)
  else if (issue)
    content += `<div class="row finding">${prior}<span class="severity">${issue.severity}</span><strong>${output(issue.title, true)}</strong>
    <code class="file">${icon('file')}${esc(issue.file)}${issue.line ? ':' + issue.line : ''}</code></div>`
  else if (blocker) content += prior + output(failureSummary(blocker)) + failureOutput(blocker, p)
  const open = p.round
    ? button('tab-review', 'Open review')
    : ready(task)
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
    <div class="evidence"><div class="context-text">${content || esc(p.label || p.short)}</div>${open}</div>`
}
function reviewedPR() {
  return task.hostState === 'finished' && ['PASSED', 'FAST_FAIL'].includes(task.state) && task.trace.pullRequest
}

function actionBar(label, status, actions = '') {
  return status || actions ? `<div class="action-bar" role="group" aria-label="${label}" tabindex="-1">
    <div class="bar-status">${status}</div>${actions ? `<div class="bar-actions">${actions}</div>` : ''}</div>` : ''
}

function githubActions() {
  const pr = reviewedPR()
  if (!pr) return ''
  const approved = pr.reviews.some((r) => r.event === 'APPROVE')
  const latest = pr.reviews.at(-1)
  const objections = changesRequested(task)
  const comment = button('github-comment', 'Comment', '', 'btn' + (objections ? ' primary' : ''))
  const approve = approved ? '' : button('github-approve', 'Approve', '', 'btn' + (objections ? '' : ' primary'))
  const posted = latest ? `<a href="${esc(pr.url)}#pullrequestreview-${latest.id}" target="_blank" rel="noreferrer">View posted review</a>` : ''
  return actionBar('Review on GitHub', (approved ? badge('Approved on GitHub', 'good', 'ok') : '') + posted,
    objections ? approve + comment : comment + approve)
}

function updateReviewSelection(changed) {
  const comment = $('[data-action="github-comment"]')
  if (!comment) return []
  const findings = syncReviewFindings(reviewDiff, document.querySelectorAll('#inspector [data-finding]'), changed)
  comment.disabled = reviewDiff && reviewDiff.patch === undefined && !reviewDiff.error
  comment.textContent = 'Comment' + (findings.length ? ' (' + findings.length + ')' : '')
  return findings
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
  return `<article class="comment${blocking ? ' blocking' : ''}" data-key="${index}" data-thread="${index}">
    <div class="group">${author}<small>${location}</small>
      <small class="mini"><span class="severity${blocking ? '' : ' advisory'}">${esc(severity)}</span> ${blocking ? 'Blocking' : 'Advisory'}</small>${share}</div>
    <h4>${output(issue.title, true)}</h4>
    ${findingDetails(issue)}</article>`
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
    return `<div id="inspector" data-key="${viewKey(p)}" class="inspector" aria-live="polite">${inspect()}</div>`
  if (!shards.length) return empty('No reviews yet', 'Select a shard once implementation begins.')
  if (isBugFix(task))
    return `<div id="inspector" data-key="${viewKey(p)}" class="inspector" aria-live="polite">${fixHistory(p)}</div>`
  if (!l?.shard) {
    l = shards[0]
    p = l.last
    selected = p.key
  }
  const nav = shards.length < 2 ? '' : `<div class="segment-switch" role="group" aria-label="Choose a shard to review">${shards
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
    return results ? `<div class="review-note"><strong>${label}</strong><div>${results}</div></div>` : ''
  }
  const files = new Map()
  const notes = []
  const authors = new Map()
  for (const { role, verdict } of items) {
    const reviewer = task.stages.find((s) => s.kind === 'review' && s.roles.some((r) => r.name === role))
    const author = `<span class="role"><b>${esc(role)}</b> ${agent(task, reviewer, role)}</span>`
    authors.set(role, author)
    const approved = verdict.approved && !verdict.findings.some((f) => f.severity !== 'P3')
    const decision = approved ? badge('Approved', 'good', 'ok') : badge('Changes requested', 'changes', 'comment')
    const key = `review-${l.shard.id}-${p.round}-${role}`
    notes.push(`<div class="review-note" data-note="${esc(role)}"><div>${author}${decision}</div>
      <div>${finalAnswer(task.runId, verdict.verificationNote, key)}</div></div>`)
  }
  const issues = groupedFindings(items)
  for (const issue of issues) {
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
    notes.push(`<div class="review-note"><strong>Result</strong><div>${output(failureSummary(message))}
      ${failures.map((s) => failureOutput(s, check, integration)).join('')}</div></div>`)
  }
  const other = items.length ? feedback.filter((f) => !items.some((v) => f.includes('][' + v.role + ']'))) : []
  const results = taskResults(task, lanes, { shard: l.shard.id, round: p.round })
  const index = issues.length ? `<section class="index" aria-label="Findings"><p>${plural(issues.length, 'finding')}</p><ul>${issues.map((f) =>
    `<li>${button('thread-' + f.index, `<span class="severity${f.severity === 'P3' ? ' advisory' : ''}">${esc(f.severity)}</span>
      <span class="finding-title">${output(f.title, true)}</span><code>${esc(shortPath(f.file, 1))}${f.line ? ':' + esc(f.line) : ''}</code>`,
      '', 'index-row', `title="${esc(f.file)}${f.line ? ':' + esc(f.line) : ''}"`)}</li>`).join('')}</ul></section>` : ''
  const summary = l.stage.kind !== 'review' && !files.size && r?.implementSummary
    ? `<div class="review-note"><strong>Implementation</strong><div>${finalAnswer(task.runId, r.implementSummary, `implement-${l.shard.id}-${p.round}`)}</div></div>` : ''
  return `<section aria-label="Inline code review">${nav}
    <div id="inspector" data-key="${esc(task.runId + ' ' + l.shard.id + ' ' + p.round)}" aria-live="polite">
      ${l.shard.rounds.length > 1 || shards.length > 1 || p.round > 1 ? `<div class="between proof-header"><div class="group"><h2>${l.name}</h2>${roundStatus(l, p)}
        ${p.round !== l.last.round ? '<small>Past round</small>' : ''}</div>${roundButtons(l, p)}</div>` : ''}
      <div class="letter">${resultList(results, (s) => s.kind === 'review' ? authors.has(s.name) && 'note-' + esc(s.name) : s.part?.key && 'show-graph-' + s.part.key)}${index}</div>
      ${githubActions()}
      ${progress}
      ${turns.some((a) => a.kind === 'review') || items.length ? reviewCode(l.shard.id, p.round, files, items.length) : ''}
      <section class="notes" aria-label="Notes"><h2>Notes</h2>
        ${notes.join('')}${other.map((s) => `<div class="note">${output(s)}</div>`).join('')}
        ${summary}${reviewChecks('Verify', check, r?.verifySummary)}
        ${reviewChecks('Integration', integration, task.integratedVerify?.summary)}</section>
    </div></section>`
}

function nextUnsigned() {
  const next = recentTasks(projects).find((t) => pending(t) && t.runId !== task.taskId)
  return next ? button('task-' + esc(next.runId), 'Next: ' + esc(taskTitle(next)), '', 'link next', `data-project="${next.projectId}"`) : ''
}

function changes() {
  const results = resultList(taskResults(task, lanes), (s) =>
    s.part?.key && (s.kind === 'review' ? 'show-review-' : 'show-graph-') + s.part.key)
  const range = task.candidateSha && diff ? `<code title="${diff.baseSha} → ${diff.candidateSha}">${diff.baseSha.slice(0, 10)}..${diff.candidateSha.slice(0, 10)}</code>` : ''
  const letter = `<div class="letter">${results}${diff ? diffStat(diff.files, range) : ''}</div>`
  const bar = (status, actions) => actionBar('Merge', status, actions)

  if (!task.candidateSha) {
    const message = {
      applied: 'The CLI applied a patch to your checkout.',
      no_changes: 'The task made no code changes.',
      landed: 'The CLI merged the commits locally.',
    }[task.delivery] || (running(task)
      ? 'Changes will appear after the configured checks pass.'
      : 'This task has no retained commits.')
    return letter + bar(message)
  }
  const { versions, openedPullRequest: opened } = task
  const number = (v) => versions.indexOf(v) + 1
  const view = (v, label = 'View version ' + number(v), style = 'btn primary') => button('version-' + esc(v.runId), label, '', style)
  const busy = versions.find((v) => running(v) && v.runId !== task.runId)
  const merged = versions.find((v) => v.delivery === 'landed' && v.runId !== task.runId)
  const newer = versions.slice(Math.max(task.version, kept || 0))
  const better = newer.findLast(ready)
  const editable = ready(task) && !diff?.rebasing && !busy && !merged && !better && prState !== 'MERGED' &&
    task.stages.some((s) => s.kind === 'implement')
  const writing = editable && draft?.open
  const count = draft && written(draft).length
  const ask = editable ? button('ask-agent', `Ask agent<span id="comment-count">${count ? ' (' + count + ')' : ''}</span>`) : ''
  const compose = writing ? composer(draft, task.version) : ''
  if (diffError) return letter + bar('', writing ? '' : ask) + compose + `<div class="note bad"><p>${esc(diffError)}</p>${button('tab-changes', 'Retry', 'redo')}</div>`
  if (!diff) return letter + bar('Comparing the base and candidate commits…')
  let status = '', actions = '', note = '', hint = 'Hover over a line and choose the comment icon to leave a note for the agent.'
  if (task.delivery === 'rebasing' || diff.rebasing) {
    status = 'Rebasing and verifying…'
    note = '<div class="note" role="status">Replaying the reviewed commits and running integration checks in an isolated worktree…</div>'
  } else if (merged) {
    status = badge(`Version ${number(merged)} was merged.`, 'good', 'ok')
    actions = view(merged, undefined, 'btn')
  } else if (busy) {
    status = badge(`Agent is working on version ${number(busy)}. Version ${task.version} stays below.`, 'active', 'spinner')
    actions = view(busy, 'View progress', 'btn') + button('stop', 'Stop', 'stop')
  } else if (!ready(task)) {
    const [label, color, glyph] = state(task)
    status = badge(task.delivery === 'landed' ? 'Merged into local ' + esc(diff.branch) : label, color, glyph)
    if (task.delivery === 'landed') actions = nextUnsigned()
  } else if (newer.length && !better && prState !== 'MERGED') {
    const attempt = newer.at(-1)
    const [label, color, glyph] = state({ ...attempt, version: number(attempt) })
    status = badge(`${label}. Version ${task.version} is still ready.`, color, glyph)
    actions = button('ask-again-' + esc(attempt.runId), 'Ask again') + button('keep-version', 'Use version ' + task.version)
    if (attempt.state !== 'CANCELLED') note = `<div class="note ${color === 'muted' ? '' : 'bad'}">${attempt.failure ? `<p>${esc(brief(failureSummary(attempt.failure)))}</p>` : ''}
      ${view(attempt, changesRequested(attempt) ? 'Open review' : 'Open version ' + number(attempt), 'link')}</div>`
  } else if (better && better.runId !== opened?.runId && prState !== 'MERGED') {
    status = badge(`Version ${number(better)} is ready.`, 'good', 'ok')
    actions = button('keep-version', 'Use version ' + task.version) + view(better)
  } else if (opened && prState !== 'CLOSED') {
    const pushed = versions.find((v) => v.runId === opened.runId)
    const link = pullRequestLink(opened)
    if (pushed.runId === task.runId || prState === 'MERGED') {
      status = badge(link + (prState ? ' · ' + title(prState.toLowerCase()) : ''), 'good', 'ok')
      actions = ask
    } else {
      status = `<span>${link} has version ${number(pushed)}</span>`
      actions = number(pushed) > task.version ? view(pushed) : ask + button('update-pr', 'Update pull request', '', 'btn primary')
    }
  } else {
    [status, actions, note] = delivery()
    if (opened) hint = pullRequestLink(opened) + ' was closed on GitHub. ' + hint
    actions = ask + actions
  }
  return `${letter}${bar(status, writing ? '' : actions)}${compose}${note}
    ${editable ? `<div class="patch-hint">${hint}</div>` : ''}
    <div class="patch ${editable ? 'editable-patch' : ''}" data-key="${editable}">${diff.html}</div>`
}

const pullRequestLink = ({ url }) =>
  `<a href="${esc(url)}" target="_blank" rel="noreferrer">Pull request #${githubLink(url).number}</a>`

// Merging locally, and opening a pull request when the project is on GitHub.
function delivery() {
  const branch = diff.destination
  const github = workspace.githubRepo
  const local = github ? 'btn' : 'btn primary'
  const status = `<label class="merge-target" for="merge-branch"><span>Target branch</span>
      <select id="merge-branch" aria-label="Target branch">
        ${branch ? '' : '<option selected disabled>Choose a local branch</option>'}
        ${diff.branches.map((b) =>
          `<option value="${esc(b.name)}"${b === branch ? ' selected' : ''}${b.busy ? ' disabled' : ''}>${esc(b.name)}${b.busy ? ' (in another worktree)' : b.current ? ' (current)' : ''}</option>`,
        ).join('')}
      </select></label>`
  let action = button('tab-changes', 'Recheck', 'redo'), note = ''
  if (!branch || branch.busy) {
    note = '<div class="note">Choose an available local branch to merge into.</div>'
  } else if (branch.headSha !== diff.baseSha) {
    action = button('rebase', 'Rebase &amp; Verify', '', local)
    note = `<div class="note">${esc(branch.name)} is at <code>${branch.headSha.slice(0, 10)}</code>. Replay these changes there and run only verification before merging${github ? ' locally' : ''}.</div>`
  } else if (branch.current && !diff.clean) {
    note = '<div class="note bad">Commit or stash local changes before merging into the current branch.</div>'
  } else {
    action = button('merge', github ? 'Merge locally' : 'Merge into ' + esc(branch.name), '', local)
  }
  if (diff.rebaseError)
    note = `<div class="note bad" role="alert"><p>${esc(failureSummary(diff.rebaseError))}</p>${failureOutput(diff.rebaseError)}${button('tab-changes', 'Recheck', 'redo', 'link')}</div>`
  return [status, action + (github ? button('create-pr', 'Create pull request', '', 'btn primary') : ''), note]
}

function ownDraft() {
  const owner = project.id + ' ' + task.runId
  const saved = drafts.get(owner)
  if (saved?.candidateSha === task.candidateSha) return saved
  const fresh = { candidateSha: task.candidateSha, comments: new Map(), message: '', key: crypto.randomUUID() }
  drafts.set(owner, fresh)
  return fresh
}

async function loadDiff() {
  const version = epoch
  const runId = task.runId
  draft = ownDraft()
  const previous = diff?.candidateSha === task.candidateSha ? diff?.destination?.name : null
  diff = null
  diffError = ''
  render()
  if (!task.candidateSha) return
  if (task.openedPullRequest) readPullRequest()
  try {
    const data = await api('runs/' + runId + '/changes')
    if (version !== epoch || task.runId !== runId || tab !== 'changes' || task.candidateSha !== data.candidateSha) return
    const lines = []
    diff = {
      ...data,
      lines,
      files: changedFiles(data.patch),
      destination: data.branches.find((b) => b.name === (previous || data.branch)),
      html: patchHtml(data.patch, { lines: ready(task) ? lines : null }),
    }
  } catch (e) {
    if (version === epoch && task.runId === runId) diffError = e.message
  }
  render()
}

// The bar works without this state, so a failed read stays quiet. Pushing reads it again.
async function readPullRequest() {
  const { taskId, runId } = task
  const preview = await api('runs/' + runId + '/pull-request').catch(() => null)
  if (!preview || task?.taskId !== taskId || !task.openedPullRequest) return
  prState = preview.state
  if (tab === 'changes') render()
}

const dialog = $('#modal')
let target
function popup(title, html, confirm = '', action = '', danger = false) {
  dialog.innerHTML = `<div class="between dialog-head"><h2 id="dialogTitle">${title}</h2>${button('close', icon('x'), '', 'icon-btn', 'aria-label="Close"')}</div>
    ${html}<p role="alert" hidden></p>${action ? `<footer>${button('close', 'Cancel')}${button(action, confirm, '', 'btn ' + (danger ? 'danger' : 'primary'))}</footer>` : ''}`
  dialog.showModal()
}
function openComposer() {
  draft.open = true
  render()
  $('#agent-message')?.focus()
}
async function sendFeedback() {
  const sent = draft
  const owner = project.id + ' ' + task.runId
  const request = feedbackRequest(task, sent, workspace.workflowDigest)
  sent.error = request.goal || request.followUp.comments.length ? '' : 'Enter a message first.'
  if (sent.error) return openComposer()
  sent.sending = true
  render()
  try {
    await api('runs', request, sent.key)
    drafts.delete(owner)
    await refresh()
    if (draft === sent) draft = ownDraft()
  } catch (e) {
    sent.error = e.message
  } finally {
    sent.sending = false
    if (task && tab === 'changes') render()
  }
}
async function askAgain(runId) {
  const { trace, status } = await api('runs/' + runId)
  const { followUp } = trace
  if (tab !== 'changes' || task.runId !== followUp.runId) await selectVersion(followUp.runId, 'changes')
  if (task.runId !== followUp.runId || !diff) return
  kept = task.versions.length
  if (!draft.message && !draft.comments.size) {
    draft.message = status.goal
    for (const c of followUp.comments) {
      const index = diff.lines.findIndex((l) => l.path === c.path && l.line === c.line && l.side === c.side)
      if (index < 0) draft.message += `\n${c.path}:${c.line}: ${c.body}`
      else draft.comments.set(index, { ...c })
    }
  }
  openComposer()
}
async function pullRequestForm(update) {
  const { runId, candidateSha } = task
  const path = 'runs/' + runId + '/pull-request'
  const checks = taskResults(task, lanes).filter((s) => s.kind === 'verify' && s.result[0] === 'Passed').map((s) => s.name).join(', ')
  const text = update ? { title: brief(task.request.split('\n')[0]) } : pullRequestDraft(task, checks, workspace.githubRepo)
  const sum = (key) => diff.files.reduce((n, f) => n + f[key], 0)
  popup(update ? 'Update pull request' : 'Create pull request', `<div class="content pull-request">
    <p id="pr-target" aria-live="polite">${icon('spinner')} Reading GitHub…</p>
    <div id="pr-unpushed"></div>
    ${update ? '' : `<label for="pr-branch">Branch</label>
      <input id="pr-branch" autocomplete="off" spellcheck="false" value="${esc(text.branch)}">`}
    <label for="pr-title">${update ? 'Commit message' : 'Title'}</label>
    <input id="pr-title" autocomplete="off" maxlength="256" value="${esc(text.title)}" autofocus>
    ${update ? `<p class="muted">Adds version ${task.version} as one commit. The commits already on GitHub stay as they are.</p>` : `
      <label for="pr-body">Description</label><textarea id="pr-body">${esc(text.body)}</textarea>
      <label class="check"><input type="checkbox" id="pr-draft">Open as draft</label>
      <p class="muted">1 commit · ${plural(diff.files.length, 'file')} changed <span class="good">+${sum('added')}</span> <span class="bad">−${sum('deleted')}</span></p>`}
    </div>`, update ? 'Push update' : 'Push and create', 'push-version')
  const heading = $('#pr-title'), content = dialog.querySelector('.pull-request')
  const submit = dialog.querySelector('[data-action="push-version"]')
  const active = () => dialog.open && heading.isConnected
  let preview
  submit.disabled = true
  submit.onclick = async (event) => {
    event.stopPropagation()
    const branch = $('#pr-branch')?.value.trim()
    if (!heading.value.trim() || branch === '') return showError(new Error(update ? 'Enter a commit message.' : 'Enter a branch and a title.'))
    dialog.querySelector('[role=alert]').hidden = true
    content.inert = submit.disabled = true
    const label = submit.textContent
    submit.textContent = 'Pushing…'
    try {
      await api(path, {
        candidateSha, title: heading.value.trim(), body: $('#pr-body')?.value.trim() || '',
        open: update ? undefined : { branch, base: preview.base, draft: $('#pr-draft').checked },
      })
      if (active()) dialog.close()
      if (task?.runId === runId) prState = 'OPEN'
      $('#notice').textContent = update ? 'Pull request updated.' : 'Pull request opened.'
      await refresh()
    } catch (e) {
      content.inert = submit.disabled = false
      submit.textContent = label
      showError(e)
    }
  }
  try {
    preview = await api(path)
    if (!active()) return
    if (update ? preview.state !== 'OPEN' : !preview.base) {
      prState = preview.state
      render()
      throw new Error(`The pull request is ${preview.state.toLowerCase()} on GitHub.`)
    }
  } catch (e) {
    if (!active()) return
    $('#pr-target').hidden = true
    return showError(e)
  }
  const to = update ? 'branch <code>' + esc(task.openedPullRequest.branch) : 'into <code>' + esc(preview.base)
  $('#pr-target').innerHTML = `<code>${esc(preview.repo)}</code> · ${to}</code> · as <code>${esc(preview.account)}</code>`
  const { unpushed = [] } = preview
  if (unpushed.length) $('#pr-unpushed').innerHTML = `<div class="note">
    <p>${plural(unpushed.length, 'local commit')} not in <code>${esc(preview.base)}</code> on GitHub will also be part of this pull request.</p>
    <ul>${unpushed.map((c) => `<li><code>${esc(c.sha)}</code> ${esc(c.subject)}</li>`).join('')}</ul></div>`
  submit.disabled = false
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
        <span><small>${where} · ${location(f)} · ${esc(f.roles.join(', '))}</small>
          <span class="review-heading">${output(workspace.reviewLabels[f.severity], true)}<strong>${output(f.title, true)}</strong></span></span></label>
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
  if (id && id === project?.id) workspace = local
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
        info.innerHTML = `<p class="bad">${esc(ws.errors.join('\n'))}</p><p>Check the branch and <code>workflows.yaml</code>.</p>${button('recheck-' + id, 'Recheck', '', 'link')}`
      } else if (checkout) {
        info.innerHTML += `<p role="status">${icon('spinner')} ${checkout.needsClone ? 'Cloning and preparing project…' : checkout.needsInit ? 'Analyzing project…' : 'Preparing project…'}</p>`
      } else if (!link) {
        info.textContent = 'A GitHub link selects or clones the project. If workflows.yaml is missing, a read-only agent will look for verification commands.'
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
    const expanded = card.querySelector('.description>details')?.open
    card.innerHTML = link ? referenceCard(link, preview, error) + (preview && !error ? descriptionBrief(preview.body) : '') : ''
    const brief = card.querySelector('.preview')
    if (brief) {
      const full = brief.nextElementSibling
      if (brief.scrollHeight <= brief.clientHeight) full.remove()
      else full.open = !!expanded
      highlight(card)
    }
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
function showError(e) {
  if (!dialog.open && $('#offline').textContent.startsWith(e.message)) return
  const alert = dialog.open ? $('#modal [role=alert]') : $('#error')
  alert.textContent = e.message
  alert.hidden = false
}
const projectName = (t) => {
  const owner = projects.find((p) => p.id === t.projectId)
  return owner ? projectLabel(projects, owner) : ''
}
const panelOpen = () => panels.some((panel) => !panel.hidden)

function renderSidebar() {
  const row = (t, pid, label) => inboxRow(t, pid, !panelOpen() && project?.id === pid && task?.taskId === t.runId, label)
  const unsigned = recentTasks(projects).filter(pending)
  const suggest = suggestedPath && !projects.some((p) => p.path === suggestedPath)
    ? button('add-current', 'Add ' + esc(suggestedPath.split('/').at(-1)), 'plus', 'rail-link', `title="${esc(suggestedPath)}"`) : ''
  const groups = projects.map((p) => {
    const rest = p.runs.filter((t) => !pending(t))
    const n = p.runs.filter(running).length
    const count = p.error ? `<small>${badge('Unavailable', 'bad', 'reject')}</small>` : n ? `<small>${n} active</small>` : ''
    const current = !panelOpen() && p.id === project?.id && !task
    const label = button('project-' + p.id, `<b>${esc(projectLabel(projects, p))}</b>${count}`, '', 'project-link',
      `title="${esc(p.path)}" aria-current="${current}"`)
    if (!rest.length) return `<div class="mailbox" data-key="${p.id}">${label}</div>`
    return `<details class="mailbox" data-key="${p.id}" open>
      <summary data-action="fold-${p.id}">${label}${icon('chevron')}</summary>${rest.map((t) => row(t, p.id)).join('')}</details>`
  }).join('')
  $('#activeCount').textContent = projects.reduce((n, p) => n + p.runs.filter(running).length, 0) + ' active'
  $('#tools [data-action=history]').setAttribute('aria-current', !listPanel.hidden)
  $('#rail-foot [data-action=runtimes]').setAttribute('aria-current', !runtimePanel.hidden)
  patch($('#tasks'), `
    ${unsigned.length ? `<section class="mailbox" data-key="unsigned"><h2>Awaiting sign-off <span>${unsigned.length}</span></h2>
      ${unsigned.map((t) => row(t, t.projectId, projectName(t))).join('')}</section>` : ''}
    ${groups}${suggest}
    ${button('add-project', 'Add project', 'plus', 'rail-link', `aria-current="${!addPanel.hidden}"`)}`)
}
function projectTasks() {
  return project.runs.map((t) => ({ ...t, projectId: project.id }))
}
function overview(message = '', missing = false) {
  document.title = project.name + ' · spectl'
  renderGithub()
  const errors = project.error ? [project.error] : workspace.errors
  $('#main').innerHTML = `
    ${message ? `<div class="note ${missing ? '' : 'good'}" role="status">${missing ? '' : icon('ok')}${esc(message)}</div>` : ''}
    <header class="subject"><h1 tabindex="-1">${esc(project.name)}</h1>
      <div class="actions">${button('remove-project', 'Remove project', '', 'link danger-link')}</div>
      <div class="meta"><code>${esc(project.path)}</code>${project.error ? '' : `<span>Branch <code>${esc(workspace.branch || 'none')}</code></span>`}</div></header>
    ${errors.length ? `<div class="note bad"><h2>${project.error ? 'Unavailable' : 'Workflow setup'}</h2>
      <p>${esc(errors.join(' '))}</p>${button('add-current', 'Check directory', '', 'btn', 'data-selected="true"')}</div>` :
      `<section class="section"><h2>Workflows</h2><ul class="workflows">${workspace.workflows.map((w) =>
        `<li>${button('workflow-' + esc(w.name), `<b>${esc(workflowType(w.name, w.type).label)}</b>
          <span class="stages">${w.stages.map((s) => esc(title(s.name))).join(' → ')}</span><small>${w.isDefault ? 'Default' : ''}</small><span class="start">New task</span>`,
          '', 'workflow-row')}</li>`).join('')}</ul></section>`}
    <section class="section"><h2>Recent tasks</h2><div id="recent">${taskTable(projectTasks(), () => '')}</div></section>`
}
function openPanel(panel) {
  ++epoch
  dialog.close()
  for (const p of panels) p.hidden = p !== panel
  $('#main').hidden = true
  renderGithub()
  renderSidebar()
  scrollTo(0, 0)
}
function closePanels() {
  const measured = !$('#main').hidden
  const focused = panels.some((panel) => panel.contains(document.activeElement))
  for (const panel of panels) panel.hidden = true
  addPanel.replaceChildren()
  $('#main').hidden = false
  renderSidebar()
  // The graph and timeline measure the page, so draw them again once it is visible.
  if (!measured && task) render()
  if (focused) focusHeading()
  return focused
}
function focusHeading() {
  $('#main h1')?.focus({ preventScroll: true })
}
function showAdd(initial) {
  openPanel(addPanel)
  document.title = 'Add project · spectl'
  const parent = project && !project.error && project.path.slice(0, project.path.lastIndexOf('/') + 1)
  addProjectForm(addPanel, initial || parent || '~/', requestApi, async (result) => {
    await refresh(result.id, result.initialized ? 'Created workflows.yaml and added missing role skills.' : '')
  }, project ? closePanels : null)
}
function renderTasks() {
  if (listPanel.hidden) return
  const found = searchTasks(recentTasks(projects), search.query, projectName)
  const [, , matches] = taskFilters.find(([name]) => name === search.filter)
  patch($('#task-filters'), taskFilters.map(([name, label, test]) => {
    const n = found.filter(test).length
    return button('filter-' + name, `${label} <span>${n}</span>`, '', 'filter', `aria-pressed="${name === search.filter}"`)
  }).join(''))
  const blank = search.query || search.filter !== 'all' ? 'No tasks match.' : 'No tasks yet.'
  patch($('#task-results'), taskTable(found.filter(matches), projects.length > 1 ? projectName : () => '', blank))
  patch($('#project-index'), projects.map((p) => `<li data-key="${p.id}">${button('project-' + p.id,
    `<b>${esc(p.name)}</b><code>${esc(p.path)}</code><small>${p.error ? badge('Unavailable', 'bad', 'reject') : plural(p.runs.length, 'task')}</small>`, '', 'workflow-row')}</li>`).join(''))
}
function showTasks() {
  openPanel(listPanel)
  document.title = 'All tasks · spectl'
  listPanel.innerHTML = `<header class="subject"><h1 id="all-tasks-title">All tasks</h1></header>
    <div class="task-search"><label for="task-query" class="sr">Search tasks</label>
      <input id="task-query" type="search" autocomplete="off" spellcheck="false" placeholder="Search by title, project, workflow or run ID" value="${esc(search.query)}"></div>
    <div id="task-filters" class="filters" role="group" aria-label="Filter by status"></div>
    <div id="task-results" aria-live="polite"></div>
    <section class="section"><div class="between"><h2>Projects</h2>${button('add-project', 'Add project')}</div><ul id="project-index" class="workflows"></ul></section>`
  $('#task-query').oninput = (event) => {
    search.query = event.target.value
    renderTasks()
  }
  renderTasks()
}
async function checkRuntimes() {
  const results = $('#runtime-results')
  try {
    patch(results, runtimeList(await requestApi('runtimes')))
  } catch (e) {
    patch(results, `<p class="note bad">${esc(e.message)}</p>`)
  }
}
function showRuntimes() {
  openPanel(runtimePanel)
  document.title = 'Runtimes · spectl'
  runtimePanel.innerHTML = `<header class="subject"><h1 id="runtimes-title">Runtimes</h1>
      <div class="actions">${button('check-runtimes', 'Check again', 'redo')}</div></header>
    <div id="runtime-results" aria-live="polite"><p class="no-tasks">Checking runtimes…</p></div>`
  checkRuntimes()
}
function setTask(data) {
  const start = new Date(data.status.startedAt)
  const { workflowType: name, stages } = data.status
  // The initial reservation precedes the first snapshot of the workflow.
  const launch = running(data) && !stages.length ? workspace.workflows.find((w) => w.name === name) : null
  const { versions } = data
  const { openedPullRequest } = data.trace
  const index = versions.findIndex((v) => v.runId === data.status.runId)
  task = {
    ...data,
    ...data.status,
    goal: versions[0].goal,
    request: data.status.goal,
    version: index + 1,
    openedPullRequest,
    workflow: workflowType(name, data.trace.workflowKind ?? launch?.type ?? (data.trace.followUp?.regression ? 'fixes' : undefined), launch?.stages ?? stages),
    diagnostics: runDiagnostics(data.status),
    start,
    at: Math.max(data.status.elapsedMs, running(data) ? Date.now() - start : 0) / 1000,
  }
  if (!task.workflow.tabs.includes(tab)) tab = 'graph'
  renderSidebar()
}
async function selectTask(taskId, id = project.id, message = '', missing = false) {
  const version = ++epoch
  const next = projects.find((p) => p.id === id)
  if (!next) return
  const [ws, first] = next.error ? [] : await Promise.all([
    projectApi(id, 'workspace'),
    taskId && projectApi(id, 'runs/' + taskId),
  ])
  let data = first
  if (first && first.taskId === taskId) {
    const { runId } = versionToOpen(first.versions)
    if (runId !== taskId) data = await projectApi(id, 'runs/' + runId)
  }
  if (version !== epoch) return
  ++epoch // Ignore any poll that started while the new project was loading.
  dialog.close()
  reviewDiff = diff = draft = task = kept = prState = null
  github = { open: github.open }
  project = next
  workspace = ws
  const focused = closePanels()
  history.replaceState(null, '', taskLink(id, data?.taskId))
  scrollTo(0, 0)
  if (!data) overview(message, missing)
  else {
    setTask(data)
    readGithub()
    await showTask(firstView(task))
  }
  if (focused) focusHeading()
}
async function selectVersion(runId, view) {
  const version = ++epoch
  const data = await api('runs/' + runId)
  if (version !== epoch) return
  ++epoch
  reviewDiff = diff = draft = kept = null
  setTask(data)
  scrollTo(0, 0)
  // Stay on the same view, except on Changes when this version has none.
  await showTask(view || (tab === 'changes' && !task.candidateSha ? firstView(task) : tab))
}
async function showTask(view) {
  selected = ''
  tab = view
  if (tab === 'changes') await loadDiff()
  else render()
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
      // Runtimes can be checked before the first project is added.
      if (addPanel.hidden && runtimePanel.hidden) showAdd(suggestedPath)
      return
    }
    const link = project ? {} : linkedTask(location.search)
    const { id, runId } = initialSelection(projects, result.currentId, link)
    if (link.id && link.id !== id) return selectTask(null, id, 'The linked project is not in this workspace.', true)
    try {
      return await selectTask(runId, id)
    } catch (e) {
      // The link can point to a task older than the listed ones, so only a failed read proves it is gone.
      if (e.status !== 409 || recentTasks(projects).some((r) => r.projectId === id && r.runId === runId)) throw e
      return selectTask(null, id, 'The linked task is not in this project’s history.', true)
    }
  }
  if (next.error !== project.error) return selectTask(null, next.id)
  project = next
  renderSidebar()
  renderTasks()
  if (!task) {
    const recent = $('#recent')
    if (recent) patch(recent, taskTable(projectTasks(), () => ''))
    return
  }
  const row = project.runs.find((r) => r.runId === task.taskId)
  // Live output is transient and does not advance the stored task revision.
  const live = running(task) && tab !== 'changes' &&
    task.trace.activities.some((a) => a.endMs == null)
  if (live || !row || row.revision > task.taskRevision) {
    let data
    try {
      data = await api('runs/' + task.runId)
    } catch (e) {
      if (currentEpoch !== epoch) return
      // An older task can fall outside the recent list. Check its detail before closing it.
      if (!row && e.status === 409) return selectTask(null, project.id, 'Task removed from history.')
      throw e
    }
    if (currentEpoch !== epoch || data.taskRevision < task.taskRevision) return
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
  const jump = /^(file|thread|note)-(.+)$/.exec(action)
  if (jump) {
    const place = $(`#main [data-${jump[1]}="${CSS.escape(jump[2])}"]`)
    place?.setAttribute('tabindex', '-1')
    place?.scrollIntoView({ block: 'start' })
    place?.focus({ preventScroll: true })
  } else if (action === 'history') showTasks()
  else if (action === 'runtimes') showRuntimes()
  else if (action === 'check-runtimes') await checkRuntimes()
  else if (action.startsWith('filter-')) {
    search.filter = action.slice(7)
    renderTasks()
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
        <strong>${esc(taskTitle(run))}</strong>
        <small>${esc(projectLabel(projects, owner))} · ${dateTime(new Date(run.startedAt))}</small>
        <p>This permanently deletes the task${run.version > 1 ? ', all its versions' : ''} and its reviews from Web and CLI history. Project files and Git commits stay intact.</p>
        ${pending(run) ? '<p>You will no longer be able to merge these changes from this task.</p>' : ''}
      </div>`, 'Delete task', 'confirm-delete', true)
  } else if (action === 'confirm-delete') {
    const { pid, runId, revision } = target
    await projectApi(pid, 'runs/' + runId + '/delete', { revision })
    dialog.close()
    ++epoch
    if (project?.id === pid && task?.taskId === runId) await refresh(pid, 'Task deleted.')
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
  } else if (action.startsWith('show-')) {
    const [, name, key] = /^show-(\w+?)-(.+)$/.exec(action)
    tab = name
    selected = key
    render()
    scrollTo(0, 0)
  } else if (action.startsWith('pick-')) {
    selected = action.slice(5)
    render()
  } else if (action.startsWith('line-')) {
    const index = Number(action.slice(5))
    editLine(draft, index, diff.lines[index])
  } else if (action === 'ask-agent') openComposer()
  else if (action === 'close-composer') {
    draft.open = false
    draft.error = ''
    render()
    $('[data-action="ask-agent"]')?.focus()
  } else if (action === 'send-feedback') await sendFeedback()
  else if (action.startsWith('ask-again-')) await askAgain(action.slice(10))
  else if (action.startsWith('version-')) await selectVersion(action.slice(8))
  else if (action === 'keep-version') {
    kept = task.versions.length
    render()
  } else if (action === 'create-pr' || action === 'update-pr') {
    await pullRequestForm(action === 'update-pr')
  } else if (action === 'sent-comments') {
    popup('Inline comments', `<div class="content">${commentList(task.trace.followUp.comments)}</div>`)
  } else if (action === 'compare-version') {
    const { runId, version, versions, trace } = task
    const { patch } = await api('runs/' + runId + '/follow-up-diff')
    const previous = versions.findIndex((v) => v.runId === trace.followUp.runId) + 1
    if (task?.runId === runId) popup(`Changes from version ${previous} to version ${version}`, `<div class="patch">${patchHtml(patch)}</div>`)
  } else if (action === 'github') {
    github = { open: !github.open }
    if (besideTask.matches) {
      if (github.open) localStorage.removeItem('spectl-github-closed')
      else localStorage.setItem('spectl-github-closed', 'true')
    }
    readGithub()
    render()
    if (!github.open) $('#main [data-action=github]').focus({ preventScroll: true })
  } else if (action === 'github-version') {
    github.showLatest = !github.showLatest
    renderGithub()
  } else if (action === 'github-retry') {
    readGithub()
    renderGithub()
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
    const index = task.versions.findIndex(running)
    target = { runId: task.versions[index].runId }
    popup(
      index ? `Stop version ${index + 1}?` : 'Stop this task?',
      `<div class="content"><p>Running agents will stop. Temporary worktrees will be removed. ${index ? 'Earlier versions' : 'Completed reviews'} will remain available.</p></div>`,
      index ? 'Stop version ' + (index + 1) : 'Stop task',
      'cancel',
      true,
    )
  } else if (action === 'cancel') {
    await api('runs/' + target.runId + '/cancellations', {})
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
      `<div class="content"><p>Fast-forward this local branch to the reviewed commit. ${target.targetCurrent ? 'Your working tree will update.' : 'Your current checkout will stay unchanged.'} The commits stay as reviewed. Nothing will be pushed.</p>
      <dl><dt>Base</dt><dd><code>${target.baseSha}</code></dd><dt>Candidate</dt><dd><code>${target.candidateSha}</code></dd></dl></div>`,
      'Confirm merge',
      'land',
    )
  } else if (action === 'land') {
    await api('runs/' + task.runId + '/landings', target)
    dialog.close()
    await refresh()
    $('#notice').textContent = 'Merged into local ' + target.targetBranch + '.'
    workspace = await api('workspace')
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
document.addEventListener('input', (event) => {
  if (event.target.id === 'agent-message') {
    draft.message = event.target.value
    draft.key = crypto.randomUUID()
  }
  if (draft?.error && event.target.closest('.composer,.draft-comment')) {
    draft.error = ''
    render()
  }
})
document.addEventListener('click', async (event) => {
  const control = event.target.closest('button[data-action]')
  if (!control || control.disabled) return
  $('#error').hidden = true
  if (!control.closest('#tasks,.tabs,.filters')) control.disabled = true
  try {
    await act(control.dataset.action, control)
  } catch (e) {
    showError(e)
  } finally {
    control.disabled = false
  }
})
$('#github-panel').onkeydown = (event) => {
  if (event.key === 'Escape') act('github')
}
// Sticky rows sit below any alert.
new ResizeObserver(([entry]) => {
  document.documentElement.style.setProperty('--top', entry.contentRect.height + 'px')
}).observe($('#alerts'))
window.addEventListener('resize', () => {
  if (task && (tab === 'graph' || tab === 'timeline')) render()
})
$('#alerts button').innerHTML = icon('x')
$('#tools').innerHTML = button('new', 'New task') + button('history', 'All tasks', '', 'rail-link')
$('#rail-foot').innerHTML = button('runtimes', 'Runtimes', 'terminal', 'rail-link')
poll()
