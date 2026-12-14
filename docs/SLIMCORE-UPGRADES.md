# Comparing a new SlimCore release

`slimcore-baseline.json` pins the independently versioned AVD plug-in, host and engine. Keep originals and raw captures under the ignored `.inputs/` directory. Record package and file versions separately. Publish only curated observations, hashes and synthetic fixtures without machine or account data.

## Reproduce the static baseline

Use the same Zword build for both inputs. The initial baseline was verified with 0.2.2 (`026c080ccff0`). The profiles use export names and literal references, which can locate a function after its address moves.

```sh
mkdir -p .inputs/upgrades
python3 tools/slimcore_snapshot.py snapshot engine .inputs/baseline/SlimCoreVdi.dll \
  --store .inputs/upgrades/baseline-store > .inputs/upgrades/baseline.json
python3 tools/slimcore_snapshot.py snapshot engine .inputs/candidate/SlimCoreVdi.dll \
  --store .inputs/upgrades/candidate-store > .inputs/upgrades/candidate.json
python3 tools/slimcore_snapshot.py compare .inputs/upgrades/baseline.json \
  .inputs/upgrades/candidate.json
```

Repeat with the `avd-plugin` and `windows-host` profiles when those inputs change. The snapshots record file SHA-256, Zword version, evidence IDs, export locations, exact strings and related functions. Where a string has one resolved function, the scanner includes the JSON paths observed in its pseudocode. Treat absent or partial observations as a reason to inspect the original instructions and coverage. Addresses and pseudocode fingerprints can move without an ABI or protocol change.

## Review in this order

| Boundary | Original reference | Check |
| --- | --- | --- |
| DVC and COM | AVD plug-in `VirtualChannelGetInstance`, `CreateListener` caller at `0x180004120` | Listener name, callback lifetime, receive/write framing and close. |
| Control envelope | AVD plug-in dispatcher at `0x1800168e0`, `VMHello` parser at `0x180060500`, `ClientHello` serializer at `0x18005efc0` | Exact tag spelling, field types and omission conditions, correlation IDs, timeouts and transitions. |
| Heartbeat | AVD plug-in `Ping` parser path at `0x1800617f8`, dispatcher at `0x18001677c`, `Pong` serializer at `0x18005fcc0` | Signed timestamp echo, state transitions, shutdown behavior. |
| Host ABI | Host loader at `0x140002d8c`, engine exports in the pinned manifest | Required symbols, structure-size checks, output ownership, version and call boundary. |
| Engine message router | Engine dispatcher at `0x1809be8e8`, fast classifier at `0x1809bf104` | The engine accepts `app/pie` and has a batch path for `app/piebatch`. The classifier checks for `messageName`, `isIdRequest` and `syncId` at fixed positions in those message paths. Confirm the actual DVC envelope independently. |
| Platform services | Engine references to `IScreenCaptureService_1`, `IWindowContentProtectionProvider_1` and audio/video entry points | Resource lifecycle, capability gating and service compatibility. |

The addresses apply to the files in the pinned manifest. For a candidate, use the string or export of the relevant baseline probe and verify its new call sites in REA or Zword. Update an implementation and its evidence/test together. Preserve test cases for still-supported release families. Before claiming compatibility, verify real Teams DVC traffic and an optimized call on the applicable endpoint using sanitized results.

## Initial comparison

The workflow was exercised on Windows engine framework packages `2026.42.1.17` and `2026.47.1.11` on Linux. It reported `SlimCoreStartEx` moving from `0x180347010` to `0x18036d930`. All four scoped engine exports were found in both. An identical-input comparison reported no changes. This is evidence that the upgrade probe works on distinct builds. It leaves call interoperability to the runtime test.

## PIE audio dispatch

For the baseline engine with SHA-256 prefix `ccc26ccc`, run Zword
`find-string` with the exact `SlimCorePIE.` name below. Inspect the data
reference to the literal. The 24-byte record contains a name pointer,
length and function pointer at offset 16. Follow the latter to the reader
of `args_`, then to the field readers. These are image virtual addresses.

| Method suffix | Entry | Argument reader | Observed keys |
| --- | --- | --- | --- |
| EngineSelectAudioDevices | 0x180133cc0 | 0x180197254 | microphone, speaker |
| CallHandlerCallStartAudio | 0x180155d30 | 0x18018d94c | negotiationTag, isLocal, callObjectId |
| CallHandlerCallStopAudio | 0x180157ae0 | 0x18018d94c | negotiationTag, isLocal, callObjectId |
| CallHandlerCallMute | 0x1801345e0 | 0x18018cf1c | mute, causeId, callObjectId |
| CallHandlerCallMuteSpeaker | 0x180137cf0 | 0x18018d148 | mute, callObjectId |

The four call methods also read instanceId via 0x1801987e4. Compare the
shared cache reader at 0x18018b940 when updating. The Rust decoder accepts
a subset of these fields. For calls, follow 0x1801d2e44 to 0x1809bb834. The reader looks up
messageId, messageName, isInvokable and message via the string views at
0x181032ab8, 0x181032aa8, 0x181032ad8 and 0x181032ae8. For device selection,
0x1801cc29c calls the event reader 0x1809bb57c which tests isEvent and
extracts message. Both branches then read args_ from the body. Exercise
these paths with pie::audio_request. The flat audio_command form is retained
for older local fixtures only.
Live framing, signedness, defaults, result correlation, and order across the
DVC are unverified. Do not enable endpoint readiness based on these fixtures.

## ID query responses

In the ccc26ccc engine, follow 0x1809bd414 to 0x1809bc16c (instance string),
0x1809bbf48 (numeric namespace version) and 0x1809bc38c (method availability
as the string "true" or "false"). Inspect pointer/length pairs from
0x181032cc8 through 0x181032d48 for the field order. The optional xProps
branch depends on a host callback. The 5bfe2087 dispatcher at 0x180973bc0
has only instance and version. Check method availability against the active
implementation and version before responding.

## Startup and call control regression checks

Match the plug-in hash before comparing version gates, replacement, timeout
and late optimization. Review `protocol.rs` and `endpoint.rs` alongside
`tests/scpie.rs`. The local queue and deadline caps are implementation
choices. The long grace-period test runs separately.

For each engine version, compare the handler lookup and Start/Join reply
serializers against the 2026.42 references in `src/signaling.rs` under
`crates/slimcore-core`. Check ID method availability in `negotiation.rs`
and verify that a reply with an embedded error preserves the previous session.
Check that invalid batches cannot advance either history. Preserve separate
fixtures for changed field types or method sets.

```sh
cargo test --locked -p slimcore-core --all-features --test scpie --test signaling --test dispatch --test machine --test interop
cargo test --locked -p slimcore-core --all-features --test scpie -- --ignored
```

Recheck the [engine callback and dispatch path](DVC-FRAMING.md) before
assuming direct PIE on a new build. A passing loopback
cannot confirm post-hello framing, service signaling or negotiated codecs.

See [codec evidence and per-release checks](CODEC-EVIDENCE.md) for the RTM libraries.
