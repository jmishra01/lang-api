import { resolve } from '$app/paths';
import { pages } from '#lib/server/docs.js';
import { origin } from '#lib/site.js';

export const prerender = true;
export const trailingSlash = 'never';

export function GET({ url }) {
  // Paths are relative to this file while the site is built.
  const here = origin + url.pathname;
  const paths = [resolve('/'), resolve('/docs/'), ...pages.map(({ slug }) => resolve('/docs/[...slug]/', { slug }))];
  const urls = paths.map((path) => `  <url><loc>${new URL(path, here)}</loc></url>`).join('\n');
  const xml = `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${urls}\n</urlset>\n`;
  return new Response(xml, { headers: { 'content-type': 'application/xml' } });
}
