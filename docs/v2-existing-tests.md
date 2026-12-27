# Existing Python Unittest Cases

Run a reviewed list of explicit unittest case IDs against a pinned snapshot and pinned local runner image. The fixed harness loads and runs each case inside the isolated runner. Cases must resolve uniquely and run exactly once. The list is bounded to 128 distinct dotted IDs. A passed case and a failing assertion are recorded separately.

An import or test error, skip, expected failure, unexpected success, unresolved ID, timeout, output truncation, changed source, unknown runner or malformed output leaves the observation incomplete. No result establishes corroboration, approval or enforcement. These existing tests do not supply the deliberate failing control and witness required for a Hypertrial check. The target and tests share the interpreter with the harness, so evidence requires a cooperative target. A runner configuration digest does not attest the VM or host executable bytes.

Run the isolated synthetic trial only with the existing pinned Python image and runner VM. It exercises one successful test, one failing assertion, a skip and import errors. No provider or model call is involved.

```sh
HYPERTRIAL_ADAPTERS_TEST_IMAGE=sha256:ca0acbce7a9875a9754242b734e8c8dfba114a9e7791669cf32eb2108ca7aff3 cargo test --offline --locked --manifest-path engine/Cargo.toml -p hypertrial-adapters --test existing_tests synthetic_unittest_cases_run_only_in_the_vm -- --ignored --test-threads=1
```

The class and test method must be defined in the pinned snapshot. Generator tests, ordinary async tests and non-None test returns leave the observation incomplete. Async tests using `IsolatedAsyncioTestCase` are supported.
