# Deploying Spendwall with Docker Compose

> For a Kubernetes deployment, see [kubernetes.md](kubernetes.md).

Single-host deployment: Caddy terminates TLS and forwards to the daemon, which
stays plain HTTP on the internal Docker network.

## Quick start

```bash
export SESSION_SECRET=$(openssl rand -hex 32)   # stable across restarts
docker compose up -d --build
```

The compose image is `ghcr.io/catancs/spendwall:0.0.9`. Compose still BUILDS
locally by default (`build: .`), so that registry ref is the identity it would
pull if you drop `build:` from the service or run `docker compose pull`.

## Verifying the image + chart locally

`bash scripts/verify-image-chart.sh` is the local registry-readiness harness:
it confirms the chart `appVersion` tracks the workspace version, lints and
renders the Helm chart (asserting the StatefulSet pins
`ghcr.io/catancs/spendwall:0.0.9` by default and that operator overrides still
flow through), checks `docker compose config` pins the same ref, and builds the
image under that name. The build compiles the Rust daemon and takes several
minutes; set `SKIP_DOCKER_BUILD=1` to skip just the build and run the fast
checks (1-5) only.

Caddy serves HTTPS on `:443` with a self-signed internal CA (browser warning is
expected for IP/localhost access). For a public domain, edit `Caddyfile`:
replace `:443 { tls internal ... }` with `your.domain { reverse_proxy
spendwall:4747 }` and Caddy will provision a Let's Encrypt certificate.

## First admin (the bootstrap token)

Because the panel is now network-reachable, the first-admin setup wizard is
gated by a one-time bootstrap token. The daemon prints it on first boot:

```bash
docker compose logs spendwall | grep bootstrap
# first-admin bootstrap token (use as X-Bootstrap-Token on /api/auth/setup): swb_xxxxxxxx
```

Create the first admin via the wizard (it sends the token as the
`X-Bootstrap-Token` header) or directly with `curl`. Setup is a state-changing
`POST`, so it also needs a CSRF token from `/api/auth/check`. Use a cookie jar
so the two calls share a session:

```bash
# 1. Fetch a CSRF token.
csrf=$(curl -sk -c jar https://localhost/api/auth/check | jq -r .csrf_token)

# 2. POST setup with both the CSRF and bootstrap headers.
curl -k -b jar https://localhost/api/auth/setup \
  -H "X-CSRF-Token: $csrf" \
  -H "X-Bootstrap-Token: swb_xxxxxxxx" \
  -H "Content-Type: application/json" \
  -d '{"username":"admin","password":"a-strong-password"}'
```

The password must be at least 12 characters. The token is burned once the first
admin exists. Alternatively create the first user over the daemon's UDS (no
bootstrap or CSRF token needed — the socket is bearer-authenticated and the CLI
runs in-container against `/data`):

```bash
docker compose exec spendwall spendwall user --dir /data add admin
```

You can also inject a known token instead of reading the logs:
`SPENDWALL_BOOTSTRAP_TOKEN` in the `spendwall` service environment.

## Trust model

`SPENDWALL_TRUSTED_PROXIES` must contain the Docker bridge subnet
(`172.28.0.0/16`, pinned in `docker-compose.yml`). The daemon honors
`X-Forwarded-For`/`-Proto` only from peers inside that range; everything else
falls back to the raw peer IP (fail-closed). Direct non-loopback connections
that bypass Caddy are refused with 403.

## Persistence

All state lives in the `spendwall-data` volume mounted at `/data`: the SQLite
DB (`spendwall.db`), `auth.toml` (0600, bearer tokens + session secret),
`config.toml`, the UDS (`spendwall.sock`), and the bootstrap token
(`bootstrap.token`). Back up that volume to back up the deployment.
