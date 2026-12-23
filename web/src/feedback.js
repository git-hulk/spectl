import { $, button, esc } from './ui.js'

function location({ path, line, side }) {
  return `<code>${esc(path)}:${line}${side === 'LEFT' ? ' (old)' : ''}</code>`
}

export function commentList(comments) {
  return comments.map((c) => `<div class="feedback-item">${location(c)}<p>${esc(c.body)}</p></div>`).join('')
}

export function feedbackRequest(task, draft, workflowDigest) {
  return {
    workflow: task.workflowType, branch: task.branch, workflowDigest,
    baseSha: task.trace.rebase?.baseSha || task.trace.followUp?.baseSha || task.baseGitSha,
    goal: draft.message.trim(),
    followUp: {
      runId: task.runId, candidateSha: draft.candidateSha,
      comments: [...draft.comments.values()].filter((c) => c.body.trim()),
    },
  }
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
  const count = $('#comment-count')
  function update() {
    draft.key = crypto.randomUUID()
    const n = [...draft.comments.values()].filter((c) => c.body.trim()).length
    count.textContent = n ? ` (${n})` : ''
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
