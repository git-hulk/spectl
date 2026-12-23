import { badge, button, dateTime, esc, icon, when } from './ui.js'
import { canDeleteTask, changesRequested, needsFixes, pending, running, source, state, workflowType } from './lanes.js'
import { githubLink } from './github.js'

export const taskTitle = (t) => {
  const link = t.githubSource && githubLink(t.githubSource.url)
  return link ? `#${link.number} ${t.githubSource.title}` : t.goal
}

export const taskFilters = [
  ['all', 'All', () => true],
  ['sign-off', 'Awaiting sign-off', pending],
  ['running', 'Running', running],
  ['changes', 'Needs fixes', changesRequested],
  ['failed', 'Failed', (t) => state(t)[1] === 'bad'],
  ['done', 'Completed', (t) => !pending(t) && state(t)[1] === 'good'],
]

export function searchTasks(tasks, query, projectName) {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean)
  return tasks.filter((t) => {
    const text = [taskTitle(t), t.goal, t.runId, t.workflowType, projectName(t), state(t)[0]].join(' ').toLowerCase()
    return words.every((word) => text.includes(word))
  })
}

function deleteButton(t, pid) {
  return canDeleteTask(t) ? button('delete-' + esc(t.runId), '', 'trash', 'icon-btn delete-task',
    `data-project="${pid}" aria-label="Delete task ${esc(taskTitle(t))}" title="Delete task"`) : ''
}

const shortState = (t) => changesRequested(t) ? needsFixes : state(t)

const sourceIcon = (link) => `<a class="icon-btn" href="${esc(link.url)}" aria-label="Open ${esc(link.repo)} #${link.number} on GitHub" title="Open on GitHub" target="_blank" rel="noreferrer">${icon('external')}</a>`

export function inboxRow(t, pid, current, project) {
  const link = t.githubSource && githubLink(t.githubSource.url)
  const name = esc(taskTitle(t))
  const [label, color, glyph] = shortState(t)
  const started = new Date(t.startedAt)
  const flow = esc(workflowType(t.workflowType, t.workflowKind).label)
  return `<div class="mail${pending(t) ? ' unsigned' : ''}" data-key="${esc(pid + t.runId)}">
    ${button('task-' + esc(t.runId), `<b>${name}</b><small>${badge(label, color, glyph)}<span>${project ? esc(project) : flow}</span><time>${when(started)}</time></small>`,
      '', 'mail-row', `data-project="${pid}" aria-current="${current}" title="${name}&#10;${label} · ${flow} · ${dateTime(started)}"`)}
    <div class="mail-tools">${link ? sourceIcon(link) : ''}${deleteButton(t, pid)}</div>
  </div>`
}

export function taskTable(tasks, projectName, blank = 'No tasks yet.') {
  if (!tasks.length) return `<p class="no-tasks">${esc(blank)}</p>`
  return `<ul class="task-table">${tasks.map((t) => {
    const link = t.githubSource && githubLink(t.githubSource.url)
    return `<li data-key="${esc(t.projectId + t.runId)}">
      ${button('task-' + esc(t.runId), `${badge(...shortState(t))}<b>${esc(taskTitle(t))}</b>`, '', 'task-line' + (pending(t) ? ' unsigned' : ''), `data-project="${t.projectId}"`)}
      <div class="task-facts"><span>${esc(projectName(t))}</span><span>${esc(workflowType(t.workflowType, t.workflowKind).label)}</span>
        <span>${source(t)}</span><time>${dateTime(new Date(t.startedAt))}</time></div>
      ${link ? sourceIcon(link) : '<span></span>'}${deleteButton(t, t.projectId)}</li>`
  }).join('')}</ul>`
}
