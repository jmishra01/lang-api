<script>
  import { resolve } from '$app/paths';
  import { page } from '$app/state';

  let { data, children } = $props();
</script>

{#snippet menu()}
  {#each data.sections as section}
    <p>{section.title}</p>
    <ul>
      {#each section.pages as entry}
        <li>
          <a
            href={resolve('/docs/[...slug]/', { slug: entry.slug })}
            aria-current={page.params.slug?.replace(/\/$/, '') === entry.slug ? 'page' : undefined}>{entry.title}</a>
        </li>
      {/each}
    </ul>
  {/each}
{/snippet}

<div class="docs">
  <details class="menu">
    <summary>All pages</summary>
    <nav aria-label="Documentation">{@render menu()}</nav>
  </details>
  <nav class="side" aria-label="Documentation">{@render menu()}</nav>
  {@render children()}
</div>
