// Shows the playground from its contract on testnet, for when https://testnet.page does not answer.
// It does the same as web4: asks the contract for each file. Nothing but Node.js is needed.
import { createServer } from 'node:http';

const account = process.env.ACCOUNT ?? 'two-locks.testnet';
const rpc = process.env.RPC ?? 'https://testnet-rpc.intea.rs';
const port = process.env.PORT ?? 8081;

createServer(async ({ url }, response) => {
    try {
        const request = { path: url.split('?')[0] };
        const answer = await fetch(rpc, {
            method: 'POST',
            headers: { 'content-type': 'application/json' },
            body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'query', params: {
                request_type: 'call_function', finality: 'final', account_id: account, method_name: 'web4_get',
                args_base64: Buffer.from(JSON.stringify({ request })).toString('base64'),
            } }),
        });
        const { result, error } = await answer.json();
        if (!result?.result) throw new Error(JSON.stringify(error ?? result));
        const { contentType, body } = JSON.parse(Buffer.from(result.result));
        response.writeHead(200, { 'content-type': contentType, 'cache-control': 'no-store' }).end(Buffer.from(body, 'base64'));
    } catch (error) {
        response.writeHead(502).end(String(error));
    }
}).listen(port, '127.0.0.1', () => console.log(`${account} is ready: http://localhost:${port}`));
