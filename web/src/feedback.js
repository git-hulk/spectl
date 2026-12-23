import { $, button, esc } from './ui.js'

function location({ path, line, side }) {
  return `<code>${esc(path)}:${line}${side === 'LEFT' ? ' (old)' : ''}</code>`
}

export function commentList(comments) {
  return comments.map((c) => `<div class="feedback-item">${location(c)}<p>${esc(c.body)}</p></div>`).join('')
}

export const written = (draft) => [...draft.comments.values()].filter((c) => c.body.trim())

export function feedbackRequest(task, draft, workflowDigest) {
  return {
    workflow: task.workflowType, branch: task.branch, workflowDigest,
    baseSha: task.trace.rebase?.baseSha || task.trace.followUp?.baseSha || task.baseGitSha,
    goal: draft.message.trim(),
    followUp: {
      runId: task.runId, candidateSha: draft.candidateSha,
      comments: written(draft),
    },
  }
}

export const commentHint = (n) => n ? `${n} line comment${n === 1 ? '' : 's'} below will be sent` : ''

export function composer(draft, version) {
  return `<section class="composer" data-key="composer" aria-label="Ask agent" ${draft.sending ? 'inert' : ''}>
    <label for="agent-message">Ask agent to change version ${version}</label>
    <textarea id="agent-message" placeholder="Describe what you want to change">${esc(draft.message)}</textarea>
    <div class="between">${draft.error ? `<p class="bad" role="alert">${esc(draft.error)}</p>`
      : `<p class="muted" id="composer-hint">${commentHint(written(draft).length)}</p>`}
      <div class="row">${button('close-composer', 'Cancel')}${button('send-feedback', draft.sending ? 'Starting…' : 'Send to agent', '', 'btn primary')}</div></div>
  </section>`
}

export function editLine(draft, index, anchor) {
  const id = 'comment-' + index
  const trigger = $(`[data-action="line-${index}"]`)
  if (!trigger) return
  const open = document.getElementById(id)
  if (open) return anchor && open.focus()
  const comment = draft.comments.get(index) || { ...anchor, body: '' }
  draft.comments.set(index, comment)
  trigger.closest('tr').insertAdjacentHTML('afterend', `<tr><td colspan="2">
    <div class="thread draft-comment">
      <label for="${id}">Comment on ${location(comment)}</label>
      <textarea id="${id}" placeholder="What should the agent change here?">${esc(comment.body)}</textarea>
      <div class="row">${button('ask-agent', 'Review &amp; send')}<button type="button" class="link" data-remove>Remove</button></div>
    </div></td></tr>`)
  const input = document.getElementById(id)
  function update() {
    draft.key = crypto.randomUUID()
    const n = written(draft).length
    const [count, hint] = [$('#comment-count'), $('#composer-hint')]
    if (count) count.textContent = n ? ` (${n})` : ''
    if (hint) hint.textContent = commentHint(n)
  }
  input.oninput = () => {
    comment.body = input.value
    update()
  }
  input.closest('tr').querySelector('[data-remove]').onclick = () => {
    draft.comments.delete(index)
    input.closest('tr').remove()
    update()
    trigger.focus()
  }
  if (anchor) input.focus()
}
