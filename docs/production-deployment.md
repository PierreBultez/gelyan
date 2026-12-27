# Production deployment guide

For anyone who puts Gelyan online: the repository owner, a merchant or a developer who installs it for one.

> **Status: started, not complete.** The reverse proxy section is written and was run against a real nginx.
> The other steps point to the existing documents. P1.6 completes this guide before v1.0
> ([roadmap](05-roadmap-and-sprints.md)).

For a local installation, use [Development setup](development-setup.md): nothing here is needed over plain `http://`.

## 1. Checklist

Follow it in order. Each line names the place that explains it.

- [ ] PostgreSQL roles created with strong passwords: [Production Cluster](development-setup.md#production-cluster-least-privilege).
- [ ] Settings copied from [`.env.example`](../.env.example), `GELYAN_DEMO_MODE=false`, own `GELYAN_MASTER_KEY` kept in a secret storage.
- [ ] Merchant information, terms, mediator, e-mails and withdrawal ready: [Consumer operations](consumer-operations.md).
- [ ] **Reverse proxy and its three matching settings: [section 2](#2-reverse-proxy-and-https).**
- [ ] **Checks of [section 3](#3-check-the-shop-once-online) done on the public address.**
- [ ] Backup and restore rehearsed: [restore steps](development-setup.md#restore-privacy-erasure-after-a-backup). The complete runbook is part of P1.6.

## 2. Reverse proxy and HTTPS

**This concerns every installation where a proxy (nginx, Caddy, a load balancer) handles HTTPS.** Forgetting it stops nothing and logs no error: the shop only becomes slower and its pages move while they load.

### Why

The browser speaks HTTPS to the proxy, and the proxy speaks plain HTTP to the storefront server:

```text
Browser ── https://shop.example.com ──▶ proxy ── http://127.0.0.1:4200 ──▶ storefront (Node)
                                          └──── http://127.0.0.1:8080 ──▶ gelyan-server (API, Admin, media)
```

The storefront server writes the API answers into the page, each under its full address, so that the browser does not ask for them again. If it does not know that the visitor came through HTTPS, it writes `http://…` while the browser looks for `https://…`. The browser finds nothing, asks for everything again and redraws the page.

### Storefront server settings

```dotenv
GELYAN_API_INTERNAL_URL=http://127.0.0.1:8080
GELYAN_PUBLIC_ORIGIN=https://shop.example.com
NG_ALLOWED_HOSTS=shop.example.com
GELYAN_SSR_TRUST_FORWARDED_FOR=true
```

Set `GELYAN_SSR_TRUST_FORWARDED_FOR=true` **only** if visitors cannot reach the Node server directly. It then believes `X-Forwarded-Proto` and `X-Forwarded-For`, which anyone can forge. Keep it on `127.0.0.1` (the default `HOST`) or behind a firewall.

On `gelyan-server`, `GELYAN_TRUSTED_PROXIES` must list the addresses of the proxy and of the Node server. The default covers a single machine (`127.0.0.1/32,::1/128`).

### Proxy headers

| Header | Value | If it is missing |
| --- | --- | --- |
| `Host` | The public domain, unchanged | Answers are stored under the wrong address, or the host is refused |
| `X-Forwarded-Proto` | `https`, **overwriting** what the visitor sent | Every page loads its data twice and moves |
| `X-Forwarded-For` | The visitor's address, **overwriting** what the visitor sent | All visitors share one rate limit and can be blocked together |

### nginx example

<!-- nginx-example:start -->
```nginx
server {
    listen 80;
    server_name shop.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl;
    server_name shop.example.com;
    ssl_certificate     /etc/letsencrypt/live/shop.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/shop.example.com/privkey.pem;

    # Applies to every location below: a location with its own proxy_set_header would lose them all.
    proxy_http_version 1.1;
    proxy_set_header Host              $http_host;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header X-Forwarded-For   $remote_addr;

    # Storefront pages
    location / {
        proxy_pass http://127.0.0.1:4200;
    }

    # API, Admin and product images
    location ~ ^/(api|admin|media)(/|$) {
        client_max_body_size 2200m;   # catalogue import (2 GB ZIP); the API applies its own limits
        proxy_pass http://127.0.0.1:8080;
    }

    # Storefront server stopped: same maintenance page as the shop
    error_page 502 503 504 /503.html;
    location = /503.html {
        internal;
        root /opt/gelyan/dist/storefront-angular/browser;
    }
}
```
<!-- nginx-example:end -->

The storefront server compresses its pages, scripts and styles itself, and nginx passes them on: do not add `gzip` for them.

**Public demo shop.** The `503.html` read by `error_page` belongs to a real shop: it has no demo banner. Remove the `error_page` line and its `location` on a demo. While the storefront server runs, it answers with its own maintenance page, banner included. If it is stopped, nginx shows its plain error page, which cannot be mistaken for a shop.

`X-Forwarded-For $remote_addr` is right when nginx faces the Internet. Behind a CDN or another load balancer, `$remote_addr` is the address of that service: configure nginx's `real_ip` module with its published addresses first.

The storefront log then repeats `Received "x-forwarded-for" header but "trustProxyHeaders" was not set up to allow it`. This is expected: Angular ignores that header, and Gelyan reads it itself.

The example does not cache HTML. If you add a proxy or CDN cache, a settings change can stay hidden for up to 15 minutes: purge the cache after an urgent change ([architecture](03-technical-architecture.md)).

## 3. Check the shop once online

1. Open the home page over HTTPS with the browser's developer tools on the **Network** tab, then reload.

   ✅ No request to `/api/store/v1/home` nor `/api/store/v1/bootstrap`. If they appear, one of the settings of section 2 is missing.

2. Same check without a browser, with your own domain:

   ```bash
   curl -s https://shop.example.com/ | grep -oE '"u":"[^"]*"' | sed 's/\\u002F/\//g' | sort -u
   ```

   ✅ Two addresses (`bootstrap` and `home`), both starting with `https://shop.example.com`. `http://` means that `X-Forwarded-Proto` or `GELYAN_SSR_TRUST_FORWARDED_FOR` is missing. `127.0.0.1` means that `Host` is not kept.

3. From another machine, try to reach ports `4200` and `8080` of the server.

   ✅ Both refuse the connection.
