.DEFAULT_GOAL := build
.PHONY: build serve check pages perf history lines
# A recipe that fails leaves no target behind that looks up to date.
.DELETE_ON_ERROR:

# Linux v6.12 without its history, which kex-build and the tests read.
target/linux.git/kex-v6.12:
	test -d target/linux.git || git init --bare -q target/linux.git
	git --git-dir target/linux.git cat-file -e adc218676eef25575469234709c2d87185ca223a^{commit} 2>/dev/null || git --git-dir target/linux.git fetch --depth=1 --no-tags https://github.com/torvalds/linux.git adc218676eef25575469234709c2d87185ca223a
	git --git-dir target/linux.git update-ref refs/heads/v6.12 adc218676eef25575469234709c2d87185ca223a
	touch $@

# The same tree in the layout of docs/format.md, which the kex command reads.
target/site/data/releases: target/linux.git/kex-v6.12 crates/kex-build/src/main.rs crates/kex-build/src/defs.rs crates/kex-scan/src/*.rs crates/kex-kbuild/src/*.rs crates/kex-format/src/defs.rs crates/kex-format/src/kbuild.rs crates/kex-format/src/paths.rs crates/kex-data/src/lib.rs crates/kex-format/src/site.rs crates/kex-core/src/lib.rs Cargo.lock samples/history-v6.12.txt crates/kex-data/src/history.rs crates/kex-history-build/src/main.rs samples/lines-v6.12.txt crates/kex-data/src/lines.rs crates/kex-lines-build/src/main.rs samples/mail.txt crates/kex-data/src/mail.rs crates/kex-mail-build/src/main.rs crates/kex-git/src/lib.rs
	rm -rf target/site/data
	cargo run --release --locked -p kex-build -- --git target/linux.git --out target/site/data v6.12=adc218676eef25575469234709c2d87185ca223a
	cargo run --release --locked -p kex-history-build -- --commits samples/history-v6.12.txt --rev adc218676eef25575469234709c2d87185ca223a --data target/site/data
	cargo run --release --locked -p kex-lines-build -- --from samples/lines-v6.12.txt --rev adc218676eef25575469234709c2d87185ca223a --data target/site/data
	cargo run --release --locked -p kex-mail-build -- index --records samples/mail.txt --data target/site/data --rev adc218676eef25575469234709c2d87185ca223a

# The bundled sample commits, unless `make history` already built the full index.
target/site/v6.12/history.z: | samples/history-v6.12.txt
	cargo run --release --locked -p kex-history-build -- --commits samples/history-v6.12.txt --rev adc218676eef25575469234709c2d87185ca223a --out target/site/v6.12

target/site/v6.6/history.z: | samples/history-v6.6.txt
	cargo run --release --locked -p kex-history-build -- --commits samples/history-v6.6.txt --rev ffc253263a1375a65fa6c9f62a893e9767fbebfa --out target/site/v6.6

# The lines of one sample file, unless the full index was built here.
target/site/v6.12/lines.z: | samples/lines-v6.12.txt
	cargo run --release --locked -p kex-lines-build -- --from samples/lines-v6.12.txt --rev adc218676eef25575469234709c2d87185ca223a --out target/site/v6.12

build: target/site/data/releases target/site/v6.12/history.z target/site/v6.6/history.z target/site/v6.12/lines.z
	cargo build --lib --profile wasm --target wasm32-unknown-unknown
	mkdir -p target/site
	cp target/wasm32-unknown-unknown/wasm/kex.wasm web/index.html web/style.css web/scene.svg web/app.js target/site/

serve: build
	node serve.mjs

pages: build
	node pages.mjs

check: pages
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo test --workspace
	cargo build --release --locked -p kex-cli -p kex-scan
	cargo run --locked -p kex-verify
	node --check web/app.js
	node --test tests/*.mjs

# Requirements 3 and 4: 100 runs per condition; writes target/perf/report.{json,md}.
perf: pages
	node tests/perf/run.mjs $(PERF_FLAGS)

# Commits and trees only (about 1.8 GB); see docs/history-index.md.
# The stamp is written after the fetch, so that an interrupted one runs again.
target/linux-history.git/kex-v6.12:
	test -d $(@D) || git init --bare -q $(@D)
	git --git-dir $(@D) fetch --filter=blob:none --no-tags https://github.com/torvalds/linux.git refs/tags/v6.12:refs/tags/v6.12
	touch $@

history: target/linux-history.git/kex-v6.12 target/site/data/releases
	cargo run --release --locked -p kex-history-build -- --repo target/linux-history.git --rev v6.12 --data target/site/data

# The complete history with file contents (about 5.3 GB); see docs/line-index.md.
target/linux-full.git/kex-v6.12:
	test -d $(@D) || git init --bare -q $(@D)
	git --git-dir $(@D) fetch --no-tags https://github.com/torvalds/linux.git refs/tags/v6.12:refs/tags/v6.12
	git --git-dir $(@D) commit-graph write --reachable --changed-paths
	touch $@

lines: target/linux-full.git/kex-v6.12 target/site/data/releases
	cargo run --release --locked -p kex-lines-build -- --repo target/linux-full.git --rev v6.12 --data target/site/data --journal target/lines-v6.12.journal

# Compares kex-maintainers with scripts/get_maintainer.pl for every file of
# v6.12. Takes about 50 minutes on four processors; not part of `check`.
.PHONY: maintainers
maintainers: target/linux.git/kex-v6.12
	rm -rf target/maintainers/tree && mkdir -p target/maintainers/tree
	git --git-dir=target/linux.git archive adc218676eef25575469234709c2d87185ca223a | tar -x -C target/maintainers/tree
	crates/kex-maintainers/reference/compare.sh target/maintainers/tree target/maintainers/work
