use super::*;
use common::rpc::RpcCall;
use dcl_js::http::{HttpRequest, HttpResponse, HttpResult};

/// What a scene's permitted requests reach in place of the network: `api.example` answers
/// `/data.json`, `/bytes`, `/echo` (the request it got, as JSON) and nothing else, and
/// `down.example` is unreachable.
pub(super) fn network() -> HttpClient {
    HttpClient::new(|request: HttpRequest| async move { respond(request) })
}

fn respond(request: HttpRequest) -> HttpResult {
    let found = |content_type: &str, body: Vec<u8>| HttpResponse {
        status: 200,
        status_text: "OK".to_owned(),
        headers: vec![("content-type".to_owned(), content_type.to_owned())],
        url: request.url.clone(),
        body,
    };
    Ok(match request.url.as_str() {
        "https://down.example/" => {
            return Err("error sending request for url (https://down.example/)".to_owned())
        }
        "https://api.example/data.json" => found(
            "application/json",
            br#"{"name":"plaza","count":3}"#.to_vec(),
        ),
        "https://api.example/bytes" => found("application/octet-stream", vec![0, 1, 2, 255]),
        "https://api.example/echo" => {
            let headers = request
                .headers
                .iter()
                .map(|(name, value)| (name.to_ascii_lowercase(), value.clone().into()))
                .collect::<serde_json::Map<_, _>>();
            let echo = serde_json::json!({
                "method": request.method,
                "headers": headers,
                "body": request.body.as_deref().map(String::from_utf8_lossy),
            });
            found("application/json", echo.to_string().into_bytes())
        }
        _ => HttpResponse {
            status: 404,
            status_text: "Not Found".to_owned(),
            headers: Vec::new(),
            url: request.url.clone(),
            body: b"no such thing".to_vec(),
        },
    })
}

/// The engine as a scene's requests see it: the Fetch permission granted for everything but
/// `denied.example`, and a request signed with the body's hash it was given, except for
/// `legacy.example`, which it signs as an engine that hashes nothing. Each signing request is
/// recorded in `signed` as `method uri body_hash`.
pub(super) fn engine(signed: Rc<RefCell<Vec<String>>>) -> Engine {
    Engine {
        answer: Some(Box::new(move |call| match call {
            RpcCall::RequestGenericPermission {
                message, response, ..
            } => response.send(!message.unwrap_or_default().contains("denied.example")),
            // as a server's engine: a request to a hardcoded storage host is sent to the storage
            // service, which answers with what it received
            RpcCall::SignRequest(request)
                if request.takes_performed
                    && request.uri.starts_with("https://storage.decentraland.org/") =>
            {
                let path = request
                    .uri
                    .trim_start_matches("https://storage.decentraland.org");
                let echo = format!(
                    "{} {path} {} {}",
                    request.method,
                    request.body.as_deref().unwrap_or("none"),
                    request.content_type.as_deref().unwrap_or("none")
                );
                let answer = match path {
                    "/values/missing" => common::rpc::SceneStorageAnswer::refused(
                        common::rpc::SceneStorageError::Network,
                    ),
                    _ => common::rpc::SceneStorageAnswer::answered(
                        200,
                        echo.into_bytes(),
                        Some("text/plain".to_owned()),
                    ),
                };
                request
                    .response
                    .send(Ok(common::rpc::SignReply::Performed(answer)));
            }
            RpcCall::SignRequest(request) => {
                let headers = sign(&signed, &request.method, &request.uri, &request.body_hash);
                request
                    .response
                    .send(Ok(common::rpc::SignReply::Headers(headers)));
            }
            _ => (),
        })),
        ..Default::default()
    }
}

