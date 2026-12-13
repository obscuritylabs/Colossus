---
title: Built-in policy
description: Verify action decisions and result release, and migrate configurations that used an external policy service.
audience: operator
type: how-to
---

# Built-in policy

Colossus evaluates actions locally. Run these commands in the workspace you want
to check, using the same configuration as the agent.

```bash
colossus --config .colossus/config.yaml policy doctor
colossus --config .colossus/config.yaml config effective
```

`policy doctor` reports `"kind": "built_in"`, `"ready": true`, and the policy
revision. Its `"default": "deny"` describes the general policy fallback.
Use `config effective` to see what the selected access profile and exact
overrides allow, deny, or send for approval. Check the sandbox grants separately.

## Migrate an older configuration

Colossus rejects `policy.kind: opa` at configuration load. It cannot translate
external rules into local permissions. Before switching to built-in policy,
review each action and resource the deployment needs.

1. Choose an [access profile and exact action overrides](../reference/configuration/access.md).
   For a narrow set of permissions, start with `pinned`. Omitting `access` selects
   `allow_all`.
2. Review the [sandbox boundary and grants](sandbox.md). Omitting `sandbox`
   selects acknowledged full access. Remove destinations used only by the
   retired policy service. If the local controls cannot enforce a required
   restriction, keep the deployment stopped.
3. Replace the entire old `policy` block, including the remote endpoint and
   certificate settings. This example requests a release decision for every
   effect.

    ```yaml
    policy:
      kind: built_in
      require_post_effect: true
    ```

4. Run the checks above on the staged configuration. Compare the resolved
   actions and resource grants with the intended restrictions before rollout.
   [Policy and audit configuration](../reference/configuration/policy-audit.md)
   lists the accepted fields and defaults.

## Verify enforcement

In a disposable workspace, try a permitted read, an action that needs approval,
and a denied action. Use `--approval-mode ask` for the approval check. Confirm
the denied action did not execute, then inspect the decisions and verify the
journal.

```bash
colossus --config .colossus/config.yaml audit show --limit 50
colossus --config .colossus/config.yaml audit verify
```

If a result is withheld, check the release decision and output limit. Approving
execution does not guarantee that the result may be released. See
[Access and approvals](access-and-approvals.md) for the full decision flow.
