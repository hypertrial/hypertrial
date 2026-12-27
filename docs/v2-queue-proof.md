# Fixed Queue Proof Trial

`hypertrial queue-proof describe` returns the exact fixture model and challenge, their digests, the fixed proof script and its digest, and digests of the embedded parser, audit and exporter. It makes no runner call.

`hypertrial queue-proof check --model DIGEST --challenge DIGEST --proof DIGEST --image sha256:ID --capacity N --sizes N[,N...]` checks the displayed fixture using an existing local isolated runner. The caller must copy all three digests from the displayed description and provide a local image ID and a bounded trace. Only the embedded proof script is accepted. Incorrect pins, unknown options, unsupported input, incomplete runner results or an unavailable image return an incomplete result. No request can provide Lean code, a policy or a filesystem path.

The observation includes the common checker receipt and native evidence. It establishes the capacity property of the fixture model under its recorded assumptions. It does not establish model acceptance, correspondence to an implementation, an owner decision, permission to block or permission to publish. It never sends a model request or reserves spending. The image ID and runner configuration do not attest the host executable or VM.

Test the description against embedded file hashes and the challenge; exercise correct and incorrect pins, tags, malformed traces and unknown arguments without a runner. A separate synthetic isolated VM test must exercise an actual completed proof and an invalid trace before relying on this surface.
