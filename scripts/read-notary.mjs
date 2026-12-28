// notarytool may print diagnostics before the response object.
import { readFileSync, writeFileSync } from 'node:fs';
const [input, output] = process.argv.slice(2);
const raw = readFileSync(input, 'utf8');
const start = raw.indexOf('{');
if (start < 0) throw Error('Missing notary JSON');
const document = JSON.parse(raw.slice(start));
if (output) writeFileSync(output, JSON.stringify(document, null, 2) + '\n');
else if (document.status !== 'Accepted') throw Error('Alan.app notarization failed');
console.log(document.id ?? '');
console.log(document.status ?? '');
