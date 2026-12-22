import { badge, esc, icon, title } from './ui.js'
import { output, syntax } from './output.js'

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
    const language = !cmd && text?.includes('```') ? 'markdown' : undefined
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
const failedStep = (message) =>
  message.match(/(?:verify check|role) '([^']+)' exited with code (-?\d+)(?:: ([\s\S]*))?/) || []
export function failureLine(message) {
  const line = failedStep(message)[3]?.trimEnd().split('\n').at(-1) || ''
  return line.length > 300 ? line.slice(0, 300) + '…' : line
}
export function failureOutput(message, ...parts) {
  const [, name, code, end = ''] = failedStep(message)
  if (!name) return ''
  // The message keeps only the end of a check's output. Its activity has the rest.
  const cmd = parts.find((p) => p?.response?.failures?.includes(message))
    ?.response.commands?.find((c) => c.phase === 'check' && c.name === name)
  const text = ((cmd && commandText(cmd)) || end).trimEnd()
  const lines = text.split('\n')
  return `<div class="command-output">
    <div class="group"><strong>${esc(name)}</strong><small>Exit code ${code}</small></div>
    ${text ? `<pre class="log"><code>${syntax(lines.slice(-20).join('\n'))}</code></pre>` : '<small>No output</small>'}
    ${lines.length > 20 ? `<details><summary>Full output (${lines.length} lines)</summary>
      ${cmd?.outputTruncated ? '<small>Earlier output omitted</small>' : ''}<pre class="log"><code>${syntax(text)}</code></pre></details>` : ''}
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
export function findingDetails(f, fixSummary) {
  const fix = f.suggestedFix
    ? `<details class="suggested-fix"><summary>${esc(fixSummary)}</summary>${output(f.suggestedFix)}</details>`
    : ''
  return output(f.detail) + fix
}

export function reviewFindings(runId, key, findings, fixSummary) {
  if (!findings.length) return ''
  const rows = findings.map((f, i) => `
    <details id="finding-${esc(runId)}-${esc(key)}-${i}">
      <summary class="finding${f.severity === 'P3' ? ' advisory' : ''}">
        ${icon('chevron')}<span class="severity">${esc(f.severity)}</span>
        <strong>${output(f.title, true)}</strong>
        <code class="file">${esc(f.file)}${f.line ? ':' + esc(f.line) : ''}</code>
      </summary>
      ${findingDetails(f, fixSummary)}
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
