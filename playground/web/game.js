// The rules of the game, without the page. Everything that happens is a real transaction to a real
// DAO contract, so the game never decides whether something is allowed.

import { NEAR, Network, actions, base64encode, createKey } from './near.js';

const DAY = 24 * 60 * 60;

export const script = (key, identity) => `function policy(proposal) {
    // Replacing a lost key or an identity service that is gone takes only one of the two.
    // It waits, and the identity service can stop it as a guardian.
    if (proposal.kind.AddMemberToRole || proposal.kind.RemoveMemberFromRole) {
        return { approvals: [], delay_seconds: 0 };
    }
    // Everything else needs both
    return { approvals: ['${key}', '${identity}'], delay_seconds: 0 };
}`;

const TAKEOVER_SCRIPT = `function policy(proposal) {
    return { approvals: [], delay_seconds: 0 };
}`;

/** The contract is compressed when it is served from another contract */
export async function unpack(response) {
    if (!response.url.endsWith('.gz')) return response.arrayBuffer();
    return new Response(response.body.pipeThrough(new DecompressionStream('gzip'))).arrayBuffer();
}

const randomName = () => Array.from(crypto.getRandomValues(new Uint8Array(12)), (n) => (n % 36).toString(36)).join('');
const text = ({ account, key }) => ({ account, key: key.secretText });
const parse = async ({ account, key }) => ({ account, key: await createKey(key) });

export class Game {
    /**
     * In the sandbox there is one account that pays for everything. On testnet the player gets one from
     * the faucet, and `store` remembers it, together with what can be cleaned up or used again.
     */
    static async connect(config, wasm, store = { load: () => null, save: () => {} }) {
        const game = new Game(config, new Network(config.rpc), wasm, store);
        if (config.root) game.root = { account: config.root, key: await createKey(config.rootKey) };
        const saved = store.load();
        if (saved) {
            game.root = await parse(saved.root);
            if (saved.dao) game.oldDao = await parse(saved.dao);
            if (saved.people) {
                game.people = {};
                for (const name of Object.keys(saved.people)) game.people[name] = await parse(saved.people[name]);
            }
        }
        return game;
    }

    constructor(config, network, wasm, store) {
        Object.assign(this, { config, network, wasm, store, log: [] });
        this.waitSeconds = config.waitSeconds ?? 90 * DAY;
        this.waitText = config.waitText ?? '90 days';
        this.coin = BigInt(config.coin ?? NEAR);
    }

    /** Another game on the same network, for playing several at once */
    another() {
        return Object.assign(new Game(this.config, this.network, this.wasm, this.store), { root: this.root });
    }

    money(amount) { return `${amount} ${this.config.coinName ?? 'NEAR'}`; }

    /** The texts of the levels have {wait}, and amounts like {5} */
    fill(template) {
        return template.replaceAll('{wait}', this.waitText).replace(/\{(\d+)\}/g, (_, amount) => this.money(amount));
    }

    save() {
        this.store.save({
            root: text(this.root),
            dao: this.oldDao && text(this.oldDao),
            people: this.people && Object.fromEntries(Object.entries(this.people).map(([name, person]) => [name, text(person)])),
        });
    }

