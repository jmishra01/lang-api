<script>
  import { resolve } from '$app/paths';
  import Meta from '#lib/Meta.svelte';

  let { data } = $props();
</script>

<Meta title="{data.title} · lang-api" description={data.description} />

<main class="prose" data-pagefind-body>
  {#if data.ahead}
    <p class="note ahead" data-pagefind-ignore>
      These pages follow the <code>main</code> branch. The changelog lists
      <a href="{resolve('/docs/[...slug]/', { slug: 'changelog' })}#unreleased">what {data.ahead} does not have yet</a>.
    </p>
  {/if}
  {@html data.html}
  {#if data.file}
    <p class="edit">
      <a href="https://github.com/jmishra01/lang-api/blob/main/{data.file}">View this page on GitHub</a>
    </p>
  {/if}
</main>

{#if data.toc.length > 1}
  <nav class="toc" aria-label="On this page">
    <p>On this page</p>
    <ul>
      {#each data.toc as entry}
        <li><a href="#{entry.id}">{entry.text}</a></li>
      {/each}
    </ul>
  </nav>
{/if}
