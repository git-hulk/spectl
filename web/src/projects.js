import { $, button, esc, icon } from './ui.js'
import { running, pending } from './lanes.js'

export function recentTasks(projects) {
  return projects.flatMap((p) => p.runs.map((r) => ({ ...r, projectId: p.id })))
    .sort((a, b) => Date.parse(b.startedAt) - Date.parse(a.startedAt))
}

export function taskLink(id, runId) {
  return '?' + new URLSearchParams({ project: id, ...(runId && { run: runId }) })
}

export function linkedTask(search) {
  const params = new URLSearchParams(search)
  const run = params.get('run')
  return { id: params.get('project'), runId: /^[\w-]+$/.test(run) ? run : null }
}

export function initialSelection(projects, currentId, link) {
  if (projects.some((p) => p.id === link?.id)) return link
  const available = projects.filter((p) => !p.error)
  const preferred = available.find((p) => p.id === currentId)
  const tasks = recentTasks(preferred ? [preferred] : available)
  const run = tasks.find(pending) || tasks.find(running) || tasks[0]
  return { id: run?.projectId || preferred?.id || available[0]?.id || projects[0]?.id, runId: run?.runId }
}

export function projectLabel(projects, project) {
  return projects.some((p) => p.id !== project.id && p.name === project.name) ? project.path : project.name
}

function shortPath(path, home) {
  return home && (path === home || path.startsWith(home + '/')) ? '~' + path.slice(home.length) : path
}

function breadcrumbs(directory) {
  const inHome = directory.startsWith('~')
  let path = inHome ? '~/' : '/'
  const parts = [button('navigate', inHome ? '~' : '/', '', 'crumb',
    `data-path="${path}" aria-label="${inHome ? 'Home directory' : 'Filesystem root'}"`)]
  for (const name of directory.split('/').slice(1).filter(Boolean)) {
    path += name + '/'
    parts.push(button('navigate', esc(name), '', 'crumb', `data-path="${esc(path)}"`))
  }
  return parts.join(icon('chevron'))
}

export function folderRows({ folders, root }) {
  return folders.map((dir) => button('folder',
    `<span>${esc(dir.split('/').at(-1))}</span>${dir === root ? icon('check') : ''}`,
    dir === root ? 'repo' : 'folder', 'folder-row', `data-path="${esc(dir)}" aria-pressed="${dir === root}"`,
  )).join('') || '<p>No folders here.</p>'
}

