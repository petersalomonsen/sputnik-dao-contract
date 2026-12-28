# Playground for policy scripts

A game that teaches how a DAO with a policy script can protect an account. The account has two
locks: a key, and an identity service. You pay with both, then try to rob the account with a stolen
key, and then stop somebody else who does.

Every move is a real transaction to the real contract, on a network on your own computer. It needs no
account, wallet or tokens. Everything is gone when you stop it.

## Start it

You need Rust and [cargo-near](https://github.com/near/cargo-near). From this folder:

```sh
cargo run
```

Then open http://localhost:8080. The first time, it builds the DAO contract and downloads the
sandbox, which takes a few minutes. Set `PORT` to use another port, or `DAO_WASM` to the path of a
contract that is already built.

## How it works

- `src/main.rs` starts the network with [near-sandbox-rs](https://github.com/near/near-sandbox-rs)
  and serves the page. The page gets the key of the sandbox account, which is the same for everyone
  and only worth something in a sandbox. It only listens on your own computer.
- `web/game.js` has the levels. The contract decides what is allowed, not the game.
- `web/near.js` signs and sends the transactions.
- The wait of 90 days is real for the contract. The sandbox can skip blocks, and is set up so that
  each skipped block moves the clock by around 12 hours.

## Test it

With the playground running, this plays every level, including losing. It was tested with Node.js 26:

```sh
node tests/play.mjs
```
