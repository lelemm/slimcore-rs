# Codec evidence for the Windows VDI endpoint

## Optimized Windows reference

Teams reported AVD SlimCore media optimization in the official Windows
App. These are aggregate observations transcribed from Call Health panels.
The call type and exact client builds are unconfirmed. The binary versions
below apply only to static analysis. No Rust endpoint participated.

| Stream | Sent | Received |
| --- | --- | --- |
| Audio | SATINFullband | SATIN in the later sample |
| Camera | H.264 hardware, 960 × 540 at 28.14 fps | Unknown, no incoming bitrate shown above zero |
| Screen sharing | AV1 software, 1876 × 1006 at 3.39 fps | H.264 hardware, 914 × 878 at 1 fps |

Both audio samples reported only one sent packet. Treat SATINFullband as
the displayed outbound codec pending a sustained speech sample. The first
receive sample was unknown and the later one counted 383 packets. The
screen receive panel counted 432 packets despite showing 0 Mbps.

The local Opus and H.264 test profile cannot reproduce all these codec
choices. The panels do not identify H.264 profile, UC/SVC framing, RTP
payload types, or the set of alternatives offered. A restricted offer
still needs separate testing for 1:1 calls, meetings and screen sharing.
No mandatory codec set, fallback policy or service refusal is established.

## Scope and confidence

The Windows plug-in test reached Pong before startup. It did not reach
media negotiation. The following evidence comes from the 2026.47.1.11
framework, including RTM components reporting 2026.47.1.6. Addresses
starting with 0x180 are virtual addresses. Other offsets below are raw
hex file offsets. High confidence means a code path, paired implementation
classes or explicit parameter formatter was found. Medium means a setting,
table entry or sample. Neither establishes a production offer or answer.

| File | SHA-256 |
| --- | --- |
| SlimCoreVdi.dll | ccc26cccfb598b581066b7c6b8bbefb866ce1bc709c329d125bb4363c48b1230 |
| RtmMediaManager.dll | 0a8b1b0778cf9bcebe595ce5e6de7a3c65753e5398bbb43dbd77f54c0e5ec4c5 |
| RTMPLTFM.dll | a01b94a7dedaa682f7742ae9651528d692f5bd6a609966c8092ff3d06604c5b1 |
| RtmCodecs.dll | 4ad14f677db1d326e8fc5551bb4cc5593b2813b39b198f7dde77e5ab5d26efd0 |

## Video and content

| Family | Evidence in the package | Confidence and limits |
| --- | --- | --- |
| H.264 AVC | RtmCodecs has SLIQ encoder and decoder references at 91bb70 and 9189f8, hardware MFT encoding at 8f9be0 and DXVA2 decoding at 918e30. | High for both directions. Runtime acceleration depends on the device. |
| H.264 UC / SVC | RtmMediaManager distinguishes AVC and SVC at 184c28–184d00. The X-H264UC formatter emits packetization mode 1 and mst-mode NI-TC. RTMPLTFM has PACSI generation and parsing at 106dcf0–106dde8. | High for distinct handling. A basic H.264 decoder alone cannot establish UC interoperability. |
| AV1 | RtmCodecs has AOM encoder and decoder identifiers at 79d008 and 79c3d8, MSAV1 software encoder and decoder types at a1e3e0 and a1ed40. RTMPLTFM lists legacy and standard forms at fb5b28 and fb5b38 and packetization at 106d0d0. | High for both directions. Separate video, meeting and VBSS settings exist. No verified priority or RTP mapping. |
| H.265 | RtmMediaManager formats H265v2 parameters and has hardware encoder and decoder settings at 192bc0 and 192c20. RTMPLTFM includes H265 packetization at 106df10. | High for formatting, medium for availability in either direction. Software encoder flag at RtmCodecs 85e9e8 is test-only. |
| MLVC | RtmCodecs contains libmlvc and encoder/decoder types at a3eb70 and a3eb98. RTMPLTFM lists fmtMLVC at fb5b60. | High for bundled components, unknown for production negotiation. |
| VP8, VP9, legacy video | No VP8/VP9 entry in the inspected RTMPLTFM video format list. H.263 and RTVideo are marked deprecated at fb5a80 and fb5a98. H.261/H.263 SDP strings exist in RtmMediaManager. | Insufficient evidence for active use or categorical exclusion. |

