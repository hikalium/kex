import {mkdir, copyFile, readFile, rm, writeFile} from 'node:fs/promises';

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

const pack = await readFile(`${from}/v6.12/source.pack`);
for (let pos = 0; pos < pack.length; pos += chunkSize) {
  await writeFile(`${to}/v6.12/${pos / chunkSize}.bin`, pack.subarray(pos, pos + chunkSize));
}
