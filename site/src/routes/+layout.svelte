<script>
  import { resolve } from '$app/paths';
  import '../app.css';

  let { children } = $props();
  const doc = (slug) => resolve('/docs/[...slug]/', { slug });
</script>

<header class="top">
  <nav aria-label="Site">
    <a class="brand" href={resolve('/')}>lang-api</a>
    <a href={resolve('/docs/')}>Docs</a>
    <a href={doc('library')}>Library</a>
    <a href={doc('cli')}>CLI</a>
    <a href={doc('gateway')}>Gateway</a>
    <a href={doc('agents')}>Agents</a>
    <a href="https://docs.rs/lang-api">API reference</a>
    <a href="https://github.com/jmishra01/lang-api">GitHub</a>
  </nav>
</header>

{@render children()}

<footer class="wrap">
  <p>
    <a href={doc('changelog')}>Changelog</a>
    <a href={doc('versioning')}>Versioning</a>
    <a href={doc('roadmap')}>Roadmap</a>
    <a href="https://github.com/jmishra01/lang-api/blob/main/LICENSE">MIT license</a>
  </p>
</footer>
