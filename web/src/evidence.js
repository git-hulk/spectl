import { badge, esc, icon, title } from './ui.js'
import { output, printedLanguage, syntax } from './output.js'

function runtimeCommand(args) {
  const quote = (arg) => /^[\w@%+=:,./-]+$/.test(arg) ? arg : "'" + arg.replaceAll("'", "'\\''") + "'"
  return args?.map(quote).join(' ')
}
function commandText({ output, stdout, stderr }) {
  if (output != null) return output
  if (stdout == null || stderr == null) return stdout ?? stderr
  const separator = stdout && stderr && !stdout.endsWith('\n') ? '\n' : ''
  return stdout + separator + stderr
}
export function liveOutput(runId, ...parts) {
  for (const p of parts.reverse()) {
    if (p?.type !== 'live') continue
    const commands = p.liveChecks || p.liveCommands || []
    const index = commands.findLastIndex((cmd) => p.liveChecks ? cmd.running : cmd.passed == null && cmd.exitCode == null)
    const cmd = commands[index]
    if (!cmd && commands.length) continue

    const command = cmd?.command || runtimeCommand(p.command)
    const text = cmd ? commandText(cmd) : p.liveOutput
    if (!command && !text) continue
    const label = cmd && p.liveChecks ? checkName(cmd) : esc(p.role)
    const id = `live-${esc(runId)}-${p.key}-${index}`
    const unordered = cmd?.orderUnavailable || (cmd && cmd.output == null && cmd.stdout && cmd.stderr)
    const truncated = cmd?.outputTruncated || cmd?.stdoutTruncated || cmd?.stderrTruncated
    const language = cmd ? printedLanguage(command) : text?.includes('```') ? 'markdown' : undefined
    return `<div class="command-output">
      <div class="group"><strong>${label}</strong>${badge('Running', 'active', 'spinner')}</div>
      ${command ? `<pre><code>${syntax(command, 'bash')}</code></pre>` : ''}
      ${unordered ? '<small>Stream order unavailable</small>' : ''}
      ${truncated ? '<small>Earlier output omitted</small>' : ''}
      ${text ? `<pre class="live-output" role="log" aria-label="Live output" id="${id}">${syntax(text, language)}</pre>` :
        '<small>Waiting for output…</small>'}
    </div>`
  }
  return ''
}
function failedStep(message, parts) {
  const match = message.match(/(verify check|role) '([^']+)' exited with code (-?\d+)(?:: ([\s\S]*))?/)
  if (!match) return
  const [, kind, name, code, tail = ''] = match
  const part = parts.findLast((p) => p?.response?.failures?.includes(message))
  // The before-fix run may have had the same exit code as the failed after-fix run.
  const cmd = kind === 'verify check' && part?.response.commands?.findLast(
    (c) => c.name === name && (c.exitCode == null || c.exitCode === Number(code)))
  const reason = message.slice(0, match.index).trim().replace(` for '${name}'.`, '.')
  const text = ((cmd && commandText(cmd)) || tail).trimEnd()
  return { kind, name, code, text, part, cmd, reason }
}

export const brief = (s) => s.length > 300 ? s.slice(0, 300) + '…' : s
function failureLine({ text, reason }) {
  const lines = text.split('\n')
  const line = lines.find((s) => /\b(?:error(?:\[\w+\])?|fatal|panic):\s/i.test(s)) ||
    lines.find((s) => /:\d+(?::\d+)?:\s+\S/.test(s)) || reason || lines.at(-1)
  return brief(line.trim().replace(/; to add it:$/, ''))
}

function missingTests(findings) {
  const cases = findings.map((s) => s.match(/^regressionTests lists '([^']+)' in '([^']+)', but the staged test patch does not add that case\. (.+)$/))
  if (!cases.length || !cases.every((c) => c && c[2] === cases[0][2] && c[3] === cases[0][3])) return
  const summary = `Could not match ${cases.length} regression test${cases.length === 1 ? '' : 's'} to the staged changes in <code>${esc(cases[0][2])}</code>.`
  return { summary, names: cases.map((c) => c[1]), action: cases[0][3] }
}

