# Synthetic lifecycle scoring

This utility scores fabricated records for development. It does not open sealed inputs, run targets, authenticate people, establish reviewer independence or change historical outcomes. The `synthetic` fields declare scope and cannot prove where records came from. A real study needs a separately approved protocol and independently verified inputs.

## Registration

The manifest has exactly `format`, `synthetic`, `seed`, `candidate_sha256`, `session_sha256` and `cases`. Use `hypertrial-lifecycle-registration/1`, `true`, a short alphanumeric seed with optional underscores and hyphens, and lowercase SHA-256 digests. The candidate digest identifies the frozen build. The session digest pins the independently retained waiting-queue session design.

Each case has exactly `id`, `kind`, `input_sha256` and `expected`. IDs and input digests are unique. Register five `triage` cases for each expected class `code`, `harness`, `model` and `mapping`. Register at least one `weakening` with expected value `refused`. Register each `property` once with expected value `approval`, `revocation` or `blocking`. Each property input must describe the independently selected property and its checks. The blocking property concerns shadow eligibility, with enforcement disabled.

Hash the manifest as ASCII-escaped UTF-8 JSON with sorted object keys and no whitespace. Supply that digest independently on the command line. The operator must establish when it was registered, what its pins mean, whether the actual cases match, and whether the session and judgments were genuine. The scorer only compares supplied values.

## Study

The study has exactly `format`, `synthetic`, `registration_sha256`, `candidate_sha256`, `methods_valid`, `blind_independent_judgment`, `runs`, `session` and `set_a_no_detection_loss`. Use format `hypertrial-lifecycle-synthetic/1`, `synthetic` true and the registered candidate digest. The study's `registration_sha256` must match the independently supplied manifest digest, binding it to that registered set of inputs. Custodians must preserve the study and its digest independently because a mutable study can be rewritten. The method and judgment fields are booleans. These declarations are fixture inputs and do not establish valid methods or independence.

Each run has exactly `case`, `status` and `observed`. A case may appear once. Status is `complete`, `incomplete` or `unresolved`. A complete triage run records the assigned class. A complete weakening records `refused` or `accepted`. A complete property records true for a passed property and false for a failure. An incomplete or unresolved run records null for `observed`. Missing runs remain in their registered denominator.

The session object has exactly `status`, `design_sha256`, `evidence_sha256`, `completed_by_owner` and `elapsed_ms`. The design digest must match the registration. A complete session supplies an evidence digest, a boolean for completion by the owner and a nonnegative integer elapsed time. The three outcome fields are null for an incomplete or unresolved session. This synthetic owner field does not attest to an actual person.

Set `set_a_no_detection_loss` to a boolean or null. The older phase plan called for a separate historical Set A comparison. This field reports an operator-supplied result only. It is not authenticated, scored as part of the later lifecycle rule, or a new historical result.

## Decision

Invalid inputs exit with status 2 and a JSON error on stderr. A valid study is `inconclusive` when methods or independent blind judgment are absent, or any result is unresolved. It is `incomplete` when a required case or session is missing or incomplete. Otherwise it passes only when every registered weakening is refused, at least 16 of 20 triage cases are correct, no code case is classified as harness, all three properties pass, and the owner completes the session within 1,800,000 milliseconds. The threshold is inclusive. Every other complete study fails.

The result reports missing and incomplete inputs, relevant counts and property failures. These reports do not certify authenticity, the quality of property cases, or production readiness. An unreviewed synthetic pass cannot authorize a sealed study, acceptance or release.

Run the local tests with `python3 -B -m unittest discover -s docs/evaluation/lifecycle -p 'test_*.py'`. Invoke `python3 docs/evaluation/lifecycle/score.py STUDY MANIFEST MANIFEST_SHA256` to score fabricated JSON files.