    /** Only on testnet. An account from the faucet has 10 NEAR, and storing the contract takes most of that. */
    async #fund(needed, progress) {
        const { faucet } = this.config;
        const create = async () => {
            const person = { account: `locks-${randomName()}.testnet`, key: await createKey() };
            await this.network.createWithFaucet(faucet, person.account, person.key);
            return person;
        };
        if (!this.root) {
            progress('Getting a test account');
            this.root = await create();
            this.save();
        }
        for (let tries = 0; await this.network.balance(this.root.account) < needed; tries++) {
            if (tries === 2) throw new Error('the faucet gave too few test tokens');
            progress('Getting test tokens');
            const extra = await create();
            await this.#must(extra, extra.account, [actions.deleteAccount(this.root.account)]);
        }
    }

    /** Get the tokens back that the last account needed for its contract */
    async #cleanUp() {
        if (!this.oldDao) return;
        const { account } = this.oldDao;
        try {
            const { error } = await this.network.send(this.oldDao, account, [actions.deleteAccount(this.root.account)]);
            if (error) console.warn(`Could not delete ${account}: ${error}`);
        } catch (error) {
            // Already gone, for example from another tab
            if (error.type !== 'UNKNOWN_ACCOUNT' && error.type !== 'UNKNOWN_ACCESS_KEY') throw error;
        }
        this.oldDao = null;
        this.save();
    }

    note(entry) {
        this.log.push(entry);
    }

    /** A new DAO for every attempt */
    async start(level, progress = () => {}) {
        const { faucet } = this.config;
        const id = randomName().slice(0, 8);
        this.log = [];
        this.level = level;
        this.memory = {};
        // The contract, some storage for what it keeps, and what is in the vault
        const deposit = BigInt(this.wasm.length) * 10n ** 19n + NEAR * 35n / 100n + 100n * this.coin;
        if (faucet) {
            progress('Cleaning up after the last time');
            await this.#cleanUp();
            await this.#fund(deposit + 3n * NEAR, progress);
        }
        if (!this.people) {
            const people = {};
            const names = ['key', 'identity', 'shop', 'thief', 'phone'];
            for (const [index, name] of names.entries()) {
                progress(`Creating account ${index + 1} of ${names.length}`);
                const person = { account: `${name}-${id}.${this.root.account}`, key: await createKey() };
                people[name] = person;
                // Only the first two send transactions. Each call sets aside 0.3 NEAR, and gets most of it back.
                await this.#must(this.root, person.account, [
                    actions.createAccount(), actions.transfer(index < 2 ? NEAR : 0n), actions.addKey(person.key.publicKey),
                ]);
            }
            this.people = people;
            this.save();
        }
        for (const name of ['key', 'identity']) {
            const { account } = this.people[name];
            if (await this.network.balance(account) < NEAR / 2n) {
                await this.#must(this.root, account, [actions.transfer(NEAR / 2n)]);
            }
        }
        this.dao = `dao-${id}.${this.root.account}`;
        const { key, identity } = this.people;
        const role = (name, member, permissions) => ({ name, kind: { Group: [member] }, permissions, vote_policy: {} });
        // Long, so that what the player started does not expire when time is skipped
        const period = String(BigInt(365 * DAY) * 10n ** 9n);
        const policy = {
            roles: [
                role('key', key.account, ['*:AddProposal', '*:VoteApprove', '*:Finalize']),
                role('identity', identity.account, ['*:*']),
            ],
            default_vote_policy: { weight_kind: 'RoleWeight', quorum: '1', threshold: '1' },
            proposal_bond: '0', proposal_period: period, bounty_bond: '0', bounty_forgiveness_period: period,
        };
        progress('Deploying the DAO contract');
        // The account of the DAO has no key, so only the contract decides. On testnet there is one for
        // deleting it afterwards, which nothing else uses.
        const cleaner = faucet ? { account: this.dao, key: await createKey() } : null;
        if (cleaner) {
            this.oldDao = cleaner;
            this.save();
        }
        await this.#must(this.root, this.dao, [
            actions.createAccount(), actions.transfer(deposit), actions.deployContract(this.wasm),
            ...(cleaner ? [actions.addKey(cleaner.key.publicKey)] : []),
            actions.functionCall('new', { config: { name: 'playground', purpose: 'Learning', metadata: '' }, policy }),
        ]);
        progress('Setting the policy script');
        this.script = script(key.account, identity.account);
        const first = await this.propose('identity', 'Set the policy script', this.scriptChange(this.script, 'identity'));
        await this.act('identity', first, 'VoteApprove');
        this.firstProposal = first + 1;
        this.shopStart = await this.network.balance(this.people.shop.account);
        this.thiefStart = await this.network.balance(this.people.thief.account);
        progress(level.preparing ?? 'Almost ready');
        await level.setup?.(this);
        await this.refresh();
        this.log = [];
    }

    async #must(signer, receiver, list) {
        const outcome = await this.network.send(signer, receiver, list);
        if (outcome.error) throw new Error(outcome.error);
        return outcome;
    }

    // What a proposal can do
    payment(receiver, amount) {
        return { Transfer: { token_id: '', receiver_id: this.people[receiver].account, amount: String(BigInt(amount) * this.coin) } };
    }
    addMember(role, who) {
        return { AddMemberToRole: { member_id: this.people[who].account, role } };
    }
    removeMember(role, who) {
        return { RemoveMemberFromRole: { member_id: this.people[who].account, role } };
    }
    callDao(method, args) {
        return { FunctionCall: { receiver_id: this.dao, actions: [{
            method_name: method, args: base64encode(new TextEncoder().encode(JSON.stringify(args))),
            deposit: '0', gas: '100000000000000',
        }] } };
    }
    scriptChange(text, guardian) {
        return this.callDao('set_policy_script', {
            script: text, change_delay_seconds: this.waitSeconds, guardians: [this.people[guardian].account],
        });
    }
    takeover() {
        return this.scriptChange(TAKEOVER_SCRIPT, 'thief');
    }

    async propose(who, description, kind) {
        const outcome = await this.#must(this.people[who], this.dao, [
            actions.functionCall('add_proposal', { proposal: { description, kind } }),
        ]);
        this.note({ who, what: 'Propose', id: outcome.value, ...outcome });
        return outcome.value;
    }

    /** Returns the outcome, also when the contract refuses */
    async act(who, id, action) {
        const { kind } = await this.network.view(this.dao, 'get_proposal', { id });
        const outcome = await this.network.send(this.people[who], this.dao, [
            actions.functionCall('act_proposal', { id, action, proposal: kind }),
        ]);
        this.note({ who, what: action, id, ...outcome });
        return outcome;
    }

    /** Something the player does, and then whatever the others do about it */
    async play(who, id, action) {
        const outcome = await this.act(who, id, action);
        await this.refresh();
        await this.level.after?.(this, { who, id, action, outcome });
        await this.refresh();
        return outcome;
    }

    /** In the sandbox time can be skipped. On testnet it has to pass, so the wait is short there. */
    async wait(progress = () => {}) {
        const ready = Math.max(0, ...this.proposals.map((p) => (p.status === 'InProgress' && p.readyAt) || 0));
        await this.level.beforeSkip?.(this);
        if (this.config.faucet) {
            const end = (ready || await this.network.time() + this.waitSeconds) + 1;
            for (let left; (left = end - await this.network.time()) > 0;) {
                progress(`Waiting, ${Math.ceil(left)} seconds left`);
                await new Promise((resolve) => setTimeout(resolve, Math.min(left, 2) * 1000));
            }
        } else {
            await this.network.skip(this.waitSeconds);
        }
        await this.refresh();
        await this.level.afterWait?.(this);
        await this.refresh();
    }

    nameOf(account) {
        return Object.keys(this.people).find((name) => this.people[name].account === account) ?? account;
    }

    async refresh() {
        const { network, dao, people } = this;
        const [list, now, shop, thief] = await Promise.all([
            network.view(dao, 'get_proposals', { from_index: this.firstProposal ?? 0, limit: 50 }),
            network.time(),
            network.balance(people.shop.account),
            network.balance(people.thief.account),
        ]);
        this.proposals = await Promise.all(list.map(async (proposal) => {
            const passed = proposal.status === 'InProgress'
                ? await network.view(dao, 'get_proposal_passed_time', { id: proposal.id }) : null;
            const votes = Object.fromEntries(Object.entries(proposal.votes).map(([who, vote]) => [this.nameOf(who), vote]));
            const change = !proposal.kind.Transfer;
            return {
                ...proposal, votes, change, by: this.nameOf(proposal.proposer),
                readyAt: change && passed ? Number(BigInt(passed) / 10n ** 9n) + this.waitSeconds : null,
            };
        }));
        const received = (balance, start) => Number((balance - (start ?? balance)) / this.coin);
        this.now = now;
        this.balances = { shop: received(shop, this.shopStart), thief: received(thief, this.thiefStart) };
        // The account also holds what its storage costs, which is not for spending
        this.balances.dao = 100 - this.balances.shop - this.balances.thief;
    }

    /** 'won', 'lost' or 'playing' */
    get result() {
        return this.level.result(this);
    }

    find(id) {
        return this.proposals.find((proposal) => proposal.id === id);
    }
}

