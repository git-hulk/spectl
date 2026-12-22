const token = location.hash.slice(1) || sessionStorage.getItem('spectl-token')
if (location.hash) {
  if (token !== sessionStorage.getItem('spectl-token')) {
    sessionStorage.removeItem('spectl-project')
    sessionStorage.removeItem('spectl-run')
  }
  sessionStorage.setItem('spectl-token', token)
  history.replaceState(null, '', location.pathname)
}
export async function api(path, body, key) {
  const headers = { Authorization: 'Bearer ' + token }
  if (body) {
    headers['Content-Type'] = 'application/json'
    if (key) headers['Idempotency-Key'] = key
  }
  const response = await fetch('/api/v1/' + path, {
    headers,
    method: body ? 'POST' : 'GET',
    body: JSON.stringify(body),
  }).catch(() => {
    throw new Error('Cannot reach the local spectl server. Open the latest link printed by spectl workflow web.')
  })
  if (response.status === 401) throw new Error('Open the full link printed by spectl in your terminal.')
  if (!response.ok) {
    const error = new Error(
      (await response.json().catch(() => null))?.error || 'Request failed. Check the local spectl server.',
    )
    error.status = response.status
    throw error
  }
  return response.json()
}
