# kex - Kernel source explorer

kex is a browser and command line tool for reading Linux kernel sources.
It finds definitions and references, and links each line to the commit
that last changed it and to the mailing list thread behind that commit.

Try it at <https://kex.hikalium.dev/>.

![kex showing schedule() in kernel/sched/core.c of Linux v6.12](docs/screenshot.png)

Every link pins a commit, a path and a line range, so it keeps pointing
at the same lines:

    #/linux/adc218676eef25575469234709c2d87185ca223a/kernel/sched/core.c:L6775-L6788

Without a selection, the page opens the `README` of the newest published
series: `master`, or else the highest version.

All data is served as static files. There is no server-side code; the
browser and the `kex` command fetch only the byte ranges they need.

## Build

Requirements:

- Rust, with the version and targets that `rust-toolchain.toml` pins
- Git, GNU Make 4.3 or later, Node.js 22.18 or later
- Chromium and `npm ci`, for `make check` only

```sh
make serve      # build, then serve http://127.0.0.1:8080/
make check      # rustfmt, clippy, unit, Wasm and browser tests
```

The first build fetches Linux v6.12 from GitHub and writes the data to
`target/site/data/`. Nothing under `target/` is committed.

Set `CHROMIUM` if the browser is not at `/usr/bin/chromium`, and `PORT`
to serve on another port than 8080.

## Command line

```sh
cargo install --locked --git https://github.com/hikalium/kex kex-cli
```

This installs the `kex` command. The package name `kex-cli` is needed
because the repository holds other programs too. From a checkout,
`cargo install --locked --path crates/kex-cli` installs the same command.

Print lines with context:

```console
$ kex cat v6.12:kernel/sched/core.c:L6775-L6777 -C 1
6774-
6775:asmlinkage __visible void __sched schedule(void)
6776:{
6777:	struct task_struct *tsk = current;
6778-
```

Find where a name is defined. The last columns are the Kbuild condition
and whether the candidate applies to the architecture:

```console
$ kex def v6.12 __switch_to --arch arm64
v6.12:arch/arm64/kernel/process.c:L572	function	__switch_to		1	applies
v6.12:arch/arm/kernel/entry-armv.S:L511	function	__switch_to			other
v6.12:arch/arm/kernel/entry-v7m.S:L105	function	__switch_to			other
...
```

Find where an identifier is used (`--count` prints lines and files):

```console
$ kex uses v6.12 schedule -n 3
arch/alpha/kernel/entry.S:557:	jsr	$26, schedule
arch/alpha/kernel/signal.c:528:			schedule();
arch/arc/kernel/entry-compact.S:336:	; e.g. Task'A' user-code -> L2 intr -> schedule -> 'B' user-code ret
$ kex uses v6.12 schedule --count
780	446
```

Find the commit that last changed a line, and its mail:

```console
$ kex log v6.12:kernel/sched/core.c:L6775
de1474b46d889ee0367f6e71d9adfeb0711e4a8d	2023-09-08	Thomas Gleixner	sched: Extract __schedule_loop()
	lines	L6775
	link	https://lore.kernel.org/all/20230908162254.999499-4-bigeasy@linutronix.de/
```

Find who maintains a file, with the `MAINTAINERS` line as evidence:

```console
$ kex refs v6.12:kernel/sched/core.c
maintained-by	maintainer	Ingo Molnar <mingo@redhat.com>	SCHEDULER	MAINTAINERS:20564
maintained-by	maintainer	Peter Zijlstra <peterz@infradead.org>	SCHEDULER	MAINTAINERS:20564
...
maintained-by	list	linux-kernel@vger.kernel.org	SCHEDULER	MAINTAINERS:20564
...
```

A command reads the newest release when none is named: a branch such as
`master` if one is published, and the highest version otherwise. `:<path>`
is a path in that release:

```console
$ kex ls
$ kex cat :kernel/sched/core.c:L6775
$ kex def schedule
```

Other commands: `revs`, `ls`, `stat`, `verify`, `commit`, `mail`, `thread`
and `search`.

`kex revs` lists what `<rev>` can name: a release by its tag (`v6.12`), and
`master` and each longterm series (`6.12`) at their latest commit. `search`
reads the text index, which the published data has for `master` and the
longterm series, and not for a release tag.

`--data` or `$KEX_DATA` names the data: a directory or an `http(s)://` URL.
With neither, `kex` reads `target/site/data` if `make build` wrote it there,
and otherwise the published data at <https://kex-data.hikalium.dev/>, so an
installed `kex` works from any directory. `--json` prints one object per
line. `kex` alone lists every command, `kex <command> --help` describes
the arguments of one, and `kex --version` prints the version.

HTTPS servers are checked against Mozilla's root certificates, or against
the PEM file `$SSL_CERT_FILE` names. A proxy is taken from `$ALL_PROXY`,
`$HTTPS_PROXY` or `$HTTP_PROXY`, unless `$NO_PROXY` matches.

`kex` exits with 0 when it printed results, 1 when nothing matches, 2 for a
mistake on the command line and 3 when the data cannot be read.

`make build` indexes a few sample commits and mails. The full indexes are
optional because they need the kernel history:

| Command              | Builds                               | Fetches |
|----------------------|--------------------------------------|---------|
| `make history`       | commits and mails per file           | 1.8 GB  |
| `make lines`         | last commit per line (`git blame`)   | 5.3 GB  |
| `kex-build --text`   | full-text index for `kex search`     | -       |

## Publishing

- `.github/workflows/pages.yml` runs `make check` on every push to `main`
  and publishes `target/pages/` to Cloudflare Pages.
- `.github/workflows/readme.yml` installs `kex` as this file says and runs
  the commands above against the published data. `tests/readme.mjs` holds
  the check, which `make check` runs against the data of `make build` too.
- `.github/workflows/ingest.yml` runs daily. It adds the latest mainline
  and longterm commits and publishes the data. See `docs/ingest.md`.

When hosting `target/site/` elsewhere, serve `.wasm` as `application/wasm`
and do not compress `data/pack/*`.

## Layout

    src/, web/      browser application (Rust compiled to Wasm, plain JS)
    crates/         data format, index builders, `kex` command
    docs/           design and index formats (mostly in Japanese)
    samples/        kernel excerpts and commits used by the tests
    verification/   Lean proofs for crates/kex-core

Start with `docs/design.md` and `docs/format.md`. `docs/ui.md` holds the rules for
what the page shows.

## License

GPL-2.0-only. See [LICENSE](LICENSE). Kernel excerpts under `samples/`
keep their original notices; see [samples/NOTICE](samples/NOTICE).
