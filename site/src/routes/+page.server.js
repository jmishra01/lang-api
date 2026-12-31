import { version } from '#lib/server/docs.js';

export const load = () => ({ version: version() });
