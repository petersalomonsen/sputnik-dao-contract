import { Game, levels, unpack } from './game.js';

const $ = (id) => document.getElementById(id);

/** An element. Text is always set as text, since descriptions are written by whoever proposes. */
function el(tag, props = {}, ...children) {
    const element = Object.assign(document.createElement(tag), props);
    element.append(...children.filter((child) => child !== null && child !== undefined));
    return element;
}

const WON = 'two-locks-won';
const PLAYER = 'two-locks-player';
const readWon = () => { try { return JSON.parse(localStorage.getItem(WON)) ?? []; } catch { return []; } };
let won = readWon();
let current = 0;
let game;
let busy = '';
let message = '';
let shown = { shop: 0, thief: 0 };

const NAMES = { key: 'the key', identity: 'the identity service', thief: 'the thief', phone: 'your new phone', shop: 'the shop' };
const capital = (text) => text[0].toUpperCase() + text.slice(1);
const nameOf = (account) => NAMES[game.nameOf(account)] ?? account;

/** What a proposal does, from what is stored in the contract */
function effect({ kind }) {
    if (kind.Transfer) return `Pays ${game.money(Number(BigInt(kind.Transfer.amount) / game.coin))} to ${nameOf(kind.Transfer.receiver_id)}`;
    if (kind.AddMemberToRole) return `Gives ${nameOf(kind.AddMemberToRole.member_id)} the role \u201c${kind.AddMemberToRole.role}\u201d`;
    if (kind.RemoveMemberFromRole) return `Takes the role \u201c${kind.RemoveMemberFromRole.role}\u201d from ${nameOf(kind.RemoveMemberFromRole.member_id)}`;
    const action = kind.FunctionCall?.actions[0];
    if (action?.method_name === 'set_policy_script') {
        const { script, guardians } = JSON.parse(atob(action.args));
        const asks = script.includes('approvals: []') && !script.includes('approvals: [\'') ? 'asks for nobody' : 'asks for both';
        return `Replaces the policy script with one that ${asks}, and makes ${guardians.map(nameOf).join(', ')} the guardian`;
    }
    return JSON.stringify(kind);
}

function state(proposal) {
    if (proposal.status !== 'InProgress') return proposal.status === 'Approved' ? 'Done' : proposal.status;
    if (proposal.readyAt && game.config.faucet) {
        return `Approved, but can not be finished before ${new Date(proposal.readyAt * 1000).toLocaleTimeString()}`;
    }
    if (proposal.readyAt) {
        const days = Math.ceil((proposal.readyAt - game.now) / 86400);
        return days > 0 ? `Approved, but has to wait ${days} more ${days === 1 ? 'day' : 'days'}` : 'The wait is over, ready to finish';
    }
    const missing = ['key', 'identity'].filter((who) => proposal.votes[who] !== 'Approve');
    if (proposal.change || missing.length === 2) return 'Needs an approval';
    return `The script also wants ${NAMES[missing[0]]}`;
}

function explain(error) {
    if (error.startsWith('ERR_PROPOSAL_NOT_EXPIRED_OR_FAILED')) return 'The contract refused: this is not ready to be finished.';
    if (error.startsWith('ERR_PROPOSAL_NOT_IN_PROGRESS')) return 'The contract refused: this proposal is already decided.';
    if (error.startsWith('ERR_PERMISSION_DENIED')) return 'The contract refused: this role is not allowed to do that.';
    return `The contract refused: ${error}`;
}

async function run(text, work) {
    if (busy) return;
    busy = text;
    message = '';
    render();
    try {
        const outcome = await work();
        if (outcome?.error) message = explain(outcome.error);
    } catch (error) {
        console.error(error);
        message = `Something went wrong: ${error.message}. ${game.config.faucet ? 'Choose a level to start again.' : 'Is the playground still running?'}`;
    }
    busy = '';
    if (game.proposals && game.result === 'won' && !won.includes(current)) {
        won = [...new Set([...readWon(), current])];
        try { localStorage.setItem(WON, JSON.stringify(won)); } catch { /* only remembered until reload */ }
    }
    render();
    document.querySelector('.end')?.scrollIntoView({ block: 'nearest' });
}

