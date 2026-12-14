// The echo server `web-check` opens its sockets to, on loopback port 8771.
//   /echo  sends back what it gets; a text `hello` is followed by ten more texts at once
//   /bye   says `bye` and closes with 4001
//   else   refuses the upgrade
import { createRequire } from 'node:module';
const require = createRequire(new URL('../../source/react-web/package.json', import.meta.url));
const { WebSocketServer } = require('ws');

const server = new WebSocketServer({
  host: '127.0.0.1',
  port: 8771,
  verifyClient: ({ req }) => req.url === '/echo' || req.url === '/bye',
});
server.on('connection', (socket, request) => {
  console.log('connected', request.url);
  if (request.url === '/bye') {
    socket.send('bye');
    socket.close(4001, 'server says bye');
    return;
  }
  socket.on('message', (data, isBinary) => {
    socket.send(data, { binary: isBinary });
    if (!isBinary && data.toString() === 'hello') {
      for (let index = 0; index < 10; index++) socket.send(`burst ${index}`);
    }
  });
  socket.on('close', (code, reason) => console.log('closed', request.url, code, reason.toString()));
});
console.log('listening on 8771');