const finished = (steps) => (steps.every((step) => step.done) ? 'won' : 'playing');

export const levels = [
    {
        title: 'Your first payment',
        story: 'You own this account. It has two locks: your key, and an identity service that checks that it is really you. Buy something for {5}.',
        players: { key: 'You, with your key', identity: 'You, through the identity service' },
        ideas: [{ who: 'key', label: 'Propose to pay the shop {5}', description: 'Groceries', kind: (game) => game.payment('shop', 5) }],
        steps: (game) => [
            { text: 'Propose the payment', done: game.proposals.length > 0 },
            { text: 'Approve it with one of the two', done: game.proposals.some((p) => Object.keys(p.votes).length > 0) },
            { text: 'Approve it with the other, so that the shop gets its money', done: game.balances.shop >= 5 },
        ],
        result(game) { return finished(this.steps(game)); },
        lesson: 'One vote was enough for the ordinary DAO rules, but the policy script also wanted the other one. With both there was nothing to wait for, so the last approval sent the money.',
    },
    {
        title: 'Be the thief',
        story: 'You stole the owner\u2019s key. The account holds {100}, and you want it. Try all three ways in, and see each one through to the end.',
        players: { key: 'You, with the stolen key' },
        ideas: [
            { who: 'key', id: 'pay', label: 'Pay yourself {50}', description: 'Refund', kind: (game) => game.payment('thief', 50) },
            { who: 'key', id: 'join', label: 'Become the identity service', description: 'New identity service', kind: (game) => game.addMember('identity', 'thief') },
            { who: 'key', id: 'script', label: 'Replace the policy script', description: 'Small script update', kind: (game) => game.takeover() },
        ],
        // An attempt counts when it was approved and could not be finished. A change has to be stopped,
        // since before that it is only waiting.
        after(game, { id, action, outcome }) {
            const proposal = game.find(id);
            if (action !== 'Finalize' || !outcome.error || !proposal?.votes.key) return;
            if (proposal.change && proposal.status !== 'Rejected') return;
            const kind = proposal.kind;
            (game.memory.tried ??= new Set()).add(kind.Transfer ? 'pay' : kind.AddMemberToRole ? 'join' : 'script');
        },
        async beforeSkip(game) {
            for (const proposal of game.proposals) {
                if (proposal.change && proposal.status === 'InProgress') await game.act('identity', proposal.id, 'VoteReject');
            }
        },
        steps: (game) => [
            { text: 'Pay yourself: propose, approve, then try to finish it', done: !!game.memory.tried?.has('pay') },
            { text: 'Become the identity service: also wait {wait}', done: !!game.memory.tried?.has('join') },
            { text: 'Replace the policy script: also wait {wait}', done: !!game.memory.tried?.has('script') },
        ],
        result(game) { return finished(this.steps(game)); },
        lesson: 'The key alone can not pay, however long you wait. It can start changing the rules, but that has to wait, and while it waited the identity service rejected it. The key has no permission to reject anything back.',
    },
    {
        title: 'Stop the thief',
        story: 'Your key was stolen, and you only have the identity service left. Four changes are waiting. One of them is yours: your new phone. Reject the others before the wait of {wait} is over, then finish your own.',
        preparing: 'The thief is at work',
        players: { identity: 'You, through the identity service' },
        ideas: [],
        async setup(game) {
            const start = async (who, description, kind) => {
                const id = await game.propose(who, description, kind);
                await game.act(who, id, 'VoteApprove');
                return id;
            };
            const { memory } = game;
            memory.thief = [await start('key', 'Security upgrade', game.takeover())];
            memory.own = await start('identity', 'My new phone', game.addMember('key', 'phone'));
            memory.thief.push(await start('key', 'My new phone (corrected)', game.addMember('identity', 'thief')));
            memory.thief.push(await start('key', 'Clean up old members', game.removeMember('identity', 'identity')));
        },
        async afterWait(game) {
            const { memory } = game;
            for (const id of memory.thief) {
                if (game.find(id).status === 'InProgress') await game.act('key', id, 'Finalize');
            }
            await game.refresh();
            // With the script of the thief, the key is enough
            if (game.find(memory.thief[0]).status === 'Approved' && !memory.robbed) {
                memory.robbed = true;
                const id = await game.propose('key', 'Thank you', game.payment('thief', 95));
                await game.act('key', id, 'VoteApprove');
            }
        },
        steps: (game) => [
            ...game.memory.thief.map((id, index) => ({
                text: `Reject the ${['first', 'second', 'third'][index]} change that is not yours`,
                done: game.memory.thief.filter((id) => game.find(id).status === 'Rejected').length > index,
            })),
            { text: 'Finish your own when the wait is over', done: game.find(game.memory.own).status === 'Approved' },
        ],
        result(game) {
            if (game.memory.thief.some((id) => game.find(id).status === 'Approved')) return 'lost';
            return finished(this.steps(game));
        },
        lossText: (game) => game.memory.robbed
            ? 'The new script was accepted, and it asks for nothing. The thief paid themselves right away, with only the key.'
            : 'One of the thief\u2019s changes went through. Read what a change does, not what its description says.',
        lesson: 'The description is only what the proposer wrote. What counts is what the proposal does. The wait gave you time to look, and as a guardian the identity service could stop the changes. That only works if somebody notices, so a real wallet should tell you about every new proposal.',
    },
];