export function diagnostic({ code, message }, task) {
  const limit = message.match(/^shard '([^']+)' exhausted maxRounds \((\d+)\): /)
  const findings = limit && task.shards.find((s) => s.id === limit[1])?.rounds.at(-1)?.blockingFindings
  const first = findings?.[0] || (limit ? message.slice(limit[0].length) : message)
  const step = failedStep(first, task.trace.activities)
  let heading = title(code.toLowerCase().replaceAll('_', ' '))
  let context = ''
  if (limit) {
    const [, shard, rounds] = limit
    heading = 'Round limit reached'
    context = `${esc(shard)} · ${rounds} round${rounds === '1' ? '' : 's'}`
    if (findings?.length > 1) context += ` · ${findings.length} blockers`
  } else if (step) {
    heading = step.kind === 'role' ? 'Agent failed' : 'Verification failed'
    const round = step.part?.round
    context = `${round ? 'Round ' + esc(round) + ' · ' : ''}${step.cmd ? checkName(step.cmd) : esc(step.name)} · Exit code ${step.code}`
  }
  const body = missingTests(findings || [])?.summary || esc(step ? failureLine(step) : brief(first))
  return `<section class="diagnostic" data-key="diagnostic-${esc(task.runId)}">
    <div class="group"><strong>${icon('reject')}${esc(heading)}</strong>${context ? `<span>${context}</span>` : ''}</div>
    ${body ? `<p>${body}</p>` : ''}
    <details><summary>Diagnostic details</summary><pre>${esc(code)}\n${esc(message)}</pre></details>
  </section>`
}

export function roundFailures(reasons, ...parts) {
  const missing = missingTests(reasons)
  if (missing) return `<p>${missing.summary}</p>
    <ul>${missing.names.map((name) => `<li><code>${esc(name)}</code></li>`).join('')}</ul><p>${esc(missing.action)}</p>`
  return reasons.map((message) => {
    const step = failedStep(message, parts)
    if (!step) return `<p>${esc(message)}</p>`
    return (step.reason ? `<p>${esc(step.reason)}</p>` : '') + stepOutput(step)
  }).join('')
}

export function failureOutput(message, ...parts) {
  const step = failedStep(message, parts)
  return step ? stepOutput(step) : ''
}
function stepOutput({ name, code, cmd, text }) {
  const lines = text.split('\n')
  return `<div class="command-output">
    <div class="group"><strong>${cmd ? checkName(cmd) : esc(name)}</strong><small>Exit code ${code}</small></div>
    ${cmd?.outputTruncated ? '<small>Earlier output omitted</small>' : ''}
    ${text ? `<pre class="log"><code>${syntax(lines.slice(-20).join('\n'))}</code></pre>` : '<small>No output</small>'}
    ${lines.length > 20 ? `<details><summary>Full output (${lines.length} lines)</summary>
      <pre class="log"><code>${syntax(text)}</code></pre></details>` : ''}
  </div>`
}
export function finalAnswer(runId, text, key, details = '') {
  // Split the sanitized Markdown at block boundaries so links and code stay intact.
  const answer = document.createElement('div')
  answer.innerHTML = output(text)
  const brief = answer.firstElementChild
  const more = brief.cloneNode(false)
  const [first, second] = brief.children
  const last = first?.matches('p,h3,h4,h5,h6') && second?.matches('ul,ol') ? second : first
  if (last?.matches('ul,ol') && last.children.length > 3) {
    const rest = last.cloneNode(false)
    if (rest.matches('ol')) rest.start = last.start + 3
    while (last.children.length > 3) rest.append(last.children[3])
    more.append(rest)
  }
  while (last?.nextSibling) more.append(last.nextSibling)
  if (more.childElementCount || more.textContent.trim()) details = more.outerHTML + details

  // Older agents may have returned a single long paragraph.
  if (brief.textContent.length > 320 || brief.querySelectorAll('br').length >= 4) {
    details = brief.outerHTML + details
    brief.classList.add('preview')
  }
  brief.setAttribute('aria-label', 'Final Answer')
  if (!details) return brief.outerHTML
  const id = key ? ` id="response-${esc(runId)}-${esc(key)}"` : ''
  return `${brief.outerHTML}<details${id}><summary>Response details</summary>${details}</details>`
}
export function responseDetails(p, verdict) {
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
  return html
}
export function findingDetails(f, fixSummary = 'Suggested fix') {
  const fix = f.suggestedFix
    ? `<details class="suggested-fix"><summary>${esc(fixSummary)}</summary>${output(f.suggestedFix)}</details>`
    : ''
  return output(f.detail) + fix
}

