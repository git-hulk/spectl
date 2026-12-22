const renders = new WeakMap()
const key = (node) => node.dataset && [node.id, node.dataset.key, node.dataset.action].join()
const same = (a, b) => a.nodeName === b.nodeName && key(a) === key(b)

// Returns the index of the old node to keep for each new node, or -1 to create one.
export function align(old, next) {
  let i = 0
  return next.map((node, j) => {
    while (i < old.length && !same(old[i], node)) {
      // Text has no identity. Only elements wait for a later match.
      if (old[i].nodeName !== '#text' && next.slice(j + 1).some((later) => same(old[i], later))) return -1
      i++
    }
    return i < old.length ? i++ : -1
  })
}

function fill(live, next) {
  live.replaceChildren()
  for (const child of next.childNodes) live.append(document.importNode(child, true))
}

function updateChildren(live, old, next) {
  const nodes = [...live.childNodes]
  const before = [...old.childNodes]
  // Something other than a render changed this element.
  if (nodes.length !== before.length) return fill(live, next)
  const after = [...next.childNodes]
  const reused = align(before, after)
  const kept = new Set(reused)
  nodes.forEach((node, i) => { if (!kept.has(i)) node.remove() })
  let cursor = live.firstChild
  after.forEach((child, j) => {
    const i = reused[j]
    if (i === -1) return live.insertBefore(document.importNode(child, true), cursor)
    cursor = nodes[i].nextSibling
    updateNode(nodes[i], before[i], child)
  })
}

function updateNode(live, old, next) {
  if (old.isEqualNode(next)) return
  if (next.nodeType !== Node.ELEMENT_NODE) {
    live.data = next.data
    return
  }
  const { syntax } = next.dataset
  if (syntax) {
    const start = old.textContent
    const text = next.textContent
    if (old.dataset.syntax !== syntax || !text.startsWith(start)) return live.replaceWith(document.importNode(next, true))
    // Append streamed output so the text above it keeps its selection and highlighting.
    const added = document.importNode(next, false)
    added.textContent = text.slice(start.length)
    live.append(added)
    return
  }
  for (const { name } of old.attributes) if (!next.hasAttribute(name)) live.removeAttribute(name)
  for (const { name, value } of next.attributes) if (old.getAttribute(name) !== value) live.setAttribute(name, value)
  updateChildren(live, old, next)
}

// Compares the markup with the previous render instead of the page. Unchanged elements keep their focus,
// selection, open details and anything added to them after rendering.
export function patch(parent, html) {
  const template = document.createElement('template')
  template.innerHTML = html
  const { source, nodes = [] } = renders.get(parent) || {}
  // Start over if other code replaced the content since the last render.
  const intact = source && nodes.length === parent.childNodes.length && nodes.every((node, i) => node === parent.childNodes[i])
  if (intact) updateChildren(parent, source, template.content)
  else fill(parent, template.content)
  renders.set(parent, { source: template.content, nodes: [...parent.childNodes] })
}