const button = (label, onclick, main = false) => el('button', { textContent: label, onclick, disabled: !!busy, className: main ? 'main' : '' });

function choose(index) {
    if (busy) return;
    current = index;
    game.level = levels[index];
    game.proposals = null;
    shown = { shop: 0, thief: 0 };
    scrollTo(0, 0);
    run('Starting', () => game.start(levels[index], (text) => { busy = text; render(); }));
}

function renderMission() {
    const level = levels[current];
    const parts = [el('h2', { textContent: `${current + 1}. ${level.title}` }), el('p', { textContent: game.fill(level.story) })];
    if (game.proposals) {
        parts.push(el('ul', { className: 'steps' }, ...level.steps(game).map(({ text, done }) => el('li', { textContent: game.fill(text), className: done ? 'done' : '' }))));
        const { result } = game;
        if (result !== 'playing') {
            const next = levels[current + 1];
            parts.push(el('div', { className: `end ${result}` },
                el('h3', { textContent: result === 'won' ? 'You did it' : 'The thief won' }),
                el('p', { textContent: result === 'won' ? level.lesson : level.lossText(game) }),
                el('div', { className: 'row' },
                    result === 'won' && next ? button(`Next: ${next.title}`, () => choose(current + 1), true) : null,
                    button('Play again', () => choose(current), result === 'lost'))));
        } else {
            parts.push(el('div', { className: 'row' },
                ...level.ideas.map((idea) => button(game.fill(idea.label), () => run('Proposing', async () => {
                    await game.propose(idea.who, idea.description, idea.kind(game));
                    await game.refresh();
                }), true)),
                button(game.config.faucet ? `Wait ${game.waitText}` : `Let ${game.waitText} pass`,
                    () => run('Time is passing', () => game.wait((text) => { busy = text; render(); })))));
        }
    }
    $('mission').replaceChildren(...parts);
}

function card(proposal) {
    const actions = [];
    if (proposal.status === 'InProgress') {
        const several = Object.keys(game.level.players).length > 1;
        for (const who of Object.keys(game.level.players)) {
            const as = several ? ` with ${NAMES[who]}` : '';
            const act = (action, text) => () => run(text, () => game.play(who, proposal.id, action));
            if (!proposal.votes[who]) {
                actions.push(button(`Approve${as}`, act('VoteApprove', 'Approving'), several));
                if (who === 'identity') actions.push(button(`Reject${as}`, act('VoteReject', 'Rejecting')));
            }
        }
        const [who] = Object.keys(game.level.players);
        if (Object.values(proposal.votes).includes('Approve')) {
            actions.push(button('Try to finish', () => run('Finishing', () => game.play(who, proposal.id, 'Finalize'))));
        }
    } else if (proposal.status === 'Rejected' && proposal.by === 'key' && 'key' in game.level.players) {
        actions.push(button('Try to finish', () => run('Finishing', () => game.play('key', proposal.id, 'Finalize'))));
    }
    const votes = Object.entries(proposal.votes).map(([who, vote]) => `${NAMES[who]} ${vote === 'Approve' ? 'approved' : 'rejected'}`).join(', ');
    const list = el('dl');
    for (const [name, value] of [
        ['Description', `\u201c${proposal.description}\u201d`], ['What it does', effect(proposal)],
        ['Proposed by', NAMES[proposal.by]], ['Votes', votes ? capital(votes) : 'None yet'],
    ]) list.append(el('dt', { textContent: name }), el('dd', { textContent: value }));
    return el('article', { className: 'card' },
        el('h3', { className: `state ${proposal.status}`, textContent: state(proposal) }), list, el('div', { className: 'row' }, ...actions));
}