export function addProjectForm(host, initial, api, onAdded, cancel) {
  host.innerHTML = `<header class="subject"><h1>Add project</h1></header>
    <label for="directory">Local directory</label>
    <div class="row directory-bar">
      <div class="row path-field">${icon('folder')}<input id="directory" autocomplete="off" spellcheck="false" placeholder="~/code/" value="${esc(initial)}"></div>
      ${button('browse', 'Browse folders', '', 'btn', 'id="browse"')}
    </div>
    <div id="picker-error" class="bad" role="status"></div>
    <section class="folder-browser" aria-label="Folders">
      <div class="row directory-toolbar">
        ${button('parent', '', 'up', 'icon-btn', 'aria-label="Parent directory" title="Parent directory"')}
        <div id="breadcrumbs" class="group" aria-label="Current directory"></div>
      </div>
      <div id="folders"></div>
    </section>
    <div id="detected" aria-live="polite"></div>
    <p class="trust">Only add trusted repositories. Agents and checks run with your account’s permissions.</p>
    <div class="row project-buttons">
      ${cancel ? button('cancel-add', 'Cancel') : ''}
      ${button('confirm-add', 'Add project', '', 'btn primary', 'disabled')}
    </div>`
  const input = $('#directory'), info = $('#detected'), choices = $('#folders')
  const browse = $('#browse'), pickerError = $('#picker-error')
  const trail = $('#breadcrumbs'), up = host.querySelector('[data-action=parent]')
  const submit = host.querySelector('[data-action=confirm-add]')
  let preview, timer, home, seq = 0
  function navigate(path) {
    input.value = shortPath(path, home)
    check(true)
  }
  function check(immediate) {
    clearTimeout(timer)
    const version = ++seq
    const path = input.value
    preview = null
    submit.disabled = true
    submit.textContent = 'Add project'
    const scroll = choices.scrollTop
    choices.replaceChildren()
    trail.replaceChildren()
    up.disabled = true
    pickerError.textContent = ''
    info.textContent = path ? 'Checking directory…' : 'Enter an absolute path or start with ~/.'
    if (!path) return
    timer = setTimeout(async () => {
      let result
      try {
        result = await api('projects/preview', { path })
      } catch (e) {
        result = { error: e.message }
      }
      if (seq !== version || !input.isConnected) return
      if (result.directory) {
        home = result.home
        if (immediate) input.value = shortPath(path, home)
        const dir = result.directory.replace(/\/+$/, '')
        up.disabled = !dir
        up.dataset.path = dir.slice(0, dir.lastIndexOf('/') + 1)
        trail.innerHTML = breadcrumbs(shortPath(dir, home))
        choices.innerHTML = folderRows(result)
        if (result.root) {
          choices.scrollTop = scroll
          choices.querySelector('[aria-pressed=true]')?.scrollIntoView({ block: 'nearest' })
        }
      }
      if (result.error) {
        info.innerHTML = `<span class="bad">${esc(result.error)}</span>`
        return
      }
      if (!result.root) {
        info.textContent = 'Choose a folder in a Git repository to add a project.'
        return
      }
      const { root, branch, needsInit, existing, workflows } = result
      info.innerHTML = `<div class="group"><span class="row">${icon('repo')}<strong>${esc(root)}</strong></span>
        <span class="row">${branch ? icon('branch') + esc(branch) : 'Detached HEAD'}</span></div>
        ${needsInit ? '<h3>No workflows.yaml found</h3><p>A read-only agent will look for verification commands. The workbench will create <code>workflows.yaml</code> and add missing role skills under <code>.agents/skills/</code>.</p>'
          : existing ? '<h3>Already in this workspace</h3>'
            : `<h3>Found workflows.yaml</h3><p>Load ${esc(workflows.join(', '))} and existing task history. No project files will change.</p>`}`
      preview = result
      submit.disabled = false
      submit.textContent = needsInit ? 'Initialize & add' : existing ? 'Open project' : 'Add project'
    }, immediate ? 0 : 220)
  }
  async function pickFolder() {
    const version = seq
    pickerError.textContent = ''
    browse.disabled = true
    try {
      const { path } = await api('projects/pick-folder', { path: input.value })
      if (path && version === seq && input.isConnected) navigate(path)
    } catch (error) {
      if (version === seq) pickerError.textContent = error.message
    } finally {
      browse.disabled = false
    }
  }
  input.oninput = () => check(false)
  input.onkeydown = (e) => {
    if (e.key === 'Enter') submit.click()
    if (e.key === 'Escape') cancel?.()
  }
  host.onclick = async (e) => {
    const b = e.target.closest('button')
    if (!b) return
    e.stopPropagation()
    const action = b.dataset.action
    if (action === 'cancel-add') return cancel()
    if (action === 'browse') return pickFolder()
    if (b.dataset.path) return navigate(b.dataset.path)
    if (action !== 'confirm-add' || !preview) return
    const { id, root, needsInit, existing } = preview
    host.inert = true
    submit.textContent = needsInit ? 'Analyzing project…' : 'Opening…'
    try {
      const result = existing && !needsInit ? { id } : await api('projects', { path: root, initialize: needsInit })
      if (input.isConnected) await onAdded(result)
    } catch (error) {
      info.innerHTML = `<span class="bad">${esc(error.message)}</span>`
      submit.textContent = 'Retry'
    } finally {
      host.inert = false
    }
  }
  check(true)
}
