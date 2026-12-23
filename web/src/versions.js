import { button, esc, icon } from './ui.js'
import { githubLink } from './github.js'
import { ready, running, state } from './lanes.js'

const landed = (v) => v.delivery === 'landed'

// Opens the version to decide on. A failed attempt leads back to the last one that passed.
export function versionToOpen(versions) {
  const last = versions.at(-1)
  return versions.find(landed) || (!running(last) && versions.findLast(ready)) || last
}

// Matches the row in the task list, whichever version is on screen.
export function taskSummary({ versions, openedPullRequest }) {
  const merged = versions.findIndex(landed)
  const index = merged < 0 ? versions.length - 1 : merged
  const pushed = versions.findIndex((v) => v.runId === openedPullRequest?.runId)
  return {
    ...versions[index], version: index + 1, openedPullRequest,
    pending: merged < 0 && versions.slice(pushed + 1).some(ready),
  }
}

export function versionRow(task, comparable) {
  if (task.versions.length < 2) return ''
  const { followUp } = task.trace
  const tabs = task.versions.map((v, i) => {
    const [label, color, glyph] = state({ ...v, version: i + 1 })
    const mark = ready(v) || landed(v) ? '' : `<span class="status ${color}">${icon(glyph)}</span>`
    return button('version-' + esc(v.runId), `Version ${i + 1}${mark}`, '', 'version',
      `title="${esc(label)}" ${v.runId === task.runId ? 'aria-current="true"' : ''}`)
  })
  const previous = followUp && task.versions.findIndex((v) => v.runId === followUp.runId) + 1
  const compare = !comparable || !previous ? '' : button('compare-version',
    'Compare with ' + (previous === task.version - 1 ? 'previous version' : 'version ' + previous), '', 'link')
  const count = followUp?.comments.length
  return `<div class="versions" role="group" aria-label="Versions">${tabs.join('')}${compare}</div>
    ${followUp ? `<p class="asked"><span class="muted">You asked:</span> <span class="request">${esc(task.request)}</span>
      ${count ? button('sent-comments', `${count} line comment${count === 1 ? '' : 's'}`, '', 'link') : ''}</p>` : ''}`
}

function shorten(text, limit) {
  const line = text.trim().split('\n')[0]
  if (line.length <= limit) return line
  const cut = line.slice(0, limit + 1)
  return cut.slice(0, cut.lastIndexOf(' ') > limit / 2 ? cut.lastIndexOf(' ') : limit)
}

export function pullRequestDraft(task, checks, repo) {
  const ref = task.trace.githubSource
  const link = ref && githubLink(ref.url)
  const title = shorten(ref?.title || task.goal, 70)
  const slug = shorten(title.toLowerCase().replace(/[^a-z0-9]+/g, ' ').trim(), 40).replaceAll(' ', '-')
  const summaries = [
    ...(task.trace.followUp?.history || []).map((v) => v.summary),
    ...task.shards.map((s) => s.rounds.at(-1)?.implementSummary),
  ]
  const issue = link && !link.pr && (link.repo.toLowerCase() === repo.toLowerCase() ? '' : link.repo) + '#' + link.number
  return {
    branch: 'spectl/' + (slug || task.taskId),
    title,
    body: [...summaries, checks && `Checks passed: ${checks}.`, issue && `Closes ${issue}.`].filter(Boolean).join('\n\n'),
  }
}
