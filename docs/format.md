# Published data format (version 2)

This is the layout that `kex-build` writes and that `kex-data` and the
browser read.

Everything is served as static files. A reader needs plain `GET`, and
uses `Range` when the server supports it.

## Files

| Key | Changes | Content |
| --- | --- | --- |
| `releases` | on every build | The list of published commits. Serve it with `Cache-Control: no-cache`. |
| `pack/<n>` | never | Chunk `n` of the pack, `n` counted from 0 in decimal. May be cached forever. A chunk that holds only indexes is deleted when no kept index needs it (see [retention.md](retention.md)); its number is not used again. |
| `build/blobs`, `build/blobs.new`, `build/tables.new` | on every build | The builder's records: the end of the pack, and the rows a build added. Readers do not use them. |
| `build/blobs.<hex digit>`, `build/tables.<hex digit>` | when the new rows pass one in eight of them | The builder's records. Readers do not use them. |
| `build/index` | when index chunks are added or deleted | The numbers of the chunks that hold only indexes (see [retention.md](retention.md)). Readers do not use it. |
| `ingest/files` | on every build | The Git blob ID, size and path of every published file (see [ingest.md](ingest.md)). Readers do not use it. |
| `_headers` | rarely | Cloudflare Pages headers: CORS, `Range`, and caching of `pack/<n>`. |

## The pack

The pack is one sequence of bytes. It holds zlib streams (RFC 1950), one
per object, with nothing between them. An object is a file's bytes exactly
as Git stores them, the listing of one directory, or the directory table of
one commit. A location is three decimal numbers, `<offset> <packed>
<size>`: the offset of the stream in the pack, its length, and the length
after decompression.

The pack is cut into chunk files of `<chunk size>` bytes: byte `o` of the
pack is byte `o mod <chunk size>` of `pack/<o div chunk size>`. An object
may cross chunk boundaries. A build appends to the pack; it writes the
last, shorter chunk when it ends, and the next build starts at the next
multiple of the chunk size. So a chunk file never changes once published,
and the bytes between the end of one build and the start of the next do not
exist.

A chunk file holds either source (files, listings and directory tables) or
indexes (the objects that tags of `releases` lead to), never both: the
builder ends the chunk file in progress whenever it changes from one to
the other. Source chunks stay published for good. An index chunk is
deleted once no kept index needs it, so a location that a reader got from
an older `releases` may name a file that is gone; the file never comes
back with other bytes.

A file with the same Git blob ID is stored once and shared by every commit
that contains it. So is the listing of a directory whose Git tree ID is the
same, which means the same files and subdirectories all the way down, and a
part of the path search index with the same text. A commit adds the files
that changed, the listings of their directories and of the directories
above, its directory table, and the parts of the path search index from the
first directory that gained or lost a file. For one day of Linux master
between two release candidates (180 files changed) that is 2.3 MB of files
and 0.19 MB of listings and table, where writing every listing again took
2.0 MB.

Within one commit the builder writes the files, the path search index, the
listings and the directory table, and then the indexes, so a commit ends
one chunk file of source and one of indexes.

## `releases`

```text
kex 2 <chunk size>
<name>\t<commit>\t<offset> <packed> <size>[\t<tag>:<offset> <packed> <size>]...
```

One row per published commit, with the location of its directory table.
`<name>` is the series, such as `v6.12` or `master`: 1 to 64 of `A-Z a-z
0-9 . _ -`, not starting with `.` or `-`, and not 40 hex digits. The first
row with a given name is the latest commit of that series; later rows keep
permalinks to older commits working. A commit appears once.

After the directory table a row may name further objects of the commit,
such as search indexes, each as a tag (1 to 32 of `a-z 0-9 . -`, distinct
within the row) and a location. A reader skips tags it does not know. An
index in several parts uses one tag per part, such as `paths.0` and
`paths.1`; the part of a tag before its first `.` names the index, and the
tags of one index are kept or removed together. `Writer::release` takes
them in its `extra` argument.

Only the latest commit of a series is sure to have indexes. When a commit
stops being the latest, its row stays, with the same directory table, and
loses the tags of the indexes whose chunks are deleted. A reader treats a
missing tag as "this commit has no such index" and still shows the code.

## Directory table

```text
<directory>\t<offset> <packed> <size>
```

One row per directory of the commit, with the location of its listing. The
root is the empty path and comes first. Rows are sorted by path as bytes,
so a reader finds a directory by binary search.

## Listing

```text
<name>/
<name>\t<offset> <packed> <size> <lines> <kind>
```

The children of one directory, sorted by name as bytes. A row ending in
`/` is a subdirectory. Any other row is a file with the location of its
bytes, the number of lines it is shown with (never zero), and how it is
shown: `text`, `hex` (contains a NUL byte; 16 bytes per line), `bytes` (not
UTF-8; read as Latin-1), `link` (symbolic link; the bytes are the target)
or `empty`.

