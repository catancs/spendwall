# Deploying Spendwall on Kubernetes (Helm)

Single-replica deployment: a StatefulSet runs one daemon backed by a
ReadWriteOnce PVC. SQLite (WAL) is a single-writer store — **do not scale beyond
one replica.** Horizontal scale would require a different storage backend and is
out of scope.

## Prerequisites

- A cluster with an Ingress controller (e.g. ingress-nginx) if you want external
  access; optional cert-manager for automatic TLS.
- `helm` 3.x or 4.x and `kubectl`.

## Install

```bash
helm install sw deploy/helm/spendwall --namespace spendwall --create-namespace
```

By default the chart pulls its image from GHCR (`ghcr.io/catancs/spendwall`),
tagged to the chart's AppVersion. To point at a different registry or tag, add
the optional override:

```bash
helm install sw deploy/helm/spendwall --namespace spendwall --create-namespace \
  --set image.repository=YOUR_REGISTRY/spendwall --set image.tag=YOUR_TAG
```

By default the chart generates its own session secret and bootstrap token (see
Secrets) and does not enable Ingress. No bootstrap step is required: on first
start the daemon self-initializes its data dir, writing `auth.toml` with a bearer
token on a fresh PVC (idempotent — a no-op if it already exists).

## The #1 footgun: `trustedProxies`

The panel's access guard returns **403 for every request** that does not arrive
through a trusted reverse proxy. Behind an in-cluster Ingress, the panel sees the
ingress controller's pod IP as the peer — so `trustedProxies` MUST include it.

The default is the RFC1918 private ranges (`10.0.0.0/8`, `172.16.0.0/12`,
`192.168.0.0/16`): this works behind any in-cluster ingress and trusts no public
IP. For defense-in-depth, tighten it to your ingress controller's pod CIDR:

```bash
helm upgrade sw deploy/helm/spendwall -n spendwall \
  --set 'trustedProxies={10.244.0.0/16}'
```

The proxy listener has no access guard; it is reachable once bound and forwards
the client-supplied provider credential upstream. Protect it with your Ingress
and/or a NetworkPolicy as appropriate.

## Ingress (panel + proxy are separate hosts)

The panel serves `/` and `/api/...`; the proxy serves `/v1/messages` etc. They
are exposed as **two hosts** so their paths don't collide:

```bash
helm upgrade sw deploy/helm/spendwall -n spendwall \
  --set ingress.enabled=true --set ingress.className=nginx \
  --set ingress.panel.host=spendwall.example.com \
  --set ingress.panel.tls.enabled=true --set ingress.panel.tls.secretName=spendwall-tls \
  --set ingress.proxy.host=spendwall-proxy.example.com \
  --set ingress.proxy.tls.enabled=true --set ingress.proxy.tls.secretName=spendwall-proxy-tls
```

## Secrets

By default the chart creates a Secret holding a `session-secret` (exactly 64 hex
characters — the daemon `hex::decode`s it) and a `bootstrap-token`. The session
secret is generated with Helm's `lookup`-then-generate pattern, so `helm upgrade`
**preserves** it (rotating it would invalidate all sessions).

> Caveat: `helm template` / `--dry-run` without cluster access cannot `lookup`,
> so it regenerates the secret in rendered output. Live installs/upgrades use the
> real cluster value.

To manage the secret yourself (GitOps / external-secrets), create a Secret with
keys `session-secret` (64 hex chars) and optionally `bootstrap-token`, then:

```bash
helm install sw deploy/helm/spendwall -n spendwall --set secret.existingSecret=my-secret
```

## First admin

Cleanest in-cluster path — create the first admin over the in-pod UDS (no
bootstrap token or CSRF needed):

```bash
kubectl -n spendwall exec -it sw-spendwall-0 -- spendwall user --dir /data add admin
```

Or use the setup wizard with the generated bootstrap token:

```bash
kubectl -n spendwall get secret sw-spendwall -o jsonpath='{.data.bootstrap-token}' | base64 -d
```

## Pointing an SDK at the proxy

Set the SDK base URL to the proxy host (e.g. `https://spendwall-proxy.example.com`)
and authenticate as usual; spend is attributed and governed by the daemon.

## Persistence, backup, upgrades

- All state lives on the `data` PVC at `/data` (SQLite DB, `auth.toml`,
  `config.toml`, the socket). Back up that PVC to back up the deployment
  (e.g. a `VolumeSnapshot`, or `kubectl exec ... -- tar` of `/data`).
- Upgrades roll the single pod: the old pod terminates before the new one starts
  (never two writers). Expect a brief downtime window — this is intentional.
- `helm uninstall` leaves the PVC by default (StatefulSet PVCs are retained);
  delete it explicitly to discard data: `kubectl -n spendwall delete pvc data-sw-spendwall-0`.

## Local verification

`scripts/smoke-kind.sh` builds the image, spins up a kind cluster, installs the
chart, runs `helm test`, probes the proxy, and creates a first admin — an
end-to-end check on a real cluster.
