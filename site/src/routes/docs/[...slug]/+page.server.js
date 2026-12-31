import { error } from '@sveltejs/kit';
import { pages, render } from '#lib/server/docs.js';

export const entries = () => pages.map(({ slug }) => ({ slug }));

export async function load({ params }) {
  // A rest parameter keeps the address's trailing slash.
  const slug = params.slug.replace(/\/$/, '');
  return (await render(slug)) ?? error(404, 'No such page');
}
