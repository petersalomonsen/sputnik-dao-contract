#!/bin/sh
# Builds the DAO contract, and then the contract that serves the playground with the DAO contract inside.
set -e
cd "$(dirname "$0")"
cargo near build non-reproducible-wasm --locked --features policy-script --manifest-path ../../sputnikdao2/Cargo.toml
gzip -9 -n -c ../../target/near/sputnikdao2/sputnikdao2.wasm > dao.wasm.gz
cargo near build non-reproducible-wasm --locked --no-abi
