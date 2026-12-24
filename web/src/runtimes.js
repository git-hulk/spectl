import { badge, esc, runtimeLabel, title } from './ui.js'

const states = {
  READY: ['Ready', 'good', 'ok'],
  UNAUTHENTICATED: ['Not logged in', 'bad', 'reject'],
  MISSING: ['Not installed', 'muted', 'canceled'],
}
const logins = {
  subscription: 'Subscription',
  api_key: 'API key',
  cloud_provider: 'Cloud provider',
  authenticated: 'Logged in',
  command: 'No login needed',
}

// The mode can name its source, as in "subscription (ChatGPT/plus)" or "api_key (CODEX_API_KEY)".
function login(mode = '') {
  const [, service, plan] = /^subscription \((.+)\/(.+)\)$/.exec(mode) || []
  if (plan) return `Subscription · ${service === 'claude.ai' ? 'Claude' : service} ${title(plan.replaceAll('_', ' '))}`
  return mode.replace(/^\w+/, (kind) => logins[kind] ?? kind)
}

export function runtimeList(runtimes) {
  return `<ul class="workflows">${runtimes.map(({ runtime, status, authMode, version, detail, binary }) =>
    `<li class="runtime-row" data-key="${runtime}">
      ${runtimeLabel(runtime, '')}${badge(...states[status])}<span>${esc(login(authMode))}</span>
      <div class="runtime-facts"><span>${esc(detail)}</span>${version ? `<span>${esc(version)}</span>` : ''}${binary ? `<code>${esc(binary)}</code>` : ''}</div></li>`).join('')}</ul>`
}
