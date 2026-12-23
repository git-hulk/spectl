import Prism from 'prismjs/components/prism-core.js'
import 'prismjs/components/prism-markup.js'
import 'prismjs/components/prism-css.js'
import 'prismjs/components/prism-clike.js'
import 'prismjs/components/prism-javascript.js'
import 'prismjs/components/prism-typescript.js'
import 'prismjs/components/prism-jsx.js'
import 'prismjs/components/prism-tsx.js'
import 'prismjs/components/prism-json.js'
import 'prismjs/components/prism-yaml.js'
import 'prismjs/components/prism-toml.js'
import 'prismjs/components/prism-ini.js'
import 'prismjs/components/prism-graphql.js'
import 'prismjs/components/prism-sql.js'
import 'prismjs/components/prism-bash.js'
import 'prismjs/components/prism-shell-session.js'
import 'prismjs/components/prism-powershell.js'
import 'prismjs/components/prism-log.js'
import 'prismjs/components/prism-diff.js'
import 'prismjs/components/prism-rust.js'
import 'prismjs/components/prism-python.js'
import 'prismjs/components/prism-go.js'
import 'prismjs/components/prism-c.js'
import 'prismjs/components/prism-cpp.js'
import 'prismjs/components/prism-csharp.js'
import 'prismjs/components/prism-java.js'
import 'prismjs/components/prism-kotlin.js'
import 'prismjs/components/prism-ruby.js'
import 'prismjs/components/prism-swift.js'
import 'prismjs/components/prism-lua.js'
import 'prismjs/components/prism-docker.js'
import 'prismjs/components/prism-makefile.js'
import 'prismjs/components/prism-markdown.js'

Prism.manual = true
Prism.languages.rs = Prism.languages.rust
Prism.languages.console = Prism.languages['shell-session']
// Plain names such as comment and section also style the page.
Prism.hooks.add('wrap', (env) => { env.classes = env.classes.slice(1).map((name) => 'token-' + name) })
// Codex reports each command as one quoted argument, such as zsh -lc "cargo test".
Prism.languages.insertBefore('bash', 'string', {
  script: {
    pattern: /((?:^|\/)(?:ba|z)?sh\s+-\w*c\s+)(["'])[\s\S]*\2\s*$/,
    lookbehind: true,
    greedy: true,
    inside: { delimiter: /^["']|["']\s*$/, rest: Prism.languages.bash },
  },
})
Prism.languages.insertBefore('bash', 'function', {
  tool: {
    pattern: /(^|[\s;|&(])(?:bun|gh|go|jq|npx|pytest|python3?|rg|rustc|tsc|uv)(?=$|[\s;|&)])/,
    lookbehind: true,
    alias: 'function',
  },
})
// The log grammar knows only uppercase levels. Compilers and test runners also write "error:" and "ok".
Prism.languages.insertBefore('log', 'string', {
  result: [
    { pattern: /\b\w*[Ee]rror(?=[:[])|\bFAIL(?:ED)?\b|\bpanicked\b/, alias: ['level', 'error'] },
    { pattern: /\b[Ww]arning(?=:)/, alias: ['level', 'warning'] },
    { pattern: /(^|\.\.\. |test result: )ok\b|\bPASS(?:ED)?\b/m, lookbehind: true, alias: 'inserted' },
  ],
})

export default Prism
