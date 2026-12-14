use std::cell::Cell;

use super::*;
use common::{rpc::RpcCall, structs::PermissionType};
use dcl_js::web_socket::{Connection, EventQueue, Outgoing, SocketControl, SocketEvent};

use super::http::assert_logged;

/// What a scene's permitted sockets reach in place of the network: `down.example` cannot be
/// reached, and anything else is a server that answers with the first protocol offered and
/// echoes what it is sent (text prefixed, bytes reversed), except for a few texts it acts on.
pub(super) fn network() -> WebSocketClient {
    WebSocketClient::new(|url, protocols| {
        let events = EventQueue::default();
        let server = Rc::new(Server {
            events: events.clone(),
            open: Cell::new(false),
        });
        if url == "wss://down.example/" {
            events.push(Err(
                "failed to connect to WebSocket: Connection refused".to_owned()
            ));
        } else {
            events.push(Ok(SocketEvent::Open {
                protocol: protocols.first().cloned().unwrap_or_default(),
                extensions: String::new(),
            }));
            server.open.set(true);
        }
        Connection {
            events: events.stream(),
            control: server,
        }
    })
}

struct Server {
    events: EventQueue,
    open: Cell<bool>,
}

impl Server {
    fn reply(&self, event: SocketEvent) {
        self.events.push(Ok(event));
    }
}

impl SocketControl for Server {
    fn send(&self, data: Outgoing) -> Result<(), String> {
        if !self.open.get() {
            return Err("the socket is not open".to_owned());
        }
        match data {
            Outgoing::Text(text) if text == "close me" => {
                self.open.set(false);
                self.reply(SocketEvent::Close {
                    code: 4000,
                    reason: "bye".to_owned(),
                    clean: true,
                });
            }
            // several messages at once, which the scene has to see in order
            Outgoing::Text(text) if text == "burst" => {
                for index in 0..5 {
                    self.reply(SocketEvent::Text(format!("burst {index}")));
                }
                self.reply(SocketEvent::Binary(vec![9, 9]));
            }
            Outgoing::Text(text) if text == "fail" => {
                self.open.set(false);
                self.reply(SocketEvent::Error("connection reset".to_owned()));
                self.reply(SocketEvent::Close {
                    code: 1006,
                    reason: String::new(),
                    clean: false,
                });
            }
            Outgoing::Text(text) => self.reply(SocketEvent::Text(format!("echo {text}"))),
            Outgoing::Binary(bytes) => {
                self.reply(SocketEvent::Binary(bytes.into_iter().rev().collect()))
            }
        }
        Ok(())
    }

    fn close(&self, code: Option<u16>, reason: Option<String>) -> Result<(), String> {
        if !self.open.replace(false) {
            return Err("the socket is not open".to_owned());
        }
        self.reply(SocketEvent::Close {
            code: code.unwrap_or(1005),
            reason: reason.unwrap_or_default(),
            clean: true,
        });
        Ok(())
    }
}

/// The engine as a scene's sockets see it: every permission granted but for `denied.example`,
/// each asked for recorded in `asked` as `type url`.
fn engine(asked: Rc<RefCell<Vec<String>>>) -> Engine {
    Engine {
        answer: Some(Box::new(move |call| {
            if let RpcCall::RequestGenericPermission {
                ty,
                message,
                response,
            } = call
            {
                let url = message.unwrap_or_default();
                asked.borrow_mut().push(format!("{ty:?} {url}"));
                response.send(!url.contains("denied.example"));
            }
        })),
        ..Default::default()
    }
}

