# Verifying kex-core in Lean

`crates/kex-core` holds the decisions that kex proves: which line ranges exist, which lines a context window
prints, which rows of a file index are accepted, which chunk files a byte range lies in, and which chunk files
may be deleted (`range_touches`; see `docs/retention.md`). The crate has no dependencies and uses only integers,
structs, `Option` and `if`, so that [Aeneas](https://github.com/AeneasVerif/aeneas) can translate it to Lean.
`kex-format` includes the same source file with `#[path]`, so the code that runs is the code that is proved.

| File | Written by |
| --- | --- |
| `crates/kex-core/src/lib.rs` | hand |
| `crates/kex-core/lean/KexCore/Types.lean`, `Funs.lean` | Aeneas, from the Rust source; never edited |
| `crates/kex-core/lean/KexCore/Spec.lean` | hand: the theorems and proofs |
| `crates/kex-core/lean/Axioms.lean` | hand: one `#print axioms` per theorem |

`cargo run -p kex-verify` regenerates the Lean files with Charon and Aeneas, fails if they differ from the
committed ones (it prints the regenerated file so that it can be committed), rejects `sorry`, `axiom` and
`native_decide` in the handwritten files, runs `lake build --wfail`, and checks that every theorem depends only
on `propext`, `Classical.choice` and `Quot.sound`. Without the tools it prints `SKIP`.

The tools and their pinned versions are in `Dockerfile`. The workflow `.github/workflows/verify.yml` builds that
image once per recipe and runs the check in it. To run it locally:

```sh
docker build -t kex-verify verification
docker run --rm -v "$PWD":/work -w /work kex-verify cargo run --locked -p kex-verify
```

What the proofs trust: the Rust compiler, the translation by Charon and Aeneas, and the Aeneas model of the
standard library. What they do not cover: UTF-8 decoding, decompression, file and network access, and the
callers of these functions. Those are covered by the tests that compare `kex cat` with Git.
