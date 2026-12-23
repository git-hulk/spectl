import { githubLink, referenceDetails, sourceLink } from './github.js'
import { githubText } from './output.js'
import { badge, button, dateTime, esc, icon, when } from './ui.js'

const clamped = (html, label) => `<div class="output preview">${html}</div>
  <details><summary>${label}</summary><div class="output">${html}</div></details>`

const description = (body) => {
  const html = githubText(body)
  return html ? `<div class="output">${html}</div>` : '<p class="muted">No description.</p>'
}

export function descriptionBrief(body) {
  const html = githubText(body)
  return html ? `<div class="description">${clamped(html, 'Full description')}</div>` : description(body)
}

const decisions = {
  APPROVED: ['Approved', 'good', 'ok'],
  CHANGES_REQUESTED: ['Requested changes', 'changes', 'comment'],
  DISMISSED: ['Dismissed review', 'muted', 'canceled'],
}

function remark({ author, body, createdAt, url, state, path, line }) {
  const html = githubText(body)
  const visible = document.createElement('template')
  visible.innerHTML = html
  const text = visible.content.textContent
  const long = text.length > 500 || text.trim().split('\n').length > 10
  const date = new Date(createdAt)
  const decision = decisions[state]
  return `<article class="remark"><div class="group"><span>${esc(author)}</span>
      <a href="${esc(url)}" target="_blank" rel="noreferrer" title="Open on GitHub"><time datetime="${esc(createdAt)}" aria-label="${dateTime(date)}">${when(date)}</time></a>
      ${decision ? badge(...decision) : ''}</div>
    ${path ? `<code class="muted">${esc(path)}${line ? ':' + line : ''}</code>` : ''}
    ${long ? clamped(html, 'Full comment') : html ? `<div class="output">${html}</div>` : ''}</article>`
}

export function remarks({ comments, truncated }, url) {
  const rest = truncated
    ? `<p class="muted">These are the latest comments. <a href="${esc(url)}" target="_blank" rel="noreferrer">Read all on GitHub</a></p>` : ''
  return rest + (comments.map(remark).join('') || '<p class="muted">No comments.</p>')
}

const retry = (message) => `<p class="bad" role="alert">${message} ${button('github-retry', 'Retry', '', 'link')}</p>`
const reading = (what) => `<p class="muted" role="status">${icon('spinner')} Reading ${what}…</p>`

// `saved` is missing on tasks from before descriptions were recorded.
export function referencePanel(ref, saved, { latest, error, showLatest, comments, commentsError }) {
  const link = githubLink(ref.url)
  const shown = showLatest || !saved ? latest : saved
  const info = saved || latest ? { ...saved, ...latest } : null
  const edited = saved && latest && saved.body !== latest.body
  const origin = shown === saved
    ? 'Agents received this description when the task started.'
    : 'Current version on GitHub. This task did not save the one its agents received.'
  return `<div class="between dialog-head">${sourceLink(link)}${button('github', icon('x'), '', 'icon-btn', 'aria-label="Close" title="Close"')}</div>
    <div class="github-text">
      ${info ? `<p class="muted">${referenceDetails(link, info)}</p>` : ''}
      ${edited ? `<div class="note"><p>${showLatest ? 'Current version on GitHub. Agents received an earlier one.' : 'Agents received this description. It was edited on GitHub after the task started.'}</p>
        ${button('github-version', showLatest ? 'Show what agents received' : 'Show current version', '', 'link')}</div>`
        : shown ? `<p class="muted origin">${origin}</p>` : ''}
      ${error ? retry(saved ? 'Could not check GitHub for edits.' : esc(error)) : ''}
      ${shown ? description(shown.body) : error ? '' : reading('GitHub')}
    </div>
    <section class="remarks" aria-labelledby="remarks-title">
      <div class="between"><h2 id="remarks-title">Comments</h2><small>Not sent to agents</small></div>
      ${commentsError ? retry(esc(commentsError)) : comments ?? reading('comments')}
    </section>`
}
