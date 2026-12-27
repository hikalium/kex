// README.md is what people copy commands from, so every command it shows is run here and
// has to print what the README shows.
//
// The data comes from $KEX_README_DATA:
//   unset        target/site/data, which `make build` wrote
//   published    whatever an installed kex reads by default: the command runs in an empty
//                directory without --data and without $KEX_DATA
//   other        that directory or URL, as $KEX_DATA
// $KEX_README_KEX names the kex program when it is not target/release/kex.
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {mkdtempSync, readFileSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import test from 'node:test';

const readme = readFileSync('README.md', 'utf8');
const program = resolve(process.env.KEX_README_KEX || 'target/release/kex');
const source = process.env.KEX_README_DATA || resolve('target/site/data');

// Runs kex as a reader of the README would: from a directory that is not a checkout.
function kex(args) {
  const cwd = mkdtempSync(join(tmpdir(), 'kex-readme-'));
  const env = {...process.env};
  delete env.KEX_DATA;
  if (source !== 'published') env.KEX_DATA = source;
  try {
    return spawnSync(program, args, {cwd, env, encoding:'utf8', maxBuffer:64 * 1024 * 1024});
  } finally {
    rmSync(cwd, {recursive:true});
  }
}

// The fenced blocks of the README: {language, lines, line}, where line is the number of the
// first line inside the block.
function blocks(text) {
  const found = [];
  let open = null;
  text.split('\n').forEach((line, at) => {
    const fence = line.match(/^```(\S*)\s*$/);
    if (!fence) {
      if (open) open.lines.push(line);
    } else if (open) {
      found.push(open);
      open = null;
    } else {
      open = {language:fence[1], lines:[], line:at + 2};
    }
  });
  assert.equal(open, null, 'README.md ends inside a code block');
  return found;
}

// The commands of the `console` blocks: {command, expected, line}. A line that starts with
// `$ ` is a command, and the lines up to the next one are what it prints. A command with
// no lines after it is shown without its output.
function sessions(text) {
  const found = [];
  for (const block of blocks(text).filter(block => block.language === 'console')) {
    let current = null;
    block.lines.forEach((line, at) => {
      if (line.startsWith('$ ')) {
        current = {command:line.slice(2), expected:[], line:block.line + at};
        found.push(current);
      } else {
        assert.ok(current, `README.md:${block.line + at}: output before any command`);
        current.expected.push(line);
      }
    });
  }
  return found;
}

// The words of a command line. The README uses plain words and quotes only.
function words(command) {
  const found = [];
  const word = /\s*(?:'([^']*)'|"([^"\\$`]*)"|([^\s'"\\$`|&;<>()*?~#]+))/y;
  while (word.lastIndex < command.length) {
    const at = word.lastIndex;
    const match = word.exec(command);
    assert.ok(match, `cannot read ${JSON.stringify(command)} from column ${at + 1} without a shell`);
    found.push(match[1] ?? match[2] ?? match[3]);
  }
  return found;
}

// Whether `actual` is what `expected` shows. A line `...` stands for any number of lines,
// so the lines between two of them have to appear in order, the first ones at the start
// and the last ones at the end.
function shows(expected, actual) {
  const parts = [[]];
  for (const line of expected) {
    if (line === '...') parts.push([]);
    else parts.at(-1).push(line);
  }
  const same = (part, at) => part.every((line, i) => actual[at + i] === line);
  if (parts.length === 1) return actual.length === expected.length && same(parts[0], 0);
  const [first, last] = [parts[0], parts.at(-1)];
  if (!same(first, 0)) return false;
  let at = first.length;
  for (const part of parts.slice(1, -1)) {
    while (at + part.length <= actual.length && !same(part, at)) at++;
    if (at + part.length > actual.length) return false;
    at += part.length;
  }
  return actual.length - last.length >= at && same(last, actual.length - last.length);
}

test('the comparison with the output a README block shows', () => {
  assert.ok(shows(['a', 'b'], ['a', 'b']));
  assert.ok(!shows(['a', 'b'], ['a', 'b', 'c']));
  assert.ok(!shows(['a', 'b'], ['a']));
  assert.ok(shows(['a', '...'], ['a']));
  assert.ok(shows(['a', '...'], ['a', 'b', 'c']));
  assert.ok(!shows(['a', '...'], ['b', 'a']));
  assert.ok(shows(['a', '...', 'c', '...'], ['a', 'b', 'c', 'd']));
  assert.ok(!shows(['a', '...', 'c', '...'], ['a', 'b', 'd']));
  assert.ok(shows(['...', 'c'], ['a', 'c']));
  assert.ok(!shows(['...', 'c'], ['c', 'a']));
  assert.ok(!shows(['a', '...', 'a'], ['a']));
  assert.deepEqual(words(`kex search v6.12 -- '->next' "a b"`), ['kex', 'search', 'v6.12', '--', '->next', 'a b']);
  assert.throws(() => words('kex revs | head'));
});

const shown = sessions(readme);

test('README.md shows the commands this test knows how to run', () => {
  const commands = new Set(shown.map(({command}) => words(command).slice(0, 2).join(' ')));
  // Without these the README no longer shows what kex does, or this test no longer reads it.
  for (const command of ['kex cat', 'kex def', 'kex uses', 'kex log', 'kex refs']) {
    assert.ok(commands.has(command), `README.md has no example of ${command}`);
  }
  for (const {command, line} of shown) {
    assert.equal(words(command)[0], 'kex', `README.md:${line}: ${command} is not a kex command`);
  }
});

for (const {command, expected, line} of shown) {
  test(`README.md:${line}: $ ${command}`, () => {
    const run = kex(words(command).slice(1));
    assert.equal(run.error, undefined);
    assert.equal(run.status, 0, `exit ${run.status} with data from ${source}:\n${run.stderr}`);
    const actual = run.stdout.split('\n');
    assert.equal(actual.pop(), '', 'the output does not end with a newline');
    // Shown without output: the command has to work and to print something.
    if (expected.length === 0) return assert.notEqual(actual.length, 0, 'the command prints nothing');
    assert.ok(shows(expected, actual),
      `README.md:${line} shows\n${expected.join('\n')}\nbut with data from ${source} the command prints\n${actual.slice(0, 40).join('\n')}`);
  });
}

test('every command that README.md names is one that kex --help lists', () => {
  const help = kex(['--help']);
  assert.equal(help.status, 0, help.stderr);
  const listed = new Set([...help.stdout.matchAll(/^ {2}([a-z]+) /gm)].map(match => match[1]));
  assert.ok(listed.has('cat') && listed.has('search'), help.stdout);
  // `kex <command>` anywhere in the text, and the list after "Other commands:".
  const named = [...readme.matchAll(/`kex ([a-z]+)\b[^`]*`/g)].map(match => match[1]);
  const others = readme.match(/^Other commands: ([^]*?)\.\n/m);
  assert.ok(others, 'README.md has no "Other commands:" list');
  named.push(...[...others[1].matchAll(/`([^`]+)`/g)].map(match => match[1]));
  assert.ok(named.length >= 8, named.join(' '));
  for (const name of named) assert.ok(listed.has(name), `README.md names kex ${name}, which kex --help does not list`);
  for (const option of [...readme.matchAll(/`kex (--[a-z]+)`/g)].map(match => match[1])) {
    assert.equal(kex([option]).status, 0, `kex ${option}`);
  }
});

test('every make target that README.md names is in the Makefile', () => {
  const makefile = readFileSync('Makefile', 'utf8');
  const phony = new Set(makefile.match(/^\.PHONY: (.*)$/m)[1].split(' '));
  const named = [...readme.matchAll(/\bmake ([a-z]+)\b/g)].map(match => match[1]);
  assert.ok(named.includes('check') && named.includes('serve'), named.join(' '));
  for (const target of named) assert.ok(phony.has(target), `README.md names make ${target}`);
});