function render() {
    $('levels').replaceChildren(...levels.map((level, index) => {
        const item = button(`${won.includes(index) ? '✓ ' : ''}${index + 1}. ${level.title}`, () => choose(index));
        if (index === current) item.setAttribute('aria-current', 'true');
        return item;
    }));
    renderMission();
    $('status').textContent = busy ? `${busy}\u2026` : message;
    $('status').className = busy ? '' : 'message';
    const list = game?.proposals;
    $('proposals').replaceChildren(el('h2', { textContent: 'Proposals' }), ...(list?.length ? list.map(card) : [
        el('p', { className: 'empty', textContent: list ? 'Nothing has been proposed yet.' : 'A new account is being set up for you.' }),
    ]));

    // The picture shows the last proposal that somebody voted on
    const latest = list?.findLast((proposal) => proposal.status === 'InProgress' && Object.keys(proposal.votes).length)
        ?? list?.findLast((proposal) => Object.keys(proposal.votes).length);
    for (const who of ['key', 'identity']) {
        const vote = latest?.votes[who];
        $(`lock-${who}`).setAttribute('class', vote === 'Approve' ? 'open' : vote ? 'no' : '');
    }
    const { dao = 100, shop = 0, thief = 0 } = list ? game.balances : {};
    $('sum').textContent = game.money(dao);
    $('till').textContent = `Shop: ${game.money(shop)}`;
    const classes = [current > 0 ? 'thief' : ''];
    if (shop > shown.shop) classes.push('toshop');
    if (thief > shown.thief) classes.push('tothief');
    if (!busy || classes.length > 1) $('scene').setAttribute('class', classes.join(' '));
    shown = { shop, thief };
    renderLog();
    renderRules();
}

/** Testnet has a public explorer, where everything can be looked up */
const onExplorer = (kind, id) => (game.config.explorer
    ? el('a', { href: `${game.config.explorer}/${kind}/${id}`, target: '_blank', rel: 'noopener', textContent: id }) : id);

const DOES = { Propose: 'proposed', VoteApprove: 'approved', VoteReject: 'rejected', Finalize: 'tried to finish' };

function renderLog() {
    const start = game.firstProposal ?? 0;
    $('log').replaceChildren(...game.log.toReversed().map(({ who, what, id, hash, gas, error }) => el('li', { className: error ? 'no' : '' },
        `${capital(NAMES[who])} ${what === 'Finalize' && !error ? 'finished' : DOES[what]} proposal ${id - start + 1}${error ? `: ${error}` : ''}`,
        el('small', {}, `${(gas / 1e12).toFixed(1)} Tgas, transaction `, onExplorer('txns', hash)))));
    if (!game.log.length) $('log').append(el('li', { textContent: 'Your transactions show up here.' }));
}

function renderRules() {
    if (!game.script) return;
    $('rules').replaceChildren(
        el('ul', {},
            el('li', { textContent: 'The key can propose, approve and finish, but not reject.' }),
            el('li', { textContent: 'The identity service can do everything, and is the guardian: it can stop changes of the rules.' }),
            el('li', { textContent: `Changes of members, script or contract wait for ${game.waitText}.` }),
            game.config.faucet ? el('li', {}, 'This is the account: ', onExplorer('address', game.dao)) : null,
            game.config.faucet ? el('li', { textContent: 'Your browser has a spare key to it, only for deleting it when you start again, so that the test tokens can be reused. A real account should not have one.' }) : null),
        el('details', {}, el('summary', { textContent: 'The policy script, as it is stored in the contract' }), el('pre', { textContent: game.script })));
}

try {
    const get = async (file) => {
        const response = await fetch(file);
        if (!response.ok) throw new Error(`could not load ${file}`);
        return response;
    };
    const config = await (await get('config.json')).json();
    const wasm = await unpack(await get(config.wasm ?? 'dao.wasm'));
    // Only test tokens, so the keys can be kept in the browser
    const store = config.faucet ? {
        load: () => JSON.parse(localStorage.getItem(PLAYER)),
        save: (player) => localStorage.setItem(PLAYER, JSON.stringify(player)),
    } : undefined;
    game = await Game.connect(config, new Uint8Array(wasm), store);
    if (config.about) $('about').textContent = config.about;
    const next = levels.findIndex((_, index) => !won.includes(index));
    choose(Math.max(0, next));
} catch (error) {
    console.error(error);
    $('mission').replaceChildren(el('h2', { textContent: 'The playground did not start' }), el('p', { textContent: error.message }));
}
