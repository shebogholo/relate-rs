# Security policy

## Reporting a vulnerability

Please report security problems privately through
[GitHub security advisories](https://github.com/shebogholo/relate-rs/security/advisories/new).
Do not open a public issue.

Please include the affected crate and version, the impact, and steps or input
that reproduce the problem. We aim to respond within 7 days.

Once we confirm an issue, we will prioritize the fix according to its severity
and publish an advisory with the fixed release. Please wait 90 days, or until
the fix is released if that happens sooner, before disclosing it publicly.

## Supported versions

Only the latest minor release receives security fixes while the project is at
0.x.

## Scope

In scope: anything that lets a malicious or compromised server, or a network
attacker, crash the client, read memory it should not, bypass TLS
verification, downgrade authentication, or cause silent data corruption.
