import { createHash } from 'node:crypto';
import { readFileSync, readdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { defineConfig, mergeConfig } from 'vitest/config';
import base from './vite.config.ts';

// Local opt-in: persist plain source transforms, never test results. Leave the normal npm test
// and hosted CI uncached. A Svelte preprocessor can depend on files other than the component;
// a cache keyed on the component text alone can falsely pass an SSR markup regression.
export default mergeConfig(base, defineConfig({
  test: { fsModuleCache: true },
  plugins: [{
    name: 'loomward-repeat-plain-transforms',
    configureVitest({ defineCacheKeyGenerator }) {
      const hash = createHash('sha256');
      for (const value of [process.version, process.platform, process.arch]) hash.update(value + '\0');
      for (const name of ['package.json', 'package-lock.json', 'tsconfig.json', 'svelte.config.js']) {
        hash.update(readFileSync(fileURLToPath(new URL(name, import.meta.url)))).update('\0');
      }
      // A cached module also stores its resolved import IDs. Adding foo.ts beside foo/index.ts
      // must not keep importing the latter. Hash names (not every source body) in Loomward's
      // import roots; Vitest already hashes individual source bytes. Include nested package
      // and TS resolution options by content. Do not follow symlinks out of these roots.
      const root = dirname(fileURLToPath(new URL('./package.json', import.meta.url)));
      let safeTree = true;
      function inventory(dir: string) {
        const entries = readdirSync(join(root, dir), { withFileTypes: true });
        for (const entry of entries.sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0)) {
          const name = dir + '/' + entry.name;
          hash.update(JSON.stringify([name, entry.isDirectory()])).update('\0');
          if (entry.isDirectory()) inventory(name);
          else if (!entry.isFile()) safeTree = false;
          else if (entry.name === 'package.json' || /^tsconfig(?:\..*)?\.json$/.test(entry.name)) {
            hash.update(readFileSync(join(root, name))).update('\0');
          }
        }
      }
      for (const dir of ['src', 'viz', 'tests', 'scripts', '../contracts', '../fixtures']) inventory(dir);
      const scope = hash.digest('hex');
      defineCacheKeyGenerator(({ id, sourceCode }) =>
        // The unit suite uses raw views, rune modules, environment and file-set globs. Let Vite
        // rebuild those on every process; its Svelte compiler and glob resolver remain authoritative.
        safeTree && /\.(?:[cm]?[jt]s|json)$/.test(id) && !/[?\0]/.test(id) && !/\.svelte(?:\.|$)/.test(id)
        && !/\bimport\s*\.\s*meta\s*\.\s*(?:env|glob)\b/.test(sourceCode)
          ? scope : false);
    },
  }],
}));
