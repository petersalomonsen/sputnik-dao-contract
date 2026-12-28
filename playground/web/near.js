// The little that the playground needs from NEAR: keys, transactions and views. No dependencies,
// so that the page can be served from anywhere, also from a contract.

const ALPHABET = '123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz';

export function base58encode(bytes) {
    let number = 0n;
    for (const byte of bytes) number = number * 256n + BigInt(byte);
    let text = '';
    for (; number > 0n; number /= 58n) text = ALPHABET[Number(number % 58n)] + text;
    for (let i = 0; i < bytes.length && bytes[i] === 0; i++) text = '1' + text;
    return text;
}

export function base58decode(text) {
    let number = 0n;
    for (const char of text) number = number * 58n + BigInt(ALPHABET.indexOf(char));
    const bytes = [];
    for (; number > 0n; number /= 256n) bytes.unshift(Number(number % 256n));
    for (let i = 0; i < text.length && text[i] === '1'; i++) bytes.unshift(0);
    return new Uint8Array(bytes);
}

export function base64encode(bytes) {
    let binary = '';
    for (let i = 0; i < bytes.length; i += 0x8000) {
        binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    }
    return btoa(binary);
}

const toBytes = (text) => new TextEncoder().encode(text);
const fromBase64 = (text) => new TextDecoder().decode(Uint8Array.from(atob(text), (c) => c.charCodeAt(0)));

/** A key pair, new or from the text form `ed25519:...` */
export async function createKey(text) {
    const seed = text
        ? base58decode(text.replace('ed25519:', '')).slice(0, 32)
        : crypto.getRandomValues(new Uint8Array(32));
    // The fixed start of a private Ed25519 key in the PKCS #8 format
    const start = [0x30, 0x2e, 2, 1, 0, 0x30, 5, 6, 3, 0x2b, 0x65, 0x70, 4, 0x22, 4, 0x20];
    const key = await crypto.subtle.importKey('pkcs8', new Uint8Array([...start, ...seed]), 'Ed25519', true, ['sign']);
    const { x } = await crypto.subtle.exportKey('jwk', key);
    const publicKey = Uint8Array.from(atob(x.replaceAll('-', '+').replaceAll('_', '/')), (c) => c.charCodeAt(0));
    return {
        publicKey,
        publicKeyText: 'ed25519:' + base58encode(publicKey),
        sign: async (data) => new Uint8Array(await crypto.subtle.sign('Ed25519', key, data)),
    };
}

/** Borsh, the binary format of transactions */
class Writer {
    parts = [];
    bytes(bytes) { this.parts.push(bytes); return this; }
    u8(value) { return this.bytes(new Uint8Array([value])); }
    number(value, size) {
        const bytes = new Uint8Array(size);
        let rest = BigInt(value);
        for (let i = 0; i < size; i++, rest >>= 8n) bytes[i] = Number(rest & 255n);
        return this.bytes(bytes);
    }
    data(bytes) { return this.number(bytes.length, 4).bytes(bytes); }
    text(value) { return this.data(toBytes(value)); }
    result() {
        const result = new Uint8Array(this.parts.reduce((sum, part) => sum + part.length, 0));
        let position = 0;
        for (const part of this.parts) { result.set(part, position); position += part.length; }
        return result;
    }
}

export const NEAR = 10n ** 24n;
const TGAS = 10n ** 12n;

export const actions = {
    createAccount: () => (w) => w.u8(0),
    deployContract: (code) => (w) => w.u8(1).data(code),
    functionCall: (method, args, tgas = 300) => (w) =>
        w.u8(2).text(method).data(toBytes(JSON.stringify(args))).number(BigInt(tgas) * TGAS, 8).number(0, 16),
    transfer: (amount) => (w) => w.u8(3).number(amount, 16),
    // Full access
    addKey: (publicKey) => (w) => w.u8(5).u8(0).bytes(publicKey).number(0, 8).u8(1),
};

/** What went wrong, in the words of the contract if it has any */
export function errorText(failure) {
    const text = JSON.stringify(failure);
    return text.match(/ERR_[A-Z_]+(: [^"\\]*)?/)?.[0] ?? text.match(/panicked at '?([^"\\]*)/)?.[1] ?? text;
}

export class Network {
    constructor(rpc) {
        this.rpc = rpc;
        this.queues = new Map();
    }

    async request(method, params) {
        const response = await fetch(this.rpc, {
            method: 'POST',
            headers: { 'content-type': 'application/json' },
            body: JSON.stringify({ jsonrpc: '2.0', id: 1, method, params }),
        });
        const { result, error } = await response.json();
        if (error || result?.error) throw new Error(errorText(error ?? result.error));
        return result;
    }

    async view(account, method, args = {}) {
        const result = await this.request('query', {
            request_type: 'call_function', finality: 'optimistic', account_id: account,
            method_name: method, args_base64: base64encode(toBytes(JSON.stringify(args))),
        });
        return JSON.parse(new TextDecoder().decode(new Uint8Array(result.result)));
    }

    async balance(account) {
        const { amount } = await this.request('query', { request_type: 'view_account', finality: 'optimistic', account_id: account });
        return BigInt(amount);
    }

    /** Transactions from the same account are sent one at a time, since each has a number. */
    send(signer, receiver, actionList) {
        const send = async () => {
            for (let tries = 1; ; tries++) {
                try {
                    return await this.#send(signer, receiver, actionList);
                } catch (error) {
                    // Another tab may have used the same number
                    if (tries === 5 || !error.message.includes('InvalidNonce')) throw error;
                    await new Promise((resolve) => setTimeout(resolve, 300));
                }
            }
        };
        const result = (this.queues.get(signer.account) ?? Promise.resolve()).then(send, send);
        this.queues.set(signer.account, result);
        return result;
    }

    async #send({ account, key }, receiver, actionList) {
        const access = await this.request('query', {
            request_type: 'view_access_key', finality: 'optimistic', account_id: account, public_key: key.publicKeyText,
        });
        const writer = new Writer()
            .text(account).u8(0).bytes(key.publicKey).number(BigInt(access.nonce) + 1n, 8)
            .text(receiver).bytes(base58decode(access.block_hash)).number(actionList.length, 4);
        actionList.forEach((action) => action(writer));
        const transaction = writer.result();
        const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', transaction));
        const signed = new Writer().bytes(transaction).u8(0).bytes(await key.sign(hash)).result();
        const result = await this.request('send_tx', { signed_tx_base64: base64encode(signed), wait_until: 'EXECUTED' });
        const outcome = { hash: base58encode(hash), gas: 0 };
        for (const { outcome: { gas_burnt } } of [result.transaction_outcome, ...result.receipts_outcome]) outcome.gas += gas_burnt;
        if (result.status.Failure) outcome.error = errorText(result.status.Failure);
        else if (result.status.SuccessValue) outcome.value = JSON.parse(fromBase64(result.status.SuccessValue));
        return outcome;
    }

    /** The time on the chain, in seconds */
    async time() {
        const { header } = await this.request('block', { finality: 'optimistic' });
        return header.timestamp / 1e9;
    }

    /** Only the sandbox can do this. The launcher sets it up so that a block is around 12 hours. */
    async skip(seconds) {
        const end = await this.time() + seconds;
        for (let left = seconds; left > 0; left = end - await this.time()) {
            await this.request('sandbox_fast_forward', { delta_height: Math.max(1, Math.ceil(left / 43200)) });
        }
    }
}
