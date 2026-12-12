// A second instance of the production SSR handler. This test origin serves
// synthetic collectors behind the real workers. Nothing is sent outside loopback.
import { createServer } from 'node:http';
import { reqHandler } from '../../dist/storefront-angular/server/server.mjs';

const requests = [];
createServer((req, res) => {
  if (req.url === '/observed') {
    res.setHeader('content-type', 'application/json');
    res.end(JSON.stringify(requests));
  } else if (req.url?.startsWith('/trackers/')) {
    requests.push(req.url);
    res.setHeader('cache-control', 'no-store');
    if (req.url.endsWith('/worker.js')) {
      reqHandler(req, res, () => res.writeHead(404).end());
    } else {
      res.setHeader('Set-Cookie', 'unexpected_id=123; Path=/; SameSite=Lax');
      res.writeHead(204).end();
    }
  } else {
    reqHandler(req, res, () => res.writeHead(404).end());
  }
}).listen(4301, '127.0.0.1');
