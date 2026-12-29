# Playground for policy scripts

A game that teaches how a DAO with a policy script can protect an account. The account has two
locks: a key, and an identity service. You pay with both, then try to rob the account with a stolen
key, and then stop somebody else who does.

Every move is a real transaction to the real contract. You can play it on a network on your own
computer, or on NEAR testnet. It needs no account, wallet or tokens.

## Play it on testnet

The playground is in the contract `two-locks.testnet`. The page, and the DAO contract that it creates
accounts with, are all in there. With [web4](https://github.com/vgrichina/web4) the address is
https://two-locks.testnet.page.

If that address only answers with an error about a deprecated endpoint, the public web4 server is being
refused by the RPC server that it uses. Then show the page from the same contract yourself, with Node.js:

```sh
node testnet/gateway.mjs
```

Then open http://localhost:8081. What is different on testnet:

- Changes wait for one minute instead of 90 days, since time can not be skipped.
- Amounts are in mNEAR, a thousandth of a NEAR.
- The page gets accounts with test tokens from the public faucet, two for each browser. It keeps the
  keys in the browser. Storing the DAO contract takes almost 10 of the 20 test NEAR.
- The account that you protect has a spare key, so that it can be deleted and its tokens used again
  when you start a level. A real account should not have one.
- Every transaction links to a public explorer.

## Start it on your own computer

You need Rust and [cargo-near](https://github.com/near/cargo-near). From this folder:

```sh
cargo run
```

Then open http://localhost:8080. The first time, it builds the DAO contract and downloads the
sandbox, which takes a few minutes. Set `PORT` to use another port, or `DAO_WASM` to the path of a
contract that is already built. Everything is gone when you stop it.

## How it works

- `src/main.rs` starts the network with [near-sandbox-rs](https://github.com/near/near-sandbox-rs)
  and serves the page. The page gets the key of the sandbox account, which is the same for everyone
  and only worth something in a sandbox. It only listens on your own computer.
- `web/game.js` has the levels. The contract decides what is allowed, not the game.
- `web/near.js` signs and sends the transactions.
- The wait of 90 days is real for the contract. The sandbox can skip blocks, and is set up so that
  each skipped block moves the clock by around 12 hours.
- `testnet/` has the contract that serves the page on testnet, and its settings. To update it, with the
  key of the account in your NEAR CLI:

  ```sh
  testnet/build.sh
  near contract deploy two-locks.testnet use-file testnet/target/near/playground_web4.wasm \
    without-init-call network-config testnet sign-with-legacy-keychain send
  ```

## Test it

With the playground running, this plays every level, including losing. It was tested with Node.js 26:

```sh
node tests/play.mjs
```

On testnet it takes around seven minutes, since the waits are real:

```sh
node tests/play.mjs http://localhost:8081
```
