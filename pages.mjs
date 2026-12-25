import {cp, mkdir, copyFile, readFile, rm, writeFile} from 'node:fs/promises';

const from = 'target/site';
const to = 'target/pages';
const chunkSize = 256 * 1024;

await rm(to, {recursive:true, force:true});
await mkdir(`${to}/data`, {recursive:true});
for (const asset of ['app.js', 'style.css', 'kex.wasm', 'data/releases']) {
  await copyFile(`${from}/${asset}`, `${to}/${asset}`);
}
// The pack is already cut into chunk files. The builder's records under build/ are not published.
await cp(`${from}/data/pack`, `${to}/data/pack`, {recursive:true});
const html = await readFile(`${from}/index.html`, 'utf8');
await writeFile(`${to}/index.html`, html.replace('<html ', `<html data-chunk-size="${chunkSize}" `));

async function split(source, dir) {
  const pack = await readFile(source);
  await mkdir(dir, {recursive:true});
  for (let pos = 0; pos < pack.length; pos += chunkSize) {
    await writeFile(`${dir}/${pos / chunkSize}.bin`, pack.subarray(pos, pos + chunkSize));
  }
}
for (const version of ['v6.12', 'v6.6']) {
  await mkdir(`${to}/${version}`, {recursive:true});
  await copyFile(`${from}/${version}/history.z`, `${to}/${version}/history.z`);
  await split(`${from}/${version}/history.pack`, `${to}/${version}/history`);
}
// The line index, which only v6.12 has. The page reads the copy in the pack; this one is for a release list without it.
await copyFile(`${from}/v6.12/lines.z`, `${to}/v6.12/lines.z`);
await split(`${from}/v6.12/lines.pack`, `${to}/v6.12/lines`);