Paths use `A-Z a-z 0-9 / . _ - , +` and space, the characters a permalink
can carry.

## Path search index

```text
<directory>/
<name>
```

Every file path of the commit, without locations, for searching paths
without reading every listing. A row ending in `/` starts a directory (`/`
alone is the root) and the rows after it are the files directly inside,
sorted by name as bytes. Directories are sorted by path as bytes. A
directory without files of its own has no rows.

The index is cut between directories into parts of about 256 KiB of text.
The cuts are counted from the start, so the parts before the first
directory that gained or lost a file are the parts of the commit before,
and are stored once.
Part `n` is the object that the release row names with the tag
`paths.<n>`, `n` counted from 0, and the parts continue each other in
order. `kex_format::paths` reads and writes them. A reader fetches all
parts with the first search; for Linux v6.12 they are 6 parts and 370 KiB
in the pack.

## Reading a file

1. Fetch `releases` and find the row for the commit or the series.
2. Read the directory table at the row's location.
3. Find the file's directory in the table and read its listing.
4. Find the file's row and read its bytes.

To read a location, repeat for the chunks it touches: with `skip = offset
mod chunk size`, take `min(left, chunk size - skip)` bytes of
`pack/<offset div chunk size>` starting at `skip`. Concatenate the pieces
and decompress. The result must be exactly `<size>` bytes.
`kex_core::first_piece` computes each step, and its properties are proved
in Lean.

For Linux v6.12 (86,680 files in 5,758 directories) the pack is 277 MB.
The directory table and all listings together are 1.8 MB of it; the table
is 72 KiB and one listing is typically a few hundred bytes.

## Definition index

The tag `defs` in a row of `releases` gives the location of the commit's
definition table. A reader finds the candidates of a name with the table
and one bucket.

```text
<key>\t<offset> <packed> <size>
```

The definition table has one row per bucket, sorted by key as bytes. The
first row's key is empty; a bucket holds the names from its row's key up
to the next row's. A key is the shortest start of the bucket's first name
that sorts after the last name of the bucket before, which keeps the table
small (87 kB instead of 99 kB for Linux v6.12); a table whose keys are the
whole first names reads the same way.

```text
<name>\t<kind>\t<path>\t<line>\t<condition>
```

A bucket has one row per definition candidate, sorted by name, path, line
and kind, without repeats. `<name>` is a C identifier of at most 255
bytes. `<kind>` is one of `function`, `variable`, `struct`, `union`,
`enum`, `enumerator`, `typedef`, `macro` and `label` (a label of an
assembly file). `<line>` is the line of the name, counted from 1.
`<condition>` is the `#if` condition of that line within its file as a C
preprocessor expression, such as `defined(CONFIG_SMP) && !defined(MODULE)`;
it is empty when the line is unconditional, and never holds a tab.
`docs/scanner.md` says what `kex-build` records as a candidate.

A name starts a new bucket when the upper 10 bits of the 32-bit FNV-1a
hash of its bytes are zero, about one name in 1,024, so the boundaries
depend on the names alone.

For Linux v6.12 the index holds 7,222,843 candidates in 55 MB of the pack:
a table of 87 kB (190 kB unpacked) and about 7,000 buckets of 8 kB each on
average.

### Laid over the index of another commit

A full index for every commit would add those 55 MB each time, although
one changed line moves the line numbers of only one file. A commit whose
sources are nearly those of a commit published before shares that
commit's index, the base:

| Tag | Object |
| --- | --- |
| `defs` | The definition table of the base, at the location the base's row gives |
| `defs.d` | A definition table, of the same form, for the sources that changed or were added |
| `defs.d.gone` | The paths of the base whose rows are void, one per line, ascending: the sources that changed or are gone |

`defs.d` is absent when no source that changed or was added defines
anything, and `defs.d.gone` when no source changed or is gone. A reader
finds the candidates of a name in the index of `defs`, drops the ones
whose path is in `defs.d.gone`, adds the ones it finds in the index of
`defs.d`, and sorts by path, line and kind. That is two tables, two
buckets and the list of paths. A base is always a full index, never one
laid over another.

`kex-build` takes as the base the published commit with a full index whose
sources differ least, and writes a full index when more than one source
in eight differs or no commit can be a base. To compare, it records the
blob ID and path of every scanned source of a commit with a full index in
`build/defs/<commit>` (4.7 MB for v6.12), next to `build/blobs`; a reader
does not use it. Without the record a commit is not a base.

After the full index of v6.12, the index of v6.12.1 (3 sources differ)
takes 2.8 kB, that of v6.12.20 (3,365 sources) 4.1 MB, and v6.13 gets a
full index again.

## Text index

The tag `text` in a row of `releases` gives the location of the root of the
commit's full-text index: grams of 3 to 6 bytes, each with the list of the
files that contain it. [text-index.md](text-index.md) describes its parts
and how a reader searches with them.

