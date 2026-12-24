.DEFAULT_GOAL := build
.PHONY: build serve check bundle pages perf history

bundle:
	cargo run --release --locked --bin bundle

target/site/v6.12/source.pack target/site/v6.12/index.z &: src/bin/bundle.rs Cargo.lock Cargo.toml
	$(MAKE) bundle

build: target/site/v6.12/index.z target/site/v6.12/source.pack
	cargo build --lib --release --target wasm32-unknown-unknown
	mkdir -p target/site
	cp target/wasm32-unknown-unknown/release/kex.wasm web/index.html web/style.css web/scene.svg web/app.js target/site/

serve: build
	node serve.mjs

pages: build
	node pages.mjs

check: pages
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo test --workspace
	cargo build --release --locked -p kex-cli
	node --check web/app.js
	node --test tests/*.mjs

# Requirements 3 and 4: 100 runs per condition; writes target/perf/report.{json,md}.
perf: pages
	node tests/perf/run.mjs $(PERF_FLAGS)

# Commits and trees only (about 1.8 GB); see docs/history-index.md.
target/linux-history.git:
	git init --bare -q $@
	git --git-dir $@ fetch --filter=blob:none --no-tags https://github.com/torvalds/linux.git refs/tags/v6.12:refs/tags/v6.12

history: target/linux-history.git
	cargo run --release --locked -p kex-history-build -- --repo target/linux-history.git --rev v6.12 --out target/site/v6.12
