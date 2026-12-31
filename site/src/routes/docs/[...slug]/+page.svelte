<script>
  let { data } = $props();
</script>

<svelte:head>
  <title>{data.title} · lang-api</title>
</svelte:head>

<main class="prose">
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
