import { sections } from '#lib/server/docs.js';

export const load = () => ({
  sections: sections.map(({ title, pages }) => ({ title, pages: pages.map(({ slug, title }) => ({ slug, title })) }))
});
