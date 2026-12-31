<script>
  import { asset, resolve } from '$app/paths';
  import Meta from '#lib/Meta.svelte';

  let { data } = $props();
  const search = asset('/pagefind/');
</script>

<Meta title="Documentation · lang-api" description="Guides and reference for the lang-api library, command line, gateway and agents." />

<main class="prose">
  <h1>Documentation</h1>
  <!-- Made by Pagefind after the build, so it is not there in `npm run dev`. -->
  <div id="search" data-bundle={search}></div>
  <!-- Added by script, since the build would refuse links to files that are not there yet. -->
  {@html `<script>
    const box = document.querySelector('#search');
    const bundlePath = new URL(box.dataset.bundle, location.href).pathname;
    const style = document.createElement('link');
    style.rel = 'stylesheet';
    style.href = bundlePath + 'pagefind-ui.css';
    const program = document.createElement('script');
    program.src = bundlePath + 'pagefind-ui.js';
    program.onload = () => new PagefindUI({ element: box, bundlePath, showImages: false, showSubResults: true });
    document.head.append(style, program);
  </` + `script>`}

  {#each data.sections as section}
    <h2>{section.title}</h2>
    <ul>
      {#each section.pages as entry}
        <li><a href={resolve('/docs/[...slug]/', { slug: entry.slug })}>{entry.title}</a>: {entry.description}</li>
      {/each}
    </ul>
  {/each}
</main>
