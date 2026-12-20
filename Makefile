.PHONY: build serve check
build:
	cargo build --release --target wasm32-unknown-unknown
	mkdir -p target/site
	cp target/wasm32-unknown-unknown/release/kex.wasm web/index.html web/style.css web/scene.svg web/app.js target/site/

serve: build
	node serve.mjs

check: build
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings
	cargo test
	node --check web/app.js
	node --test tests/*.mjs
