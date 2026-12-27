# Proof Planning for a Pinned Review

Use the read-only `plan_proofs` operation through the same `hypertrial api` command as `get_guarantees`. Send the current revision and network in the proposed policy so a stale estimate cannot silently follow a claim into a new review. Supply cost estimates in US dollars with six decimal places. A missing estimate stays unknown.

```json
{
  "format": "hypertrial-review/1",
  "operation": "plan_proofs",
  "proof_policy": {
    "revision": "<commit>",
    "network": "<network digest>",
    "threshold_usd": "0.500000",
    "budget_usd": "0.000000",
    "estimates": [
      {"claim": "capacity", "high_risk": true, "expected_usd": "0.000000"}
    ]
  }
}
```

- Every claim gets a disposition. A review hold, insufficient subject evidence or an unknown price prevents selection. Reject duplicate and unknown claim IDs, unexpected parameters and stale scope
- Prioritize high risk, then lowest estimated cost, then claim ID. An ordinary claim must cost strictly less than the proposed threshold. High risk can bypass this threshold. Neither can exceed the remaining total
- Selection is a hypothetical queue. Before any run, independently verify the price and cap, owner authorization, current evidence, counterexample search, accepted statement and model, witness, control and proof hygiene. Planning never runs a proof, grants approval, reserves money or calls a provider
- Verify exact arithmetic, zero budget, incomplete evidence, duplicate inputs, order independence, stale proposals and unchanged review journals with synthetic histories
