// Plays the levels, with the same code as the page. Give it the address of the playground:
// http://localhost:8080 when it runs on this computer, or the address on testnet.
import assert from 'node:assert/strict';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { Game, levels, unpack } from '../web/game.js';

const url = process.argv[2] ?? 'http://localhost:8080';
const config = await (await fetch(`${url}/config.json`)).json();
// To try another server, or only some of the ways through the game
if (process.env.RPC) config.rpc = process.env.RPC;
const only = process.env.ONLY ?? '';
const wasm = new Uint8Array(await unpack(await fetch(`${url}/${config.wasm ?? 'dao.wasm'}`)));
const testnet = !!config.faucet;

// Remembers the player, as the browser does. With PLAYER, the name of a file, also until the next time,
// since the faucet only gives 10 accounts in 12 hours.
const file = testnet && process.env.PLAYER;
let saved = file && existsSync(file) ? readFileSync(file, 'utf8') : null;
const store = { load: () => JSON.parse(saved), save: (player) => {
    saved = JSON.stringify(player);
    if (file) writeFileSync(file, saved, { mode: 0o600 });
} };
const player = await Game.connect(config, wasm, store);
const log = (text) => console.log(`${((performance.now()) / 1000).toFixed(0)} s: ${text}`);

const start = async (number, game) => {
    await game.start(levels[number - 1], (text) => testnet && log(text));
    assert.equal(game.result, 'playing');
    return game;
};
const idea = async (game, index) => {
    const { who, description, kind } = game.level.ideas[index];
    const id = await game.propose(who, description, kind(game));
    await game.refresh();
    return id;
};
const refused = async (game, who, id) =>
    assert.match((await game.play(who, id, 'Finalize')).error, /ERR_PROPOSAL_NOT/);

/** Every way through the game: what to do before the wait, and what to do and check after it */
const ways = {
    'pays with both': [1, async (game) => {
        const groceries = await idea(game, 0);
        await game.play('key', groceries, 'VoteApprove');
        assert.equal(game.balances.shop, 0);
        await refused(game, 'key', groceries);
        assert.equal(game.result, 'playing');
        await game.play('identity', groceries, 'VoteApprove');
        assert.equal(game.balances.shop, 5);
        assert.equal(game.result, 'won');
    }],
    'tries to rob the account': [2, async (game) => {
        const attempts = [await idea(game, 0), await idea(game, 1), await idea(game, 2)];
        for (const id of attempts) {
            assert.equal((await game.play('key', id, 'VoteApprove')).error, undefined);
            await refused(game, 'key', id);
        }
        assert.deepEqual(game.level.steps(game).map((step) => step.done), [true, false, false]);
        return attempts;
    }, async (game, attempts) => {
        for (const id of attempts) await refused(game, 'key', id);
        assert.equal(game.balances.thief, 0);
        assert.equal(game.balances.dao, 100);
        assert.equal(game.result, 'won');
    }],
    'stops the thief': [3, async (game) => {
        for (const id of game.memory.thief) await game.play('identity', id, 'VoteReject');
        await refused(game, 'identity', game.memory.own);
    }, async (game) => {
        await game.play('identity', game.memory.own, 'Finalize');
        assert.equal(game.balances.thief, 0);
        assert.equal(game.result, 'won');
    }],
    'does not stop the thief': [3, async () => {}, async (game) => {
        assert.equal(game.balances.thief, 95);
        assert.equal(game.result, 'lost');
    }],
    'stops the thief, except for one change': [3, async (game) => {
        for (const id of game.memory.thief.slice(0, 2)) await game.play('identity', id, 'VoteReject');
    }, async (game) => {
        assert.equal(game.balances.thief, 0);
        assert.equal(game.result, 'lost');
    }],
};

const time = await player.network.time();
if (testnet) {
    // One at a time, as a player would, since the account of the last one is deleted
    for (const [name, [number, before, after]] of Object.entries(ways).filter(([name]) => name.includes(only))) {
        const game = await start(number, await Game.connect(config, wasm, store));
        const result = await before(game);
        if (after) {
            await game.wait();
            await after(game, result);
        }
        const { amount, storage_usage } = await game.network.query({ request_type: 'view_account', account_id: game.dao });
        log(`${name}: works. ${game.dao} uses ${storage_usage - wasm.length} bytes besides the contract, and has ${amount / 1e24} NEAR`);
    }
} else {
    // All at once, but they share the clock of the network
    const games = await Promise.all(Object.values(ways).map(([number]) => start(number, player.another())));
    const results = await Promise.all(Object.values(ways).map(([, before], index) => before(games[index])));
    await Promise.all(games.map((game) => game.level.beforeSkip?.(game)));
    await player.network.skip(player.waitSeconds);
    assert.ok(await player.network.time() >= time + player.waitSeconds);
    for (const [index, [name, [, , after]]] of Object.entries(ways).entries()) {
        const game = games[index];
        await game.refresh();
        await game.level.afterWait?.(game);
        await game.refresh();
        await after?.(game, results[index]);
        log(`${name}: works`);
    }
}
log(only ? 'Done' : 'All levels work');
