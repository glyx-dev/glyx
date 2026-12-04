// The JSON schema that checks glyx.config.json in the VS Code extension and the TypeScript types of glyx.config.ts describe the same keys.
// They are written by hand, and each used to lag the other (a window.renderMode the schema refused; a menubar capability the types refused).
import { test, expect } from 'bun:test';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const schema = JSON.parse(readFileSync(join(root, 'tools/vscode-glyx/schemas/glyx.config.schema.json'), 'utf8'));
const types = readFileSync(join(root, 'js/packages/@glyx/config/src/index.ts'), 'utf8');

const schemaKeys = new Set();
(function walk(node) {
  if (!node || typeof node !== 'object') return;
  if (node.properties) for (const k of Object.keys(node.properties)) schemaKeys.add(k);
  for (const v of Object.values(node)) walk(v);
})(schema);

// Members of the interfaces: two-space indent, `name?:` or `name:`. Inline object types (the `fonts` entry) are not matched.
const typeKeys = new Set([...types.matchAll(/^ {2}([A-Za-z_][A-Za-z0-9_]*)\??:/gm)].map((m) => m[1]));
const INLINE_IN_TYPES = ['src', 'family'];   // `fonts?: (string | { src: string; family?: string })[]`

test('every key the config types declare is in the JSON schema', () => {
  expect([...typeKeys].filter((k) => !schemaKeys.has(k)).sort()).toEqual([]);
});

test('every key in the JSON schema is in the config types', () => {
  expect([...schemaKeys].filter((k) => !typeKeys.has(k) && !INLINE_IN_TYPES.includes(k)).sort()).toEqual([]);
});
