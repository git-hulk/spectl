// Shared by the tabs of this origin, so a copied task link works without carrying the token.
if (/^#[0-9a-f]{64}$/.test(location.hash)) {
  localStorage.setItem('spectl-token', location.hash.slice(1))
  history.replaceState(null, '', location.pathname + location.search)
}
const token = localStorage.getItem('spectl-token')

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
