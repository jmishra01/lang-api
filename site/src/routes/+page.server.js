import * as samples from '#lib/samples.js';
import { highlight, version } from '#lib/server/docs.js';

const languages = {
  libraryToml: 'toml',
  libraryRust: 'rust',
  cli: 'bash',
  gatewayRun: 'bash',
  gatewayDocker: 'bash',
  gatewayCurl: 'bash',
  agentToml: 'toml',
  agentRust: 'rust'
};

export async function load() {
  const code = await highlight();
  const html = Object.entries(languages).map(([name, language]) => [name, code(samples[name], language)]);
  return { version: version(), samples: Object.fromEntries(html) };
}
