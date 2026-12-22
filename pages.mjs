import {mkdir, copyFile, readFile, rm, writeFile} from 'node:fs/promises';
import {createReadStream} from 'node:fs';

const from = 'target/site';
const to = 'target/pages';
const chunkSize = 256 * 1024;

await rm(to, {recursive:true, force:true});
await mkdir(`${to}/v6.12`, {recursive:true});
for (const asset of ['app.js', 'style.css', 'scene.svg', 'kex.wasm', 'v6.12/index.z']) {
  await copyFile(`${from}/${asset}`, `${to}/${asset}`);
}
const html = await readFile(`${from}/index.html`, 'utf8');
await writeFile(`${to}/index.html`, html.replace('<html ', `<html data-chunk-size="${chunkSize}" `));

let part = 0;
for await (const bytes of createReadStream(`${from}/v6.12/source.pack`, {highWaterMark:chunkSize})) {
  await writeFile(`${to}/v6.12/${part++}.bin`, bytes);
}
