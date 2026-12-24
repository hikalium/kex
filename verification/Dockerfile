# The image that runs `kex-verify`: Charon and Aeneas translate crates/kex-core to Lean, and Lean with the Aeneas
# library and Mathlib checks the proofs. The recipe and the pinned versions follow the lamalium CI runner image.
#
# Choosing the Aeneas commit fixes the Charon commit (Aeneas's charon-pin), the nightly Rust that Charon uses
# (Charon's rust-toolchain), and the Lean and Mathlib versions of the Aeneas Lean library. The build checks each
# against the values below. LEAN_VERSION must equal crates/kex-core/lean/lean-toolchain.
ARG AENEAS_COMMIT=472b3d560cf236db50f38ad421eb0a88b57a1580
ARG CHARON_COMMIT=40ca4ab6c10ecb7629320d6eccc0f41423fbe889
ARG CHARON_TOOLCHAIN=nightly-2026-09-17

# Aeneas is an OCaml program. Build it here and copy only the executable. The opam package versions are fixed
# by the opam-repository commit.
FROM ubuntu:24.04 AS aeneas
ARG AENEAS_COMMIT
ARG CHARON_COMMIT
ARG OPAM_REPOSITORY_COMMIT=77bf79b2f35ac2ab681d44d3fa9ea7ca2a43b056
ARG OCAML_VERSION=5.3.0
ENV DEBIAN_FRONTEND=noninteractive OPAMROOT=/opt/opam OPAMYES=1 OPAMROOTISOK=1
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates curl git build-essential m4 pkg-config unzip rsync bubblewrap libgmp-dev opam \
    && rm -rf /var/lib/apt/lists/*
RUN opam init --bare --disable-sandboxing \
      default "git+https://github.com/ocaml/opam-repository.git#${OPAM_REPOSITORY_COMMIT}" \
    && opam switch create default "ocaml-base-compiler.${OCAML_VERSION}"
RUN git clone https://github.com/AeneasVerif/aeneas.git /src/aeneas \
    && git -C /src/aeneas checkout --detach "${AENEAS_COMMIT}" \
    && test "$(tail -n 1 /src/aeneas/charon-pin)" = "${CHARON_COMMIT}" \
    && git clone https://github.com/AeneasVerif/charon.git /src/aeneas/charon \
    && git -C /src/aeneas/charon checkout --detach "${CHARON_COMMIT}"
RUN opam install --deps-only /src/aeneas/src /src/aeneas/charon
RUN cd /src/aeneas/src && opam exec -- dune build --profile release main.exe \
    && install -m 0755 _build/default/main.exe /usr/local/bin/aeneas \
    && aeneas -help > /dev/null

# Charon (Rust to LLBC), built with its own nightly. RUSTUP_TOOLCHAIN avoids fetching the extra targets that
# Charon's rust-toolchain file lists.
FROM ubuntu:24.04 AS charon
ARG CHARON_COMMIT
ARG CHARON_TOOLCHAIN
ENV DEBIAN_FRONTEND=noninteractive RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo \
    PATH=/opt/cargo/bin:/usr/sbin:/usr/bin:/sbin:/bin
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl git build-essential pkg-config \
    && rm -rf /var/lib/apt/lists/*
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal --default-toolchain none \
    && rustup toolchain install "${CHARON_TOOLCHAIN}" --profile minimal -c rustc-dev -c llvm-tools -c rust-src
RUN git clone https://github.com/AeneasVerif/charon.git /src/charon \
    && git -C /src/charon checkout --detach "${CHARON_COMMIT}" \
    && git -C /src/charon submodule update --init --recursive \
    && grep -qx "channel = \"${CHARON_TOOLCHAIN}\"" /src/charon/rust-toolchain \
    && cd /src/charon/charon \
    && RUSTUP_TOOLCHAIN="${CHARON_TOOLCHAIN}" cargo build --release --locked --bin charon --bin charon-driver \
    && install -m 0755 target/release/charon target/release/charon-driver /usr/local/bin/

FROM ubuntu:24.04
ARG AENEAS_COMMIT
ARG CHARON_TOOLCHAIN
# GitHub Actions replaces HOME inside a job container, so every tool home is an explicit path under /opt.
ENV DEBIAN_FRONTEND=noninteractive RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo \
    CHARON_CACHE_DIR=/opt/charon-cache ELAN_HOME=/opt/elan \
    PATH=/opt/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates curl git build-essential pkg-config zstd libgmp10 \
    && rm -rf /var/lib/apt/lists/*

# Lean, checked against its SHA-256 before unpacking.
ARG LEAN_VERSION=4.35.0
ARG LEAN_SHA256=7289597a44543246c9227b8cae501767e095ce17f6d448b95fc4a8dc97268f6d
RUN curl -fsSL -o /tmp/lean.tar.zst \
      "https://github.com/leanprover/lean4/releases/download/v${LEAN_VERSION}/lean-${LEAN_VERSION}-linux.tar.zst" \
    && echo "${LEAN_SHA256}  /tmp/lean.tar.zst" | sha256sum -c - \
    && tar --zstd --no-same-owner -xf /tmp/lean.tar.zst -C /opt \
    && rm /tmp/lean.tar.zst \
    && chmod -R a+rX "/opt/lean-${LEAN_VERSION}-linux" \
    && ln -s "/opt/lean-${LEAN_VERSION}-linux/bin/lean" /usr/local/bin/lean \
    && ln -s "/opt/lean-${LEAN_VERSION}-linux/bin/lake" /usr/local/bin/lake \
    && lean --version
# Inside this image a missing tool fails `kex-verify` instead of skipping it.
ENV KEX_REQUIRE_LEAN=1

# The Aeneas executable and its Lean library. The library imports Mathlib, so fetch Mathlib's prebuilt oleans
# with `lake exe cache get`, build the library, and keep it at /opt/aeneas-lean. The Aeneas lakefile changes its
# configuration when CI is set, and GitHub Actions jobs set CI=true, so build with the same value. leantar opens
# more than a thousand files at once, so raise the soft limit on open files to the hard limit first.
COPY --from=aeneas /usr/local/bin/aeneas /usr/local/bin/aeneas
RUN aeneas -help > /dev/null
RUN ulimit -n "$(ulimit -Hn)" \
    && git clone https://github.com/AeneasVerif/aeneas.git /tmp/aeneas \
    && git -C /tmp/aeneas checkout --detach "${AENEAS_COMMIT}" \
    && grep -qFx "leanprover/lean4:v${LEAN_VERSION}" /tmp/aeneas/backends/lean/lean-toolchain \
    && mv /tmp/aeneas/backends/lean /opt/aeneas-lean \
    && rm -rf /tmp/aeneas \
    && cd /opt/aeneas-lean \
    && CI=true lake exe cache get \
    && CI=true lake build Aeneas \
    && rm -rf /root/.cache

# Charon and the nightly Rust it calls. charon runs charon-driver through `rustup run <nightly>`. By default it
# builds a sysroot with the MIR of the whole standard library under CHARON_CACHE_DIR with `cargo miri setup`,
# and falls back to the plain sysroot with only a warning when that fails. Building it needs crates.io, so build
# it here and check that it exists, which keeps the generated Lean the same in every job.
COPY --from=charon /usr/local/bin/charon /usr/local/bin/charon-driver /usr/local/bin/
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal --default-toolchain stable \
    && rustup toolchain install "${CHARON_TOOLCHAIN}" --profile minimal -c rustc-dev -c llvm-tools -c rust-src -c miri \
    && test "$(charon toolchain-version)" = "${CHARON_TOOLCHAIN}" \
    && test -d "$(charon toolchain-path)/lib/rustlib/x86_64-unknown-linux-gnu" \
    && charon print-sysroot > /dev/null \
    && test -d "${CHARON_CACHE_DIR}/miri-sysroot/${CHARON_TOOLCHAIN}/lib/rustlib/x86_64-unknown-linux-gnu" \
    && rustup run "${CHARON_TOOLCHAIN}" charon-driver rustc -vV > /dev/null \
    && rm -rf /opt/cargo/registry /opt/cargo/git \
    && chmod -R a+rwX /opt/charon-cache /opt/aeneas-lean
