import * as Diff2Html from 'diff2html'
import { Diff2HtmlUI } from 'diff2html/lib-esm/ui/js/diff2html-ui-base.js'
import hljs from 'highlight.js/lib/common'
import DOMPurify from 'dompurify'
import { button, esc, icon } from './ui.js'
import { syntax } from './output.js'

export function reviewFile(file, findings) {
  const lines = new Map()
  let standalone = ''
  for (const { issue, excerpt, comment } of findings) {
    const { line } = issue
    if (!excerpt?.some(([n]) => n === line)) {
      standalone += comment
      continue
    }
    for (const [n, text] of excerpt) {
      if (!lines.has(n)) lines.set(n, { text, comments: '' })
    }
    lines.get(line).comments += comment
  }
  let code = ''
  const language = file.split('.').pop().toLowerCase()
  let previous
  for (const [n, { text, comments }] of [...lines].sort(([a], [b]) => a - b)) {
    if (previous && n > previous + 1) code += '<div class="code-gap">…</div>'
    code += `<div class="code-line${comments ? ' marked' : ''}"><code>${n}</code><code>${syntax(text, language)}</code></div>`
    if (comments) code += `<div class="thread" role="group" aria-label="Comments on line ${n}">${comments}</div>`
    previous = n
  }
  return `<section class="review-file"><h3 class="row">${icon('file')}<code>${esc(file)}</code></h3>
    ${code ? `<div class="codebox">${code}</div>` : ''}${standalone}</section>`
}

function inlineComments(root, changes, files, anchors) {
  // Match the rendered line numbers. Word matching can reorder adjacent deletions and additions.
  const before = new Map(), after = new Map()
  root.querySelectorAll('.d2h-file-wrapper').forEach((wrapper, i) => {
    const { oldName, newName, isDeleted } = changes[i]
    if (!files.has(oldName) && !files.has(newName)) return
    const header = wrapper.querySelector('.d2h-file-header')
    for (const [name, targets, column] of [[oldName, before, '.line-num1'], [newName, after, '.line-num2']]) {
      if (!files.has(name)) continue
      const rows = new Map()
      for (const n of wrapper.querySelectorAll(column))
        if (n.textContent) rows.set(Number(n.textContent), n.closest('tr'))
      targets.set(name, { header, rows, isDeleted, path: isDeleted ? oldName : newName })
    }
  })
  const threads = new Map()
  for (const [name, findings] of files) {
    const remaining = findings.filter(({ issue, comment, index }) => {
      const left = issue.side === 'LEFT' || (!issue.side && before.get(name)?.isDeleted)
      const file = (left ? before : after).get(name)
      const target = issue.line ? file?.rows.get(issue.line) : file?.header
      if (!target) return true
      if (issue.line) anchors.set(index, { path: file.path, side: left ? 'LEFT' : 'RIGHT' })
      if (!threads.has(target)) threads.set(target, { line: issue.line, html: '' })
      threads.get(target).html += comment
      return false
    })
    if (remaining.length) files.set(name, remaining)
    else files.delete(name)
  }
  for (const [target, { line, html }] of threads) {
    const label = line ? 'Comments on line ' + esc(line) : 'File comments'
    const thread = `<div class="thread" role="group" aria-label="${label}">${html}</div>`
    target.insertAdjacentHTML('afterend', line ? `<tr><td colspan="2">${thread}</td></tr>` : thread)
  }
}

export function changedFiles(patch) {
  return Diff2Html.parse(patch).map(({ oldName, newName, isDeleted, isRename, isBinary, addedLines, deletedLines }) => ({
    name: isRename ? oldName + ' => ' + newName : isDeleted ? oldName : newName,
    binary: isBinary, added: addedLines, deleted: deletedLines,
  }))
}

export function patchHtml(patch, { files, anchors, lines } = {}) {
  const changes = Diff2Html.parse(patch)
  const html = Diff2Html.html(changes, {
    drawFileList: false,
    outputFormat: 'line-by-line',
    matching: 'lines',
    diffStyle: 'word',
    matchingMaxComparisons: 2500,
    maxLineLengthHighlight: 2000,
    colorScheme: 'light',
  })
  const root = DOMPurify.sanitize(html, {
    FORBID_TAGS: ['style', 'img', 'a', 'input', 'form'],
    FORBID_ATTR: ['style'],
    RETURN_DOM: true,
  })
  new Diff2HtmlUI(root, undefined, {}, hljs).highlightCode()
  root.querySelectorAll('.d2h-file-wrapper').forEach((wrapper, i) => { wrapper.dataset.file = i })
  if (files?.size) inlineComments(root, changes, files, anchors)
  if (lines) root.querySelectorAll('.d2h-file-wrapper').forEach((wrapper, i) => {
    const { oldName, newName } = changes[i]
    for (const cell of wrapper.querySelectorAll('.d2h-code-linenumber')) {
      const right = Number(cell.querySelector('.line-num2')?.textContent)
      const line = right || Number(cell.querySelector('.line-num1')?.textContent)
      if (!line) continue
      const path = right ? newName : oldName
      const label = 'Comment on ' + esc(path) + (right ? ' line ' : ' old line ') + line
      cell.insertAdjacentHTML('beforeend', button('line-' + lines.length, '', 'comment', 'add-comment', `aria-label="${label}" title="Add an inline comment"`))
      lines.push({ path, line, side: right ? 'RIGHT' : 'LEFT' })
    }
  })
  return root.innerHTML
}
