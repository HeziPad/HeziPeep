// Part of `npm run check`: every language has the same {placeholders} as English for every
// key (TypeScript already makes sure every key exists), and errors.ts only names real keys.
import { readFileSync } from "node:fs";

const dir = new URL("../src/lib/i18n/", import.meta.url);
const entries = (file) =>
  new Map([...readFileSync(new URL(file, dir), "utf8").matchAll(/^\s+"([^"]+)": "((?:[^"\\]|\\.)*)",$/gm)].map((m) => [m[1], m[2]]));
const holes = (s) => [...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort().join(",");

const en = entries("en.ts");
let bad = 0;
for (const file of ["he.ts"]) {
  const other = entries(file);
  for (const [k, v] of en) {
    if (!other.has(k)) continue; // a missing key is a type error already
    if (holes(v) !== holes(other.get(k))) {
      console.error(`${file}: "${k}" has {${holes(other.get(k))}}, English has {${holes(v)}}`);
      bad++;
    }
  }
}
for (const m of readFileSync(new URL("errors.ts", dir), "utf8").matchAll(/, "(err\.[^"]+)"\]/g)) {
  if (!en.has(m[1])) {
    console.error(`errors.ts: unknown key ${m[1]}`);
    bad++;
  }
}
if (bad) process.exit(1);
console.log(`i18n: ${en.size} texts, placeholders match`);
