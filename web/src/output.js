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
const markdown = new Marked({
  breaks: true,
  renderer: {
    html: ({ text }) => esc(text),
    image: ({ text }) => esc(text),
    codespan: ({ text }) => `<code>${syntax(text, 'bash')}</code>`,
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
  },
})
export function output(text, inline = false) {
  const html = DOMPurify.sanitize(inline ? markdown.parseInline(text) : markdown.parse(text), {
    ALLOWED_TAGS: [
      'p', 'br', 'hr', 'h3', 'h4', 'h5', 'h6', 'strong', 'em', 'del', 'a', 'pre', 'code', 'span',
      'blockquote', 'ol', 'ul', 'li', 'input', 'table', 'thead', 'tbody', 'tr', 'th', 'td',
    ],
    ALLOWED_ATTR: ['href', 'title', 'start', 'align', 'type', 'disabled', 'checked', 'data-syntax'],
    ALLOW_DATA_ATTR: false,
  })
  return inline ? html : `<div class="output">${html}</div>`
}
