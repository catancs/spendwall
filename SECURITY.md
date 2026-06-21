# Security Policy

Spendwall is a spending firewall: it sits in the path of agent traffic, handles
upstream provider **API keys**, and authenticates a local **Unix-domain-socket
(UDS) control channel** with a bearer token. We take reports against that trust
boundary seriously.

## Supported versions

Spendwall is pre-1.0. Only the **latest release** (and `main`) receives security
fixes. Older `0.x` versions are not patched — please upgrade.

| Version        | Supported |
| -------------- | --------- |
| latest `0.x`   | ✅        |
| older `0.x`    | ❌        |

## Reporting a vulnerability

**Please do not open a public issue for security reports.**

Report privately via GitHub's
[**Report a vulnerability**](https://github.com/catancs/spendwall/security/advisories/new)
(Security → Advisories), or email the maintainer via GitHub private vulnerability reporting with `SECURITY` in the
subject.

Please include:

- a description of the issue and its impact,
- steps to reproduce (a minimal proof-of-concept helps),
- affected version / commit.

We aim to acknowledge within **5 business days** and to agree a disclosure
timeline with you. Given the project's size we cannot promise a bounty, but
we will credit reporters who wish to be named.

## Scope hints

Areas where a report is especially valuable:

- the UDS bearer-token auth boundary and `auth.toml` handling (mode-0600,
  token generation),
- panel authentication / session handling (the setup-wizard → login transition),
- handling and storage of upstream provider API keys and virtual keys,
- the proxy and multi-provider gateway request paths.
