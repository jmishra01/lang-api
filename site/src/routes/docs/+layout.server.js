import { sections, unreleased, version } from '#lib/server/docs.js';

export const load = () => ({
  sections: sections.map(({ title, pages }) => ({
    title,
    pages: pages.map(({ slug, title, description }) => ({ slug, title, description }))
  })),
  // The release that these pages are ahead of, if any.
  ahead: unreleased() ? version() : null
});
