// Plays the levels, with the same code as the page. Start the playground first.
import assert from 'node:assert/strict';
import { Game, WAIT_SECONDS, levels } from '../web/game.js';

const url = process.argv[2] ?? 'http://localhost:8080';
const config = await (await fetch(`${url}/config.json`)).json();
const wasm = new Uint8Array(await (await fetch(`${url}/dao.wasm`)).arrayBuffer());

// The levels are set up at the same time, but share the clock of the network
const { network, root } = await Game.connect(config, wasm);
const started = await Promise.all([1, 2, 3, 3, 3].map(async (number) => {
    const game = new Game(network, root, wasm);
    await game.start(levels[number - 1]);
    assert.equal(game.result, 'playing');
    return game;
}));
const [first, thief, stopped, robbed, careless] = started;
const idea = async (game, index) => {
    const { who, description, kind } = game.level.ideas[index];
    const id = await game.propose(who, description, kind(game));
    await game.refresh();
    return id;
};
const refused = async (game, who, id) =>
    assert.match((await game.play(who, id, 'Finalize')).error, /ERR_PROPOSAL_NOT/);

// 1. Needs both
const groceries = await idea(first, 0);
await first.play('key', groceries, 'VoteApprove');
assert.equal(first.balances.shop, 0);
await refused(first, 'key', groceries);
assert.equal(first.result, 'playing');
await first.play('identity', groceries, 'VoteApprove');
assert.equal(first.balances.shop, 5);
assert.equal(first.result, 'won');

// 2. All three attempts, too early
const attempts = [await idea(thief, 0), await idea(thief, 1), await idea(thief, 2)];
for (const id of attempts) {
    assert.equal((await thief.play('key', id, 'VoteApprove')).error, undefined);
    await refused(thief, 'key', id);
}
assert.deepEqual(thief.level.steps(thief).map((step) => step.done), [true, false, false]);

// 3. Reject all, none, and all but one
for (const id of stopped.memory.thief) await stopped.play('identity', id, 'VoteReject');
for (const id of careless.memory.thief.slice(0, 2)) await careless.play('identity', id, 'VoteReject');
await refused(stopped, 'identity', stopped.memory.own);

const before = Date.now();
await Promise.all([thief, stopped, robbed, careless].map((game) => game.level.beforeSkip?.(game)));
const time = await network.time();
await network.skip(WAIT_SECONDS);
assert.ok(await network.time() >= time + WAIT_SECONDS);
console.log(`Skipped 90 days in ${(Date.now() - before) / 1000} s`);
for (const game of [thief, stopped, robbed, careless]) {
    await game.refresh();
    await game.level.afterWait?.(game);
    await game.refresh();
}

for (const id of attempts) await refused(thief, 'key', id);
assert.equal(thief.balances.thief, 0);
assert.equal(thief.balances.dao, 100);
assert.equal(thief.result, 'won');

await stopped.play('identity', stopped.memory.own, 'Finalize');
assert.equal(stopped.balances.thief, 0);
assert.equal(stopped.result, 'won');

assert.equal(robbed.balances.thief, 95);
assert.equal(robbed.result, 'lost');

assert.equal(careless.balances.thief, 0);
assert.equal(careless.result, 'lost');
console.log('All levels work');
