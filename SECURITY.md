# Security

## Report a vulnerability

Please do not open a public issue. Use
[Report a vulnerability](https://github.com/jmishra01/lang-api/security/advisories/new) on GitHub, which only the
maintainers can read. Say which crate and version it is, what an attacker could do, and how to reproduce it. Leave real
API keys out.

## Supported versions

Fixes go into the latest release. Before 1.0, older minor versions do not get them.

## Running the gateway safely

The gateway speaks plain HTTP: put TLS in front of it, and give each caller a key, before others can reach it. See the
[gateway reference](crates/lang-api-gateway/README.md) for what keys, budgets and redaction do and do not cover.
