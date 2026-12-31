// Builds the documentation pages from the repository's own Markdown, at build time.
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { Marked } from 'marked';
import { createHighlighter } from 'shiki';

// The build runs in site/.
const root = path.resolve('..');
const github = 'https://github.com/jmishra01/lang-api';
const read = (file) => readFileSync(path.join(root, file), 'utf8');

const examples = [
  'crates/lang-api/examples/chat.rs',
  'crates/lang-api/examples/tools.rs',
  'crates/lang-api/examples/extract.rs',
  'crates/lang-api-agent/examples/mcp_server.rs'
];

export const sections = [
  {
    title: 'Library',
    pages: [
      { slug: 'library', description: 'Call models from Rust: conversations, streaming, tools, typed replies, images and errors.', title: 'Library guide', file: 'docs/library.md' },
      { slug: 'providers', description: 'The providers lang-api reaches, their API keys, and the settings each one supports.', title: 'Providers', file: 'site/content/providers.md' },
      { slug: 'examples', description: 'Whole Rust programs: a chat, a tool call, typed extraction and an MCP server.', title: 'Examples' }
    ]
  },
  { title: 'Command line', pages: [{ slug: 'cli', description: 'Ask a model from a terminal or a script with the lang-api command.', title: 'Command line guide', file: 'docs/cli.md' }] },
  {
    title: 'Gateway',
    pages: [
      { slug: 'gateway', description: 'Run the gateway: model names, keys, budgets, caching, metrics and a container.', title: 'Gateway guide', file: 'docs/gateway.md' },
      { slug: 'gateway/reference', description: 'Every setting, endpoint, metric and limit of the gateway.', title: 'Gateway reference', file: 'crates/lang-api-gateway/README.md' },
      { slug: 'gateway/benchmarks', description: 'What the gateway adds to a request, measured.', title: 'Benchmarks', file: 'docs/benchmarks.md' }
    ]
  },
  { title: 'Agents', pages: [{ slug: 'agents', description: 'The tool loop: limits, sessions, approval, subagents and MCP.', title: 'Agents', file: 'crates/lang-api-agent/README.md' }] },
  {
    title: 'Project',
    pages: [
      { slug: 'changelog', description: 'What changed in each release.', title: 'Changelog', file: 'CHANGELOG.md' },
      { slug: 'versioning', description: 'What a version number promises, and how that is checked.', title: 'Versioning', file: 'VERSIONING.md' },
      { slug: 'roadmap', description: 'What is done, what is next and why.', title: 'Roadmap', file: 'ROADMAP.md' }
    ]
  }
];

export const pages = sections.flatMap((section) => section.pages);

/** Whether these pages, built from `main`, describe changes that no release has yet. */
export const unreleased = () => /^## Unreleased\n+- /m.test(read('CHANGELOG.md'));

export const version = () => read('Cargo.toml').match(/^version = "([^"]+)"/m)[1];

/** Where a link in `file` leads, written relative to the page `slug`. */
function link(href, file, slug) {
  if (href.startsWith('#')) return href;
  const own = href.match(new RegExp(`^${github}/(?:blob|tree)/main/(.*)$`));
  if (!own && /^[a-z]+:/i.test(href)) return href;

  const [target, anchor] = (own ? own[1] : href).split('#');
  const source = own ? path.posix.normalize(target) : path.posix.join(path.posix.dirname(file), target);
  const to = (route, hash) =>
    `${path.posix.relative(`docs/${slug}`, route) || '.'}/${hash ? `#${hash}` : ''}`;

  const page = pages.find((p) => p.file === source);
  if (page) return to(`docs/${page.slug}`, anchor);
  if (examples.includes(source)) return to('docs/examples', path.posix.basename(source, '.rs'));
  return `${github}/blob/main/${source}${anchor ? `#${anchor}` : ''}`;
}

const escape = (text) =>
  text.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');

// The anchors GitHub gives headings, so that links written for GitHub work here.
function slugger() {
  const seen = new Map();
  return (text) => {
    const base = text.toLowerCase().replace(/[^\p{L}\p{N}\s_-]/gu, '').replace(/\s/g, '-');
    const count = seen.get(base) ?? 0;
    seen.set(base, count + 1);
    return count ? `${base}-${count}` : base;
  };
}

const languages = { rust: 'rust', toml: 'toml', bash: 'bash', console: 'shellsession', python: 'python', json: 'json' };
let highlighter;

export async function highlight() {
  highlighter ??= createHighlighter({
    themes: ['github-light-high-contrast', 'github-dark'],
    langs: Object.values(languages)
  });
  const shiki = await highlighter;
  return (code, info = '') => {
    const name = info.split(/[,\s]/)[0];
    // Lines that rustdoc hides are not for the reader.
    if (name === 'rust') code = code.replace(/^[ \t]*#( .*)?(\n|$)/gm, '');
    return shiki.codeToHtml(code, {
      lang: languages[name] ?? 'text',
      themes: { light: 'github-light-high-contrast', dark: 'github-dark' },
      defaultColor: false
    });
  };
}

function examplesMarkdown() {
  const parts = examples.map((file) => {
    const lines = read(file).split('\n');
    const end = lines.findIndex((line) => !line.startsWith('//!'));
    const about = lines.slice(0, end).map((line) => line.slice(4)).join('\n');
    const code = lines.slice(end).join('\n').trim();
    const name = path.basename(file, '.rs');
    return `## ${name}\n\n${about}\n\n\`\`\`rust\n${code}\n\`\`\`\n\n[Source](${github}/blob/main/${file}?plain=1)`;
  });
  return `# Examples\n\nWhole programs from the repository. Those that call a model need the key of its provider.\n\n${parts.join('\n\n')}`;
}

export async function render(slug) {
  const page = pages.find((p) => p.slug === slug);
  if (!page) return null;
  const source = page.file ? read(page.file) : examplesMarkdown();
  const code = await highlight();
  const anchor = slugger();
  const toc = [];

  const marked = new Marked({
    renderer: {
      heading({ tokens, depth }) {
        const html = this.parser.parseInline(tokens);
        const text = html.replace(/<[^>]+>/g, '').replace(/&amp;/g, '&').replace(/&#39;/g, "'").replace(/&quot;/g, '"');
        const id = anchor(text);
        if (depth === 2) toc.push({ id, text });
        return `<h${depth} id="${id}">${html}</h${depth}>\n`;
      },
      link({ href, tokens }) {
        const to = href.includes('?plain=1') ? href : link(href, page.file ?? 'README.md', slug);
        return `<a href="${escape(to)}">${this.parser.parseInline(tokens)}</a>`;
      },
      code: ({ text, lang }) => code(text, lang),
      table(token) {
        // Wide tables scroll by themselves on small screens.
        const row = (cells) => `<tr>${cells.map((cell) => this.tablecell(cell)).join('')}</tr>`;
        return `<div class="scroll"><table><thead>${row(token.header)}</thead><tbody>${token.rows.map(row).join('')}</tbody></table></div>\n`;
      }
    }
  });

  return { title: page.title, description: page.description, html: marked.parse(source), toc, file: page.file };
}
