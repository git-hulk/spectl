import DOMPurify from 'dompurify'
import { Marked } from 'marked'
import Prism from './prism.js'
import { esc } from './ui.js'

function outputLanguage(text) {
  if (text.startsWith('diff --git ')) return 'diff'
  if (['{', '['].includes(text.trimStart()[0])) {
    try {
      JSON.parse(text)
      return 'json'
    } catch {
      // A log prefix or a partial stream can also start with a bracket.
    }
  }
  return 'log'
}
// Returns the extension of the file that a command such as cat or sed prints.
export function printedLanguage(command) {
  const file = /\b(?:cat|head|tail|nl|sed -n)\s[^|;&<>\n]*?\.(\w+)\b["']?(?:\s*\|\s*(?:head|tail|sed -n)\s[^|;&<>\n]*)?["'\s]*$/.exec(command)
  const language = file?.[1].toLowerCase()
  if (Object.hasOwn(Prism.languages, language)) return language
}
export function syntax(text, language = outputLanguage(text)) {
  // A stream can contain 1 MiB. Highlight only the chunks that scroll into view.
  let html = ''
  let start = 0
  while (start < text.length) {
    const end = text.indexOf('\n', start + 8192) + 1 || text.length
    html += `<span data-syntax="${esc(language)}">${esc(text.slice(start, end))}</span>`
    start = end
  }
  return html
}
const highlighter = new IntersectionObserver((entries) => {
  for (const { target, isIntersecting } of entries) {
    if (!isIntersecting) continue
    highlighter.unobserve(target)
    const language = target.dataset.syntax
    const grammar = Object.hasOwn(Prism.languages, language) && Prism.languages[language]
    const text = target.textContent
    // A single unbroken line can be much larger than the chunk size.
    if (typeof grammar !== 'object' || text.length > 32 * 1024) continue
    try {
      const tokens = DOMPurify.sanitize(Prism.highlight(text, grammar, language), {
        ALLOWED_TAGS: ['span'], ALLOWED_ATTR: ['class'], ALLOW_DATA_ATTR: false, RETURN_DOM_FRAGMENT: true,
      })
      if (tokens.textContent === text) target.replaceChildren(tokens)
    } catch {
      // Keep the literal text if a grammar cannot process this input.
    }
  }
})
const observed = new WeakSet()
export function highlight(root) {
  for (const block of root.querySelectorAll('[data-syntax]')) {
    if (observed.has(block)) continue
    observed.add(block)
    highlighter.observe(block)
  }
}
const renderer = {
  codespan: ({ text }) => `<code>${esc(text)}</code>`,
  code({ text, lang }) {
    const language = lang?.trim().split(/\s+/, 1)[0].toLowerCase()
    return `<pre><code>${syntax(text, language || undefined)}</code></pre>\n`
  },
  link({ href, tokens }) {
    // Leave local paths and non-web URLs as text. The workbench uses the URL fragment for sign-in.
    return /^https?:\/\//i.test(href) ? false : this.parser.parseInline(tokens)
  },
  heading({ tokens, depth }) {
    const level = Math.min(6, depth + 2)
    return `<h${level}>${this.parser.parseInline(tokens)}</h${level}>`
  },
}
const literal = ({ text }) => esc(text)
const markdown = new Marked({ breaks: true, renderer: { ...renderer, html: literal, image: literal } })
const githubMarkdown = new Marked({ breaks: true, renderer })
const tags = [
  'p', 'br', 'hr', 'h3', 'h4', 'h5', 'h6', 'strong', 'em', 'del', 'a', 'pre', 'code', 'span',
  'blockquote', 'ol', 'ul', 'li', 'input', 'table', 'thead', 'tbody', 'tr', 'th', 'td',
]
const attributes = ['href', 'title', 'start', 'align', 'type', 'disabled', 'checked', 'data-syntax']
export function output(text, inline = false) {
  const html = DOMPurify.sanitize(inline ? markdown.parseInline(text) : markdown.parse(text), {
    ALLOWED_TAGS: tags, ALLOWED_ATTR: attributes, ALLOW_DATA_ATTR: false,
  })
  return inline ? html : `<div class="output">${html}</div>`
}

let described = {}
// Issues and PRs mix Markdown with raw HTML. Images become links so opening a task never loads remote content.
export function githubText(text) {
  if (described.text === text) return described.html
  // A parsed document is inert until its sanitized markup reaches the page.
  const { body } = new DOMParser().parseFromString(githubMarkdown.parse(text), 'text/html')
  for (const image of body.querySelectorAll('img')) {
    const alt = image.alt.trim()
    const label = !alt || /^image$/i.test(alt) ? 'Image' : 'Image: ' + alt
    if (image.closest('a')) {
      image.replaceWith(label)
      continue
    }
    const link = body.ownerDocument.createElement('a')
    link.setAttribute('href', image.getAttribute('src'))
    link.textContent = label
    image.replaceWith(link)
  }
  for (const link of body.querySelectorAll('a')) {
    if (/^https?:\/\//i.test(link.getAttribute('href'))) {
      link.target = '_blank'
      link.rel = 'noreferrer'
    } else link.replaceWith(...link.childNodes)
  }
  for (const input of body.querySelectorAll('input')) {
    if (input.type === 'checkbox') input.disabled = true
    else input.remove()
  }
  const html = DOMPurify.sanitize(body.innerHTML, {
    ALLOWED_TAGS: [...tags, 'b', 'i', 'kbd', 'sub', 'sup', 'details', 'summary'],
    ALLOWED_ATTR: [...attributes, 'target', 'rel'], ALLOW_DATA_ATTR: false,
  }).trim()
  described = { text, html }
  return html
}