export function reviewFindings(runId, key, findings) {
  if (!findings.length) return ''
  const rows = findings.map((f, i) => `
    <details id="finding-${esc(runId)}-${esc(key)}-${i}">
      <summary class="finding${f.severity === 'P3' ? ' advisory' : ''}">
        ${icon('chevron')}<span class="severity">${esc(f.severity)}</span>
        <strong>${output(f.title, true)}</strong>
        <code class="file">${esc(f.file)}${f.line ? ':' + esc(f.line) : ''}</code>
      </summary>
      ${findingDetails(f)}
    </details>`)
  return `<div class="review-findings"><strong>Findings</strong>${rows.join('')}</div>`
}
function checkName(cmd) {
  switch (cmd.phase) {
    case 'reproduction': return 'Reproduction replay'
    case 'beforeFix': return 'Before fix · ' + esc(cmd.name)
    case 'afterFix': return 'After fix · ' + esc(cmd.name)
    default: return esc(cmd.name)
  }
}
function checkBadge(result, before = false, reproduction = false) {
  if (!result) return badge('Not run', 'muted', 'clock')
  switch (result.status) {
    case 'PASS':
    case 'passed':
      if (before) return badge('Unexpected pass', 'bad', 'reject')
      return badge(reproduction ? 'No longer reproduces' : 'Passed', 'good', 'check')
    case 'FAIL':
    case 'failed':
      if (before) return badge('Failed as expected', 'good', 'check')
      return badge(reproduction ? 'Still reproduces' : 'Failed', 'bad', 'reject')
    case 'XFAIL': return badge('XFAIL', 'muted', 'shield')
    case 'XPASS': return badge('XPASS', 'bad', 'reject')
    case 'NOT_RUN': return badge('Not run', 'muted', 'clock')
    case 'timedOut': return badge('Timed out', 'bad', 'clock')
    case 'ERROR':
    case 'error': return badge('Error', 'bad', 'reject')
    case 'cancelled': return badge('Canceled', 'muted', 'stop')
    default: return badge('Inconclusive', 'bad', 'reject')
  }
}

function commandBadge(cmd, part) {
  if (cmd.status) return checkBadge(cmd)
  if (cmd.exitCode == null) return checkBadge({ status: part.type === 'stopped' ? 'cancelled' : 'error' })
  // A regression test's exit code alone cannot confirm the expected failure or success marker.
  if (cmd.phase !== 'check') return badge('Inconclusive', 'bad', 'reject')
  return checkBadge({ status: cmd.exitCode === 0 ? 'passed' : 'failed' })
}

export function verificationSummary(part, fallback, view = 'node') {
  const response = part?.response
  const rows = []
  const index = { reproduction: 0, beforeFix: 0, afterFix: 0 }
  for (const cmd of response?.commands || []) {
    const replay = response?.replay?.[cmd.phase]
    if (view === 'history' && replay) continue // Round history compares these in the replay table.
    const result = replay?.[index[cmd.phase]++]
    const outcome = result ? checkBadge(result, cmd.phase === 'beforeFix', cmd.phase === 'reproduction') :
      commandBadge(cmd, part)
    rows.push(`<li><span>${checkName(cmd)}</span>${outcome}</li>`)
  }
  for (const scenario of response?.scenarios || [])
    rows.push(`<li><span>Spec · ${esc(scenario.specId)}</span>${checkBadge(scenario)}</li>`)
  if (!rows.length) {
    if (view === 'history' && response?.replay) return ''
    const text = response?.summary || fallback
    return text ? output(text) : ''
  }
  return `<div class="check-results" aria-label="Final Answer">${view === 'node' ? '<p>I have checked:</p>' : ''}
    <ul>${rows.join('')}</ul></div>`
}

export function replayTable(runId, scripts, impl, check, combined) {
  const replay = check?.response?.replay
  const integration = combined?.response?.replay
  if (!replay) {
    if (!check || check.type === 'live' || !scripts.length) return ''
    return '<small class="replay">Individual check results were not recorded.</small>'
  }
  const headers = ['Before fix', 'After fix']
  if (integration) headers.push('Integration')
  function row(name, before, after, integrated, reproduction = false) {
    const results = [before, after, integrated]
    const cells = headers.map((header, i) => {
      const result = results[i]
      const status = reproduction && i === 0 ? badge('Reproduced', 'good', 'check') :
        checkBadge(result, i === 0, reproduction)
      return `<td data-label="${header}">${status}</td>`
    }).join('')
    return `<tr><th scope="row">${name}</th>${cells}</tr>`
  }

  const rows = scripts.map((part, i) => row(
    'Reproduction replay' + (scripts.length > 1 ? ' · ' + esc(part.role) : ''),
    null, replay.reproduction[i], integration?.reproduction[i], true,
  ))
  for (const [i, test] of (impl?.response?.regressionTests || []).entries()) {
    const name = `<details id="test-${esc(runId)}-${impl.key}-${i}">
      <summary><code>${esc(test.name)}</code></summary>
      <code>${esc(test.file)}</code></details>`
    rows.push(row(name, replay.beforeFix[i], replay.afterFix[i], integration?.afterFix[i]))
  }
  if (!rows.length) return ''
  return `<table class="replay" aria-label="Reproduction and regression results">
    <thead><tr><th scope="col">Check</th>${headers.map((h) => `<th scope="col">${h}</th>`).join('')}</tr></thead>
    <tbody>${rows.join('')}</tbody></table>`
}
