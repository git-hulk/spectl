import { esc, icon, title } from './ui.js'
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

export function sourceLink(link) {
  return `<a class="github-link" href="${esc(link.url)}" target="_blank" rel="noreferrer">
    ${icon(link.pr ? 'pr' : 'issue')}${esc(link.repo)} ${link.pr ? 'PR' : 'Issue'} #${link.number}${icon('external')}</a>`
}

export function referenceCard(link, preview, error) {
  let body = `<div class="mini muted">${icon('spinner')}Reading GitHub…</div>`
  if (error) {
    body = `<div class="bad">${esc(error)} <button type="button" class="link" id="retryLink">Retry</button></div>`
  } else if (preview) {
    const details = link.pr
      ? `<span class="good">+${preview.additions}</span> <span class="bad">−${preview.deletions}</span> · ${preview.changedFiles} file${preview.changedFiles === 1 ? '' : 's'}
         <code>${esc(preview.baseRefName)} ← ${esc(preview.headRefName)}</code>`
      : [...preview.labels.map(esc), `${preview.comments} comment${preview.comments === 1 ? '' : 's'}`].join(' · ')
    body = `<b>${esc(preview.source.title)}</b><div class="muted">${esc(title(preview.state))} · ${details}</div>`
  }
  return `<div class="between">${sourceLink(link)}
    <button type="button" id="removeLink" aria-label="Remove GitHub link" class="icon-btn">${icon('x')}</button></div>${body}`
}