The RtmMediaManager formatter at 0x180028bc4 takes variable H.264 profile,
packetization, macroblock, bitrate and frame-rate fields. SlimCoreVdi samples
at 1057912 and 105797f include 42C02A and 42e01f (Constrained Baseline
levels 4.2 and 3.1), mode 1, 90 kHz and max-fs=8160. The same examples
occur at fe3382 and fe33ef in 2026.42.1.17 (5bfe2087). See
[RFC 6184](https://www.rfc-editor.org/rfc/rfc6184.html#section-8.1).
These samples do not bound the supported profiles or set a universal
resolution or frame rate. Payload types vary even between samples.

Video-based screen sharing (VBSS) has separate stream settings and RTX
controls (RtmMediaManager 197018 and 197030). RTMPLTFM 0x18032a910
checks for H.264 support in VBSS and reports an assertion at 0x18032a9bb.
This is a local expectation, with no proof that standard AVC alone meets
it. RtmCodecs 85f190 compares H.264 hardware with AV1 software for VBSS.
The 4K ladder settings at 8f3588 and 8f3a98 do not establish a delivered
4K stream. Microsoft's [call health guide](https://support.microsoft.com/en-us/teams/meetings/monitor-call-and-meeting-quality-in-microsoft-teams)
lists typical screen-sharing values up to 1920×1080 and 30 fps. Per-stream
VDI ceilings for camera and content remain unknown.

## Audio

RTMPLTFM has paired encode/decode classes for G.711 μ-law/A-law, SILK,
SIREN, G.722, G.729, Opus, SATIN, SATIN FB, MUCH, MUCHv2, AMR-WB and
L16 at 15e8198–15e8918. Confidence is high for bundled classes, unknown
for their activation. G.722.1, MS RTAudio and other historical formats
also appear in the format list at fb57c0–fb59e8. A name alone is weaker
evidence. No mandatory voice codec was established.

- **Opus** has bundled libopus markers at 10bf6a8 and 10bf900 and both
  decoder and encoder references at 1315448 and 1315fc0. RtmMediaManager
  0x180028bc4 generates minptime=10, configurable in-band FEC, optional
  DTX and optional 16 kHz playback/capture limits. Its separate SDP sample
  at 18e5f2 uses opus/48000/2. The RTP mapping does not establish stereo,
  the active codec mode or a fixed frame duration. See
  [RFC 7587](https://www.rfc-editor.org/rfc/rfc7587.html#section-7).
- **SILK** samples in SlimCoreVdi at 105707d–10571a1 use 8, 16 and 24 kHz.
  FEC appears both enabled in examples and disabled in a formatter path.
  **SATIN** samples include SATIN/48000 and SATINSWB/48000. RtmMediaManager
  18e57c includes SATINFB/48000/2 and the formatter supports a decoder
  version. The server settings at 197070 and 197090 are additional gates.
- **Other examples** at RtmMediaManager 18e635–18e7af include G.722 with
  an 8 kHz RTP clock, SIREN at 16 kHz, G.729, PCMU, PCMA, RED, comfort
  noise, telephone events and ptime=20. The example gives no live RED,
  channel-count, audio frame-duration or packet-duration guarantee.

## Repeat on upgrade

Run locally against the matching framework. Keep binaries, stores and raw
outputs private. Zword 0.2.2 reported partial reference indexes. Recheck
positive references and avoid inferring absence from an empty search.

```sh
sha256sum SlimCoreVdi.dll RtmMediaManager.dll RTMPLTFM.dll RtmCodecs.dll
zword find-string --store "$STORE" RtmMediaManager.dll 'minptime=10'
zword decompile --store "$STORE" --detail full RtmMediaManager.dll 0x180028bc4
zword find-string --store "$STORE" RTMPLTFM.dll 'H264 codec should be supported'
zword decompile --store "$STORE" --detail full RTMPLTFM.dll 0x18032a910
strings -a -t x RTMPLTFM.dll | grep -E 'CAudio(Encode|Decode)_|fmtH264|fmtAV1'
```

For a reference run, confirm optimization first. Record only build versions,
scenario, direction, media kind, codec, software/hardware mode, dimensions
and fps from [Teams telemetry](https://learn.microsoft.com/en-us/microsoftteams/use-real-time-telemetry-to-troubleshoot-poor-meeting-quality).
Record unavailable fields as unknown. A default-client call does not test
a restricted offer. That requires a separate controlled interoperability
test. Component identification implies no grant of redistribution rights.

## Can an endpoint omit SATIN?

On the RtmMediaManager build above, Zword 0.2.2 shows the following paths.

- At 0x18015309c a collection starts with OPUS. The function pairs
  SATINFullband and Satin with Server_EnableSatinFB and Server_EnableSatin.
  It queries MsrtcServerEcsSettings and appends names when enabled. The
  caller at 0x180151f44 invokes this path at 0x1801520d6.
- Stream initialization at 0x1800c7234 calls GetOpusEnabled at 0x1800e8fa0.
  The SDP writer at 0x180026638 builds RTP mappings from format parameters
  and calls the format-specific generator at 0x180028bc4.
- The data flow from that collection to the actual offer remains unproven.
  No viewer API for controlling the service flags was established. An Opus
  entry does not establish a fallback order or guarantee service acceptance.

The 18e5f2 example combines minptime=10 with ptime=20. The default
10 ms selector rejects that duration. Explicit selection with
`select_audio_for(offers, PacketTime::Ms20)` accepts it. Test this distinction with the following command.

```sh
cargo test --locked -p slimcore-core --test codecs opus_minimum_duration
```

For an interoperability test, use a test endpoint with supported control of
its own offer and answer, working service signaling and authenticated media
on the viewer. Keep Cloud PC processing and RDP audio fallback out of the
measurement. Compare an unrestricted baseline with SATIN variants omitted,
then Opus alone. Test SILK and G.722 separately only with working local
codecs. Preserve auxiliary formats where required. Run both directions in
1:1 calls and meetings. Confirm optimization, the actual offered codecs,
answer, packet duration and sustained two-way speech. Record aggregate
results only. Distinguish local rejection, no common codec, media transport
failure and loss of optimization. A 10 ms constraint failure cannot prove
that SATIN is mandatory.
