use super::http::{assert_logged, engine, network, run_script};
use super::*;

// What `modules/SignedFetch.js` does, through the host: the scene's identity headers dropped,
// the body hashed and the request signed by the engine, then sent with the engine's headers
// as any request of the scene's is.
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn signed_fetch() {
    let script = r#"
        const { signedFetch, getHeaders } = require('~system/SignedFetch');
        async function run() {
            const signed = await signedFetch({
                url: 'https://api.example/echo',
                init: {
                    method: 'POST',
                    body: '{"a":1}',
                    headers: {
                        'X-Identity-Metadata': 'forged',
                        'x-authoritative-scope': 'forged',
                        'X-Identity-Auth-Chain-0': 'forged',
                        accept: 'text/plain',
                    },
                },
            });
            const echo = JSON.parse(signed.body);
            const sent = echo.headers;
            console.log(`signedFetch ${signed.ok} ${signed.status} ${signed.statusText} ${signed.headers.get('Content-Type')}`);
            console.log(`sent ${echo.method} ${sent['x-identity-auth-chain-0']} ${sent['x-authoritative-scope']} ${sent.accept} ${echo.body}`);
            console.log(`metadata ${sent['x-identity-metadata']}`);

            for (const headers of [[['X-Identity-Timestamp', 'forged'], ['x-b', 'pairs']], new Headers({ 'x-identity-timestamp': 'forged', 'x-b': 'headers' })]) {
                const echo = JSON.parse((await signedFetch({ url: 'https://api.example/echo', init: { headers } })).body);
                console.log(`headers ${echo.method} ${echo.headers['x-identity-timestamp']} ${echo.headers['x-b']}`);
            }

            const got = await getHeaders({ url: 'https://api.example/echo', init: { method: 'PUT', body: '' } });
            console.log(`getHeaders ${Object.keys(got.headers).sort().join(',')}`);

            const stored = await signedFetch({
                url: 'https://storage.decentraland.org/values/a%2Fb?x=1',
                init: { method: 'PUT', body: '{"v":1}', headers: { 'Content-Type': 'application/json' } },
            });
            console.log(`stored ${stored.ok} ${stored.status} ${stored.statusText} ${stored.headers.get('content-type')} ${stored.body}`);

            const missing = await signedFetch({ url: 'https://api.example/missing' });
            console.log(`missing ${missing.ok} ${missing.status} ${missing.body}`);

            for (const [name, call] of [
                ['unbound', () => signedFetch({ url: 'https://legacy.example/echo', init: { method: 'POST', body: 'x' } })],
                ['not a string', () => signedFetch({ url: { toString: () => 'https://api.example/echo' } })],
                ['header not a string', () => getHeaders({ url: 'https://api.example/echo', init: { headers: { a: 1 } } })],
                ['refused', () => signedFetch({ url: 'https://denied.example/' })],
                ['network error', () => signedFetch({ url: 'https://down.example/' })],
                ['storage unanswered', () => signedFetch({ url: 'https://storage.decentraland.org/values/missing' })],
            ]) {
                try {
                    await call();
                    console.log(`${name} not seen`);
                } catch (error) {
                    console.log(`${name}: ${error.name} ${error.message}`);
                }
            }
        }
    "#;
    let signed = Rc::new(RefCell::new(Vec::new()));
    let logs = run_script(script, engine(signed.clone()), Some(network), 80);
    // the SHA-256 of `{"a":1}`
    let hash = "015abd7f5cc57a2dd94b7590f04ad8084273905ee33ec5cebeae62276a97f862";
    let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    assert_logged(
        &logs,
        &[
            "signedFetch true 200 OK application/json",
            "sent POST signer undefined text/plain {\\\"a\\\":1}",
            &format!("metadata {{\\\"hashPayload\\\":\\\"{hash}\\\"}}"),
            "headers GET 1 pairs",
            "headers GET 1 headers",
            "getHeaders x-identity-auth-chain-0,x-identity-metadata,x-identity-timestamp",
            "stored true 200 OK text/plain PUT /values/a%2Fb?x=1 none none",
            "missing false 404 no such thing",
            "unbound: Error signed fetch signer did not bind the request body",
            "not a string: TypeError signed fetch URL, method and body must be strings",
            "header not a string: TypeError signed fetch headers must be strings",
            "refused: Error User denied fetch request",
            "network error: Error error sending request for url (https://down.example/)",
            "storage unanswered: Error the storage service did not answer",
        ],
    );
    // what the engine was asked to sign: the method as the scene gave it, and no hash for no body
    assert_eq!(
        signed.borrow()[..5],
        [
            format!("POST https://api.example/echo {hash}"),
            "get https://api.example/echo none".to_owned(),
            "get https://api.example/echo none".to_owned(),
            format!("PUT https://api.example/echo {empty}"),
            "get https://api.example/missing none".to_owned(),
        ]
    );
}
