# Security policy

## Reporting a vulnerability

Please report security problems privately through
[GitHub security advisories](https://github.com/shebogholo/relate-rs/security/advisories/new).
Do not open a public issue.

Include the affected crate and version, what an attacker can do, and steps or
bytes that reproduce it. You will get an answer within 7 days.

We fix confirmed issues as fast as their severity requires and publish an
advisory once a fixed release is out. We ask reporters to wait 90 days, or
until a fix is released if sooner, before disclosing publicly.

## Supported versions

Only the latest minor release receives security fixes while the project is at
0.x.

## Scope

In scope: anything that lets a malicious or compromised server, or a network
attacker, crash the client, read memory it should not, bypass TLS
verification, downgrade authentication, or cause silent data corruption.
