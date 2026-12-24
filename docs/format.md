# Published data format (version 2)

This is the layout that `kex-build` writes and that `kex-data` reads. The
browser still reads the older `v6.12/index.z` and `v6.12/source.pack`
until it moves to this layout.

Everything is served as static files. A reader needs plain `GET`, and
uses `Range` when the server supports it.

## Files

| Key | Changes | Content |
| --- | --- | --- |
| `releases` | on every build | The list of published commits. Serve it with `Cache-Control: no-cache`. |
| `pack/<n>` | never | Chunk `n` of the pack, `n` counted from 0 in decimal. May be cached forever. |
| `build/blobs` | on every build | The builder's record. Readers do not use it. |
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

A file with the same Git blob ID is stored once and shared by every commit
that contains it.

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
`paths.1`. `Writer::release` takes them in its `extra` argument.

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
The directory table and all listings together are 1.8 MB of it; one
listing is typically a few hundred bytes.

## Limits a reader enforces

- A file is at most 32 MiB after decompression, and so is a table or a
  listing.
- `<packed>` is at least 1, `<lines>` is between 1 and `<size> + 1`, and
  `<offset> + <packed>` fits in 64 bits.
- Numbers are decimal without leading zeros or signs.
- A reader rejects a list, table or listing with any malformed row rather
  than skipping the row.

## `build/blobs`

```text
end <offset where the next build appends>
<blob ID> <1 for a symbolic link, else 0> <offset> <packed> <size> <lines> <kind>
```

With `releases` and this file `kex-build` adds a commit to an existing
data directory without the chunk files: it reuses stored blobs and writes
only new chunks. Upload the new `pack/<n>` files first, then `build/blobs`,
then `releases`, so that readers never see a list that points at bytes
which are not there yet.