/// Runs `script` in the interpreter guest against `engine` and `sockets` (the network itself
/// when `None`), and answers what it logged. The script's `run` is started from `onStart` and
/// not awaited by any tick.
fn run_script(
    script: &str,
    engine: Engine,
    sockets: Option<fn() -> WebSocketClient>,
    ticks: usize,
) -> Vec<String> {
    let wasm = std::fs::read(format!("{GUESTS}/built/js_guest.wasm"))
        .expect("build the interpreter guest first");
    let module = Module::new(&ENGINE, wasm).unwrap();
    let source = format!(
        r#"
        const {{ crdtGetState, crdtSendToRenderer }} = require('~system/EngineApi');
        {script}
        module.exports.onStart = async function () {{
            await crdtGetState({{ data: new Uint8Array(0) }});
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
    let run = run_with_clients(Code::Interpreter(module), scene_js, None, sockets);
    play_against(engine, run, ticks).logs
}

// Waiting on a socket, for the scripts below.
const UNTIL: &str = r#"
    const until = (socket, type) =>
        new Promise((resolve) => socket.addEventListener(type, resolve, { once: true }));
"#;

#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn web_socket() {
    let script = format!(
        r#"{UNTIL}
        async function run() {{
            console.log(`states ${{WebSocket.CONNECTING}} ${{WebSocket.OPEN}} ${{WebSocket.CLOSING}} ${{WebSocket.CLOSED}}`);
            const socket = new WebSocket('wss://echo.example/room?x=1', ['colyseus', 'v2']);
            console.log(`connecting ${{socket.readyState}} ${{socket.url}} ${{socket.binaryType}} ${{socket.OPEN}}`);
            try {{
                socket.send('too soon');
            }} catch (error) {{
                console.log(`send before open: ${{error.name}}`);
            }}
            socket.binaryType = 'arraybuffer';
            const order = [];
            socket.onopen = () => order.push('onopen');
            socket.addEventListener('open', () => order.push('listener'));
            await until(socket, 'open');
            console.log(`open ${{socket.readyState}} ${{socket.protocol}} ${{order.join(',')}}`);

            const messages = [];
            socket.onmessage = (event) =>
                messages.push(typeof event.data === 'string' ? event.data : Array.from(new Uint8Array(event.data)).join(','));
            socket.send('hello');
            const text = await until(socket, 'message');
            console.log(`text ${{text.data}} ${{text.type}} ${{text.target === socket}}`);
            socket.send(new Uint8Array([1, 2, 3]));
            const bytes = await until(socket, 'message');
            console.log(`binary ${{bytes.data instanceof ArrayBuffer}} ${{Array.from(new Uint8Array(bytes.data)).join(',')}}`);
            socket.send(new Uint8Array([4, 5, 6]).buffer);
            await until(socket, 'message');
            socket.send(new Uint16Array([0x0807, 0x0a09]).subarray(1));
            await until(socket, 'message');
            console.log(`messages ${{messages.join(' | ')}}`);

            messages.length = 0;
            socket.send('burst');
            while (messages.length < 6) {{
                await until(socket, 'message');
            }}
            console.log(`burst ${{messages.join(' | ')}}`);

            messages.length = 0;
            socket.onmessage = null;
            socket.send('quiet');
            await until(socket, 'message');
            console.log(`after onmessage = null ${{messages.length}}`);

            try {{
                socket.close(1001);
            }} catch (error) {{
                console.log(`close 1001: ${{error.name}}`);
            }}
            socket.close(4001, 'done here');
            console.log(`closing ${{socket.readyState}}`);
            const closed = await until(socket, 'close');
            console.log(`client close ${{closed.code}} ${{closed.reason}} ${{closed.wasClean}} ${{socket.readyState}}`);
            try {{
                socket.send('too late');
            }} catch (error) {{
                console.log(`send after close: ${{error.name}}`);
            }}

            const other = new WebSocket('wss://echo.example/');
            await until(other, 'open');
            console.log(`no protocol [${{other.protocol}}]`);
            other.send('close me');
            const ended = await until(other, 'close');
            console.log(`server close ${{ended.code}} ${{ended.reason}} ${{ended.wasClean}} ${{other.readyState}}`);

            const failing = new WebSocket('wss://echo.example/');
            await until(failing, 'open');
            const failed = [];
            failing.onerror = (event) => failed.push(`error ${{event.message}}`);
            failing.onclose = (event) => failed.push(`close ${{event.code}} ${{event.wasClean}}`);
            failing.send('fail');
            await until(failing, 'close');
            console.log(`failure after open: ${{failed.join(', ')}}`);

            const down = new WebSocket('wss://down.example/');
            const seen = [];
            down.onerror = (event) => seen.push(`error ${{event.message}}`);
            down.onopen = () => seen.push('open');
            await until(down, 'close').then((event) => seen.push(`close ${{event.code}} ${{event.wasClean}}`));
            console.log(`open that fails: ${{seen.join(', ')}} ${{down.readyState}}`);

            const denied = new WebSocket('wss://denied.example/');
            const refusal = await until(denied, 'error');
            console.log(`refused: ${{refusal.message}}`);

            const early = new WebSocket('wss://echo.example/');
            const gone = [];
            early.onopen = () => gone.push('open');
            early.onerror = () => gone.push('error');
            early.close();
            console.log(`closed while connecting ${{early.readyState}}`);
            await until(early, 'close');
            console.log(`then ${{gone.join(',')}} ${{early.readyState}}`);

            for (const [url, protocols] of [
                ['ftp://echo.example/', undefined],
                ['wss://echo.example/#part', undefined],
                ['not a url', undefined],
                ['wss://echo.example/', ['a', 'A']],
                ['wss://echo.example/', ['bad protocol']],
            ]) {{
                try {{
                    new WebSocket(url, protocols);
                    console.log(`${{url}} accepted`);
                }} catch (error) {{
                    console.log(`${{url}} ${{error.name}}`);
                }}
            }}
            const https = new WebSocket('https://echo.example/a');
            console.log(`https becomes ${{https.url}}`);
            https.close();
        }}
    "#
    );
    let asked = Rc::new(RefCell::new(Vec::new()));
    let logs = run_script(&script, engine(asked.clone()), Some(network), 80);
    assert_logged(
        &logs,
        &[
            "states 0 1 2 3",
            "connecting 0 wss://echo.example/room?x=1 blob 1",
            "send before open: InvalidStateError",
            "open 1 colyseus onopen,listener",
            "text echo hello message true",
            "binary true 3,2,1",
            "messages echo hello | 3,2,1 | 6,5,4 | 10,9",
            "burst burst 0 | burst 1 | burst 2 | burst 3 | burst 4 | 9,9",
            "after onmessage = null 0",
            "close 1001: InvalidAccessError",
            "closing 2",
            "client close 4001 done here true 3",
            "send after close: InvalidStateError",
            "no protocol []",
            "server close 4000 bye true 3",
            "failure after open: error connection reset, close 1006 false",
            "open that fails: error failed to connect to WebSocket: Connection refused, close 1006 false 3",
            "refused: User denied the WebSocket",
            "closed while connecting 2",
            "then error 3",
            "ftp://echo.example/ SyntaxError",
            "wss://echo.example/#part SyntaxError",
            "not a url SyntaxError",
            "wss://echo.example/ SyntaxError",
            "wss://echo.example/ SyntaxError",
            "https becomes wss://echo.example/a",
        ],
    );
    // every socket asked for the Websocket permission once, through the engine, in order
    let asked = asked.borrow();
    assert_eq!(
        asked
            .iter()
            .filter(|ask| ask.contains("denied.example"))
            .count(),
        1,
        "{asked:#?}"
    );
    assert!(
        asked
            .iter()
            .all(|ask| ask.starts_with(&format!("{:?} ", PermissionType::Websocket))),
        "{asked:#?}"
    );
    // the prompt names where the socket goes, not the whole URL
    assert_eq!(
        asked.first().map(String::as_str),
        Some("Websocket wss://echo.example:443")
    );
}

// The native client's own refusals, with no fake behind it: a `ws` URL outside preview before
// the permission is asked, and a loopback, private, link-local or CGNAT address after it, before
// anything is dialled. (Every address here is a literal, so nothing is looked up either. An
// IPv6 literal is not: deno's handshake, and this one, hand the resolver its brackets.)
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn the_network_refuses_what_a_scene_socket_may_not_reach() {
    let script = format!(
        r#"{UNTIL}
        async function run() {{
            for (const url of [
                'ws://echo.example/',
                'wss://127.0.0.1/',
                'ws://127.0.0.1:9/',
                'wss://10.0.0.1/',
                'wss://192.168.1.1/',
                'wss://169.254.169.254/latest/meta-data/',
                'wss://100.64.0.1/',
            ]) {{
                const socket = new WebSocket(url);
                const [error, closed] = await Promise.all([until(socket, 'error'), until(socket, 'close')]);
                console.log(`${{url}} ${{error.message}} ${{closed.code}}`);
            }}
        }}
    "#
    );
    let asked = Rc::new(RefCell::new(Vec::new()));
    let logs = run_script(&script, engine(asked.clone()), None, 60);
    let scheme = "WebSocket URL scheme must be `wss`";
    let refused = "request to a non-public address is not allowed";
    assert_logged(
        &logs,
        &[
            &format!("ws://echo.example/ {scheme} 1006"),
            &format!("wss://127.0.0.1/ {refused} 1006"),
            &format!("ws://127.0.0.1:9/ {scheme} 1006"),
            &format!("wss://10.0.0.1/ {refused} 1006"),
            &format!("wss://192.168.1.1/ {refused} 1006"),
            &format!("wss://169.254.169.254/latest/meta-data/ {refused} 1006"),
            &format!("wss://100.64.0.1/ {refused} 1006"),
        ],
    );
    // the scheme is refused before the permission is asked, the addresses after it
    let asked = asked.borrow();
    assert!(
        !asked.iter().any(|ask| ask.contains("echo.example")),
        "{asked:#?}"
    );
    assert_eq!(asked.len(), 5, "{asked:#?}");
}