/// The headers the engine signs a request with, recording it in `signed` as `method uri body_hash`.
fn sign(
    signed: &RefCell<Vec<String>>,
    method: &str,
    uri: &str,
    body_hash: &Option<String>,
) -> Vec<(String, String)> {
    signed.borrow_mut().push(format!(
        "{method} {uri} {}",
        body_hash.as_deref().unwrap_or("none")
    ));
    let metadata = match body_hash {
        Some(hash) if !uri.contains("legacy.example") => format!(r#"{{"hashPayload":"{hash}"}}"#),
        _ => "{}".to_owned(),
    };
    vec![
        ("x-identity-auth-chain-0".to_owned(), "signer".to_owned()),
        ("x-identity-timestamp".to_owned(), "1".to_owned()),
        ("x-identity-metadata".to_owned(), metadata),
    ]
}

/// Runs `script` in the interpreter guest against `engine` and `network` (the network itself
/// when `None`), and answers what it logged. The script's `run` is started from `onStart` and
/// not awaited by any tick.
pub(super) fn run_script(
    script: &str,
    engine: Engine,
    network: Option<fn() -> HttpClient>,
    ticks: usize,
) -> Vec<String> {
    let wasm = std::fs::read(format!("{GUESTS}/built/js_guest.wasm"))
        .expect("build the interpreter guest first");
    let module = Module::new(&ENGINE, wasm).unwrap();
    let source = format!(
        r#"
        const {{ crdtSendToRenderer }} = require('~system/EngineApi');
        {script}
        module.exports.onStart = async function () {{
            run().then(
                () => console.log('done'),
                (error) => console.log(`failed: ${{error.message}} ${{error.stack}}`)
            );
        }};
        module.exports.onUpdate = async function () {{
            await crdtSendToRenderer({{ data: new Uint8Array(0) }});
        }};
        "#
    );
    let scene_js = SceneJsFile(std::sync::Arc::new(source));
    let run = run_with_network(Code::Interpreter(module), scene_js, network);
    play_against(engine, run, ticks).logs
}

/// Each `expected` line is logged, in order, and the script got to its end.
pub(super) fn assert_logged(logs: &[String], expected: &[&str]) {
    // a scene's `console.log` of one string writes it quoted
    let lines = logs
        .iter()
        .map(|line| line.trim_start_matches("LOG ").trim_matches('"'))
        .collect::<Vec<_>>();
    let mut at = 0;
    for line in expected {
        match lines[at..].iter().position(|logged| logged == line) {
            Some(found) => at += found + 1,
            None => panic!("not logged in order: {line}\n{logs:#?}"),
        }
    }
    assert!(lines.contains(&"done"), "{logs:#?}");
}

#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn fetch() {
    let script = r#"
        async function run() {
            const got = await fetch('https://api.example/data.json');
            console.log(`get ${got.ok} ${got.status} ${got.statusText} ${got.headers.get('Content-Type')} ${got.url}`);
            const data = await got.json();
            console.log(`json ${data.name} ${data.count}`);

            const posted = await fetch('https://api.example/echo', {
                method: 'post',
                headers: { 'X-Custom': ' padded ', Accept: 'application/json' },
                body: JSON.stringify({ a: 1 }),
            });
            const echo = await posted.json();
            const sent = echo.headers;
            console.log(`post ${echo.method} ${sent['x-custom']} ${sent.accept} ${sent['accept-language']} ${sent['content-type']} ${echo.body}`);

            const headers = new Headers([['X-A', '1']]);
            headers.append('x-a', '2');
            headers.set('X-B', 'b');
            console.log(`headers ${headers.get('x-a')} ${headers.has('X-B')} ${headers.get('nothing')} ${[...headers.keys()].join(',')}`);
            try {
                headers.append('bad name', 'x');
            } catch (error) {
                console.log(`bad header ${error.name}`);
            }
            const put = await (await fetch('https://api.example/echo', { method: 'PUT', headers, body: new Uint8Array([104, 105]) })).json();
            console.log(`put ${put.method} ${put.headers['x-a']} ${put.headers['content-type']} ${put.headers.accept} ${put.body}`);

            const missing = await fetch('https://api.example/missing');
            console.log(`missing ${missing.ok} ${missing.status} ${missing.statusText} ${await missing.text()}`);
            try {
                await missing.text();
            } catch (error) {
                console.log(`read twice ${error.name} ${missing.bodyUsed}`);
            }

            const bytes = await fetch('https://api.example/bytes');
            const buffer = await bytes.clone().arrayBuffer();
            console.log(`arrayBuffer ${buffer instanceof ArrayBuffer} ${Array.from(new Uint8Array(buffer)).join(',')}`);
            console.log(`bytes ${Array.from(await bytes.bytes()).join(',')}`);

            try {
                await fetch('https://down.example/');
                console.log('network error not seen');
            } catch (error) {
                console.log(`network error: ${error.message}`);
            }
            try {
                await fetch('https://denied.example/');
                console.log('refusal not seen');
            } catch (error) {
                console.log(`refused: ${error.message}`);
            }
            try {
                await fetch('https://api.example/echo', { body: 'x' });
            } catch (error) {
                console.log(`get with a body: ${error.name}`);
            }

            const controller = new AbortController();
            const aborting = fetch('https://api.example/data.json', { signal: controller.signal });
            controller.abort();
            try {
                await aborting;
            } catch (error) {
                console.log(`aborted: ${error.name} ${controller.signal.aborted}`);
            }
            try {
                await fetch('https://api.example/data.json', { signal: AbortSignal.abort() });
            } catch (error) {
                console.log(`aborted before: ${error.name}`);
            }

            const request = new Request('https://api.example/echo', { method: 'delete' });
            const deleted = await (await fetch(request)).json();
            console.log(`request ${request.method} ${deleted.method}`);
            const made = new Response('{"x":2}', { status: 201, headers: { 'content-type': 'application/json' } });
            console.log(`response ${made.ok} ${made.status} ${(await made.json()).x} ${Response.json({ y: 3 }).headers.get('content-type')}`);
        }
    "#;
    let logs = run_script(script, engine(Default::default()), Some(network), 80);
    assert_logged(
        &logs,
        &[
            "get true 200 OK application/json https://api.example/data.json",
            "json plaza 3",
            "post POST padded application/json * text/plain;charset=UTF-8 {\\\"a\\\":1}",
            "headers 1, 2 true null x-a,x-b",
            "bad header TypeError",
            "put PUT 1, 2 undefined */* hi",
            "missing false 404 Not Found no such thing",
            "read twice TypeError true",
            "arrayBuffer true 0,1,2,255",
            "bytes 0,1,2,255",
            "network error: error sending request for url (https://down.example/)",
            "refused: User denied fetch request",
            "get with a body: TypeError",
            "aborted: AbortError true",
            "aborted before: AbortError",
            "request DELETE DELETE",
            "response true 201 2 application/json",
        ],
    );
}

