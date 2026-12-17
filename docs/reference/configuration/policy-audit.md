---
title: Policy and audit configuration
description: Configure built-in policy, post-effect release checks, and external audit exporters.
audience: operator
type: reference
---

# Policy and audit configuration

`policy` controls effect decisions. `audit` optionally exports already-redacted durable
evidence. For deployment procedures, see [Built-in policy](../../admin/policy.md) and
[Audit, telemetry, and recovery](../../admin/audit-telemetry-recovery.md).

## Built-in policy

Omitting `policy` uses these defaults.

```yaml
policy:
  kind: built_in
  require_post_effect: false
```

An explicit `policy` block requires `kind: built_in`. Colossus rejects unknown
kinds and fields. See [Migrate an older configuration](../../admin/policy.md#migrate-an-older-configuration)
if you previously used a remote policy service.

Set `require_post_effect: true` to require a release decision for every effect.
The default `false` keeps mandatory release checks for sensitive results.

For `network.http`, including `web.fetch`, `docs.fetch`, and CLI `network get`,
the built-in policy always requires a post-effect check.
The response body is released only after a separate post-effect allow decision.
The runtime withholds the body if it exceeds the release decision's output limit
or that decision requires redaction.

## Audit exporters

`audit.exporter.kind` is `disabled` by default. A directory exporter uses:

```yaml
audit:
  exporter:
    kind: directory
    path: /var/lib/colossus/audit-export
```

A write-once HTTP exporter uses:

```yaml
audit:
  exporter:
    kind: worm_http
    endpoint: https://evidence.example/colossus/
    credentialReference: env:COLOSSUS_AUDIT_TOKEN
```

A WORM endpoint is credential-free, HTTPS, and ends with `/`. Under an isolating
boundary its exact origin must appear in `sandbox.networkDestinations`; acknowledged
full access supplies destination authority but does not relax this retention-evidence
transport invariant to plaintext HTTP. A credential reference still requires its
configured credential mechanism; full access never invents a secret.

Return to the [configuration overview](../configuration.md).
