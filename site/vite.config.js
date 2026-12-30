import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';

export default defineConfig({
  plugins: [
    sveltekit({
      adapter: adapter(),
      // GitHub Pages serves a project site under its name, such as /lang-api.
      paths: { base: process.env.BASE_PATH ?? '' }
    })
  ]
});