A commit whose files are nearly those of a commit published before shares
that commit's index: `text` is the base's root, `text.d.files` lists the
files that differ, and `text.d` is the root of an index of only those.

Its posting lists are the one exception to "one zlib stream per object":
they are stored in the pack as they are, one after another, and a reader
fetches a list by the offset and length that the index gives. They are
already coded compactly, and there are millions of them.

## Indexes described elsewhere

The same rows of `releases` name the indexes that other documents
describe. Each is read in parts, like the ones above.

| Tag | Index | Written by | Document |
| --- | --- | --- | --- |
| `uses`, `uses.paths`, `uses.d`, `uses.d.files`, `uses.d.paths` | Which files mention a name | `kex-build` | [uses.md](uses.md) |
| `history` | The commits that changed a file, and the mails they link | `kex-history-build --data` | [history-index.md](history-index.md) |
| `lines` | The commit that last changed each line | `kex-lines-build --data` | [line-index.md](line-index.md) |
| `mail` | Threads of mails and the versions of a patch series | `kex-mail-build index` | [mail-index.md](mail-index.md) |

## Kbuild index

The tag `kbuild` in a row of `releases` gives the location of the commit's
Kbuild table. It has the shape of the definition table, with paths in
place of names, and a reader finds the rules of a file with the table and
one bucket.

```text
<path>\t<arch>\t<condition>\t<makefile>\t<line>
```

A bucket has one row per rule, sorted by path, architecture, condition,
Makefile and line, without repeats. A rule says that line `<line>` of
`<makefile>` compiles the source file `<path>` when `<condition>` holds;
the condition covers the file and every directory above it. `<arch>` is
`x86_64`, `arm64`, `riscv64` or `ppc64`, or `*` when the rule is the same
for all four. A file is compiled when any of its rules holds. A path
without rows is a file that Kbuild does not compile into the kernel or a
module for these architectures, such as a header or a host tool.

```text
condition = and { " || " and }
and       = term { " && " term }
term      = "1" | "0"            always, never
          | SYMBOL               y or m (for a string or number: not n)
          | "!" SYMBOL           neither
          | SYMBOL "=y" | SYMBOL "=m" | SYMBOL "!=y" | SYMBOL "!=m"
          | SYMBOL "=" STRING | SYMBOL "!=" STRING
          | "?(" text ")"        something that is not a CONFIG_ symbol
          | "!" term | "(" condition ")"
```

`kex_format::kbuild::eval` evaluates a condition when only some symbols
are known. A path starts a new bucket when the upper 7 bits of the FNV-1a
hash of its bytes are zero, about one path in 128.

For Linux v6.12 the index holds 28,890 rules of 28,781 files in 0.37 MB of
the pack.

## Limits a reader enforces

- A file is at most 32 MiB after decompression, and so is a table, a
  listing or a bucket.
- `<packed>` is at least 1, `<lines>` is between 1 and `<size> + 1`, and
  `<offset> + <packed>` fits in 64 bits.
- Numbers are decimal without leading zeros or signs.
- A reader rejects a list, table or listing with any malformed row rather
  than skipping the row.

## `build/blobs` and `build/tables`

```text
build/blobs                end <offset where the next build appends>
build/blobs.<hex digit>    <blob ID> <1 for a symbolic link, else 0> <offset> <packed> <size> <lines> <kind>
build/blobs.new            rows
                           <rows like those of build/blobs.<hex digit>>
build/tables.<hex digit>   <ID> <offset> <packed> <size>
build/tables.new           rows
                           <rows like those of build/tables.<hex digit>>
```

`build/blobs` is one line. The rows that say where each Git blob is stored
are spread over 16 files by the first hex digit of the blob ID, sorted
within each file, so that no file comes near the 25 MiB that Cloudflare
Pages accepts: for Linux a row is about 71 bytes, 145,000 blobs of two
series make 10 MB in all, and a year of updates adds about 400,000 rows.

`build/tables` says where the listings and the parts of the path search
index are, in the same 16 files. The ID of a listing is the Git ID of the
directory's tree, and the ID of a part of the path search index is the Git
blob ID of its text. The builder uses a row only when its `<size>` is the
size of the text it is about to write.

A build does not write the 16 files of a record again. It writes the rows
they do not hold to `<name>.new`, after the line `rows`, sorted. When those
rows are more than one in eight of the rows in the 16 files, it writes all
rows to the 16 files and leaves `<name>.new` with its first line alone. A
publisher uploads the files that changed, so a day of Linux master costs
20 kB of records instead of 7 MB. A data directory without `build/tables`
or the `.new` files is one from an earlier builder: the next build writes
every listing of its commit once and shares them from then on.

With `releases` and these files `kex-build` adds a commit to an existing
data directory without the chunk files: it reuses stored blobs and writes
only new chunks. Upload the new `pack/<n>` files first, then the files
under `build/`, then `releases`, so that readers never see a list that
points at bytes which are not there yet.
