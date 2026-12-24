.DEFAULT_GOAL := build
.PHONY: build serve check bundle pages perf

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
	cargo run --locked -p kex-verify
	node --check web/app.js
	node --test tests/*.mjs

# Requirements 3 and 4: 100 runs per condition; writes target/perf/report.{json,md}.
perf: pages
	node tests/perf/run.mjs $(PERF_FLAGS)
