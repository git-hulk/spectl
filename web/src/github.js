import { button, esc, icon, title } from './ui.js'
import { reviewOnly } from './lanes.js'

export function githubLink(text) {
  const match = /(?<![\w/=])https:\/\/github\.com\/([\w.-]+\/[\w.-]+)\/(issues|pull)\/([1-9]\d*)(?![\w-])(?:[/?#][^\s，。；）)\]>,]*)?/.exec(text)
  if (!match || match[1].split('/').some((part) => part === '.' || part === '..')) return null
  const [raw, repo, path, number] = match
  return {
    url: `https://github.com/${repo}/${path}/${number}`,
    repo, number, pr: path === 'pull',
    instructions: text.replace(raw, '').trim(),
  }
}

export function suggestWorkflow(flows, pr, labels = []) {
  const tags = labels.map((s) => s.toLowerCase())
  const type = pr ? 'code-review' : tags.includes('bug') ? 'fixes' : tags.includes('enhancement') ? 'feature' : null
  if (!type) return
  // The actual stages determine whether a run can check out a PR.
  const eligible = flows.filter((w) => reviewOnly(w.stages) === pr)
  return eligible.find((w) => w.type === type) || eligible.find((w) => {
    if (w.type) return false
    return w.name === type || pr || (type === 'fixes' && w.stages.some((s) => s.name === 'reproduce'))
  })
}

const name = (link) => `${esc(link.repo)} ${link.pr ? 'PR' : 'Issue'} #${link.number}`

export function sourceLink(link) {
  return `<a class="github-link" href="${esc(link.url)}" target="_blank" rel="noreferrer">
    ${icon(link.pr ? 'pr' : 'issue')}${name(link)}${icon('external')}</a>`
}

export function referenceToggle(link, open) {
  return `<span class="reference-toggle">${button('github', name(link), link.pr ? 'pr' : 'issue', 'github-link link', `aria-expanded="${open}" aria-controls="github-panel"`)}
    <a class="github-link" href="${esc(link.url)}" target="_blank" rel="noreferrer" aria-label="Open on GitHub" title="Open on GitHub">${icon('external')}</a></span>`
}

export function referenceDetails(link, item) {
  const count = (n, word) => `${n} ${word}${n === 1 ? '' : 's'}`
  return [
    esc(title(item.state)),
    ...(item.author ? ['Opened by ' + esc(item.author)] : []),
    ...(link.pr
      ? [`<span class="good">+${item.additions}</span> <span class="bad">−${item.deletions}</span>`,
        `${count(item.changedFiles, 'file')} <code>${esc(item.baseRefName)} ← ${esc(item.headRefName)}</code>`]
      : [...item.labels.map(esc), count(item.comments, 'comment')]),
  ].join(' · ')
}

export function referenceCard(link, preview, error) {
  let body = `<div class="mini muted">${icon('spinner')}Reading GitHub…</div>`
  if (error) {
    body = `<div class="bad">${esc(error)} <button type="button" class="link" id="retryLink">Retry</button></div>`
  } else if (preview) {
    body = `<b>${esc(preview.source.title)}</b><div class="muted">${referenceDetails(link, preview)}</div>`
  }
  return `<div class="between">${sourceLink(link)}
    <button type="button" id="removeLink" aria-label="Remove GitHub link" class="icon-btn">${icon('x')}</button></div>${body}`
}
