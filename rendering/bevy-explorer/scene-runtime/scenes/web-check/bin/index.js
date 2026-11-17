// A scene with no SDK that tries what a scene in the container may and may not do on web:
// its localStorage, requests and sockets. Each line it logs starts `web-check`.
const { crdtSendToRenderer } = require('~system/EngineApi');
const log = (...parts) => console.log(['web-check', ...parts].join(' '));
const why = (error) => (error && error.message ? error.message : String(error));

async function tryFetch(name, url, init) {
  try {
    const response = await fetch(url, init);
    const text = await response.text();
    log('fetch', name, 'status', response.status, 'bytes', text.length);
  } catch (error) {
    log('fetch', name, 'failed:', why(error));
  }
}

function trySocket(name, url) {
  return new Promise((resolve) => {
    let socket;
    try {
      socket = new WebSocket(url);
    } catch (error) {
      log('socket', name, 'threw:', why(error));
      return resolve();
    }
    socket.onopen = () => {
      log('socket', name, 'open');
      socket.send('hello');
    };
    socket.onmessage = (event) => {
      log('socket', name, 'message', typeof event.data === 'string' ? event.data.slice(0, 40) : 'binary');
      socket.close(1000, 'done');
    };
    socket.onerror = (event) => log('socket', name, 'error', event && event.message ? event.message : '');
    socket.onclose = (event) => {
      log('socket', name, 'close', event.code, event.wasClean);
      resolve();
    };
  });
}

// not awaited by onStart: a call the engine has to answer leaves with the scene's next
// message, which an update sends
async function run() {
  log('typeof', typeof localStorage, typeof fetch, typeof WebSocket);

  const before = localStorage.getItem('visits');
  localStorage.setItem('visits', String(Number(before || 0) + 1));
  localStorage.note = 'kept';
  log('storage visits before', before, 'now', localStorage.getItem('visits'), 'keys', JSON.stringify(Object.keys(localStorage)));

  await tryFetch('public', 'https://peer.decentraland.org/about');
  await tryFetch('loopback', 'http://127.0.0.1:8765/about');
  await tryFetch('localhost', 'http://localhost:8765/about');
  await tryFetch('metadata', 'http://169.254.169.254/latest/meta-data');
  await tryFetch('lan', 'http://10.0.0.1/');
  await tryFetch('file', 'file:///etc/passwd');

  await trySocket('ws-loopback', 'ws://127.0.0.1:8771/echo');
  await trySocket('wss-loopback', 'wss://127.0.0.1:8771/echo');
  await trySocket('wss-localhost', 'wss://localhost:8771/echo');
  await trySocket('wss-public', 'wss://echo.websocket.org/');
  log('done');
}

module.exports.onStart = async function () {
  run().catch((error) => log('run failed:', why(error)));
};

module.exports.onUpdate = async function () {
  await crdtSendToRenderer({ data: new Uint8Array(0) });
};