#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn url_and_base64() {
    let script = r#"
        async function run() {
            const url = new URL('/path/../api?q=a b&x=1#frag', 'https://Example.COM:443/base/');
            console.log(`url ${url.href} ${url.host} ${url.pathname} ${url.search} ${url.hash} ${url.origin}`);
            url.searchParams.set('q', 'c&d');
            url.searchParams.append('e', 'é');
            console.log(`params ${url.search} ${url.searchParams.get('x')} ${url}`);
            console.log(`port ${new URL('http://localhost:8080/a').port} ${new URL('http://h.example:80/').host}`);
            console.log(`relative ${new URL('next.json', 'https://cdn.example/a/b/index.json')}`);
            console.log(`query ${new URLSearchParams({ a: '1', b: 'two words' })} ${new URLSearchParams('?a=1&a=2&b=%41+B').getAll('a').join('|')} ${new URLSearchParams('b=%41+B').get('b')}`);
            try {
                new URL('not a url');
            } catch (error) {
                console.log(`bad url ${error.name}`);
            }
            console.log(`base64 ${btoa('hello, world')} ${atob('aGVsbG8sIHdvcmxk')} ${atob(' aGk= ')} ${btoa(atob('AP8='))}`);
            try {
                btoa('€');
            } catch (error) {
                console.log(`btoa ${error.name}`);
            }
            try {
                atob('a');
            } catch (error) {
                console.log(`atob ${error.name}`);
            }
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 6);
    assert_logged(
        &logs,
        &[
            "url https://example.com/api?q=a%20b&x=1#frag example.com /api ?q=a%20b&x=1 #frag https://example.com",
            "params ?q=c%26d&x=1&e=%C3%A9 1 https://example.com/api?q=c%26d&x=1&e=%C3%A9#frag",
            "port 8080 h.example",
            "relative https://cdn.example/a/b/next.json",
            "query a=1&b=two+words 1|2 A B",
            "bad url TypeError",
            "base64 aGVsbG8sIHdvcmxk hello, world hi AP8=",
            "btoa InvalidCharacterError",
            "atob InvalidCharacterError",
        ],
    );
}

// The native client's own address policy, with no fake behind it: a scene's request for a
// loopback, private, link-local or CGNAT address, or another scheme, is refused before anything
// is dialled. (Every address here is a literal, so nothing is looked up either.)
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn the_network_refuses_non_public_addresses() {
    let script = r#"
        async function run() {
            for (const url of [
                'http://127.0.0.1:9/',
                'http://[::1]/',
                'http://10.0.0.1/',
                'http://169.254.169.254/latest/meta-data/',
                'http://100.64.0.1/',
                'file:///etc/passwd',
            ]) {
                try {
                    await fetch(url);
                    console.log(`${url} fetched`);
                } catch (error) {
                    console.log(`${url} ${error.message}`);
                }
            }
        }
    "#;
    let logs = run_script(script, engine(Default::default()), None, 40);
    let refused = "request to a non-public address is not allowed";
    assert_logged(
        &logs,
        &[
            &format!("http://127.0.0.1:9/ {refused}"),
            &format!("http://[::1]/ {refused}"),
            &format!("http://10.0.0.1/ {refused}"),
            &format!("http://169.254.169.254/latest/meta-data/ {refused}"),
            &format!("http://100.64.0.1/ {refused}"),
            "file:///etc/passwd fetch URL has no origin",
        ],
    );
}
