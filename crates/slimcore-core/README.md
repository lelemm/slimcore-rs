# SlimCore AVD portable endpoint

`protocol` decodes complete control messages. `endpoint::Endpoint` owns one DVC opening and dispatches opaque bytes to an injected `Engine` after startup. A new hello replaces any previous operation. The factory must give each operation its own result queue and cancel work on drop. Reusing the numeric channel ID and request ID then cannot deliver an earlier completion. Media device access alone does not establish engine readiness.

Enable `ironrdp` with Rust 1.94 or newer for the adapter. The published `ironrdp-dvc = 0.10.1` exposes the factory, reassembly, close hook and channel lookup used by the reference probe, and checks channel IDs when constructing asynchronous batches. This keeps the portable build independent of a Git checkout.

```rust
use ironrdp_dvc::DrdynvcClient;
use slimcore_core::{endpoint::{Endpoint, Engine}, ironrdp::register, protocol::VmHello};

fn attach(
    client: DrdynvcClient,
    launch: fn(u32, VmHello) -> Box<dyn Engine>,
) -> DrdynvcClient {
    register(client, move || Endpoint::new(launch))
}
```

The engine factory receives the opening's channel ID for wakeups. On the session thread, call `ironrdp::poll::<Endpoint>(&mut client, id)` when a completion or engine output becomes available. Send returned batches through the session's current route before processing any close or reopen. Drain until `None`, rescheduling if a fairness budget is exhausted. The processor also returns one queued reply synchronously per input. A platform wrapper implementing `ChannelEndpoint` can use the same adapter with its own concrete type.

## Verification limits

Run `cargo test -p slimcore-core --locked --all-features`. The pre-hello Pong test uses a native plugin observation with synthetic input. The remaining fixtures use invented identities and capability values to exercise recovered field shapes and omission rules. The DVC test runs the IronRDP client locally with an in-memory test engine. It covers interleaving, fragmentation in both directions, cancellation and routing.

The engine supplies the negotiated version, platform, vendor, capabilities and identity. Its connection predicate determines Pong states 2 and 3. The precise connection predicate and peer-specific values remain unverified.

To return correlated startup failures, configure `Endpoint::with_failure_identity`
with the host's own pre-start identity. Supported failures include replacement
(840), timeout (24058) and a version below 2025.27.0.0 (24178). Without an
identity, replacement is silent and failures stay local. Poll at
`Endpoint::load_deadline()` even on a quiet channel. Recheck after every
input or poll. The default is 59 seconds, with a local cap of 300 seconds
and up to 59 extra seconds for late optimization. Engine drop must not block.

## Viewer without codecs

Use `default-features = false, features = ["viewer"]` to accept
`viewer::DisplayFrame` from an external source. This adds no dependencies
to the base crate. The `video` feature enables `viewer` and re-exports
the same type as `video::DisplayFrame`. Cargo unifies features, so inspect
the final application graph if another dependency enables codecs.

Inspect each profile and its declared package licenses with the locked tree.

```sh
for feature in viewer video voice srtp keying; do
    cargo tree --locked -p slimcore-core --no-default-features --features "$feature" -e normal --format '{p} {l}'
done
```

## Portable voice processing

Enable `voice` to build the Opus path with CMake and Ninja. On a media
worker, create one `voice::Uplink` and one `voice::Downlink` per audio stream.
Feed 48 kHz mono PCM16 into `Uplink::capture` via a `Microphone`. Its callback
receives 10 ms Opus packets by default. The packet index counts frames from zero and is
local to the stream. Supply received packets to `Downlink::push` and call
`play` once per 10 ms output tick, including when packets are missing.
Playback accepts mono or stereo output. Drop both directions on stream changes.

The receiver waits three ticks at startup, reorders up to 16 packets,
discards duplicates and late packets, and uses Opus loss concealment.
A forward jump outside the window resets the decoder and prebuffer.
The 30 ms prebuffer is fixed. Hardware and network latency are additional.

The Arch and Android smoke tests discard encoded microphone data locally
and generate a separate stream of encoded silence for playback. The Opus
profile is a local test choice. Teams codec negotiation, transport framing,
and call setup still require verification. Keep media off the DVC.

For an authorized local audio session, construct `voice::call::CallAudio`
with a call key and opened devices on the media worker. Use
`pie::audio_request` on a complete PIE record, check local policy, then
apply the command. Selection and permission handling stay with the viewer.
Stop releases both devices and ends that grant. A subsequent start requires
a new grant. The synthetic echo test exercises this path without Teams.

## Portable video processing

Enable `video` to compile OpenH264 from source with a C++ compiler. The
`video::Uplink` accepts one complete MJPEG image or packed I420 (Y, U, V)
per camera read. MJPEG goes through RGB and then I420. Use even dimensions
between 16×16 and 1920×1080 (or portrait) and 1–60 fps. Frames retain their
sensor orientation. Color conversion uses the codec library defaults.

Create one uplink and one `video::Downlink` per stream on a media worker.
The local preset uses Baseline H.264 with a 2 Mbit/s target, frame skipping
and a nominal two-second intra interval. Each packet carries one ordered
Annex B access unit and the original stream-relative duration. Only the
encoder clock rounds down to milliseconds. The decoder expects this same
profile without B frames and produces tightly packed RGBA8. Both directions
discard duplicate or older timestamps. Neither adds a queue. The capture
timeout covers a single camera read, with codec execution time additional.
MJPEG and H.264 inputs are limited to 4 MiB each. The decoded size check
bounds the RGBA allocation after OpenH264 has processed the access unit.

Run `cargo test --locked -p slimcore-core --features video video::` for
synthetic round trips. See the Arch and Android READMEs for local camera
checks. The preset does not establish Teams compatibility. The application owns negotiation, loss recovery, rotation and screen presentation.

With `video` and `srtp`, `video::network::VideoTransport` carries one
ordered H.264 stream per direction using a 90 kHz clock, fixed RTP headers,
single NAL units and FU-A fragments. Use separate negotiated keys and SSRCs
for each stream. Send each emitted datagram individually. The receiver
accepts up to 1200 bytes per datagram and discards incomplete pictures
on sequence gaps. It expects ordered delivery, with no retransmission or
jitter buffer. Timestamps are relative to the first received picture.
Use `receive_timed` to retain the original RTP clock. Anchor both
streams in `avsync::Timeline` with a common sender epoch. Submit decoded
frames to `video::playout::Playout` and poll before decoding the next
picture. Reschedule after the returned delay or a clock update.

With one `viewer::Viewer` per surface, start a new generation on each
opening. The wake callback schedules a repaint. Use `take_timed` to pull
the latest frame or clear the surface. Return RGBA storage with `recycle`
after upload and pass `Playout::take_buffer()` to `Downlink::decode_into`.
Timeline skew measures media clocks. Measuring physical presentation
latency requires device and display instrumentation.

Test two endpoints with synthetic images on localhost:

```sh
cargo test --locked -p slimcore-core --features video,srtp --test video_session
```

## Control and protected audio

Use a fresh `dispatch::Dispatcher` per operation for ordered negotiation
events, identity replies and audio commands. Dispatch only complete internal
PIE records or batches. Enforce the host's transport limits separately.
When both directions are available, pair `Dispatcher::dispatch_tracked`
with a dedicated `signaling::Signaling` per opening. This validates handler
ownership, tracks pending requests, and correlates replies. A rejected
batch leaves both histories unchanged. Treat the Start/Join result as
opaque. It has no confirmed mapping to a call object ID. Keep participants,
join contexts, and other call data out of diagnostics.

For passive observation, create a fresh `negotiation::Negotiation` per engine operation. Call
`observe` on complete PIE records or batches to track scoped lifecycle
events. Pass ID events to `identity::reply` with the running engine's own
identity. A missing answer leaves the request unresolved. The helpers
operate on complete PIE records. The [engine trace](../../docs/DVC-FRAMING.md)
supports direct JSON. The first live request, service signaling and media
parameter exchange remain unverified.

## Active PIE state machine

Return a fresh `Box::new(machine::Machine::new(runtime))` from the
`Endpoint::new` factory for each VMHello. The viewer supplies a nonblocking
`machine::Runtime` and its `Identity`. The machine needs no Cargo features.

| State or input | Transition |
| --- | --- |
| Starting | Wait for the runtime's actual startup result. Only a running backend may provide EngineInfo. Endpoint validates it and serializes ClientHello. |
| ID requests | Answer from the runtime in request order. No assumed order between instance, version and check/method. |
| Acquire | Replace that handler and revoke its outstanding completions. |
| Start or Join | Require an acquired handler. Keep the prior session until a successful local completion provides an opaque value. |
| Answer, Accept, Update, Leave, EndForAll | Track independently by method and message ID. Incoming calls need no prior outbound Start. |
| Audio | Deliver typed commands to the viewer. Call-specific commands require an acquired handler. The viewer must check the live call and device consent. |
| Release | Remove that handler and its pending work. |
| Invalid transition, failed submission or abandoned completion | Enter Failed, discard pending replies and propagate an error. Endpoint drops the operation. |
| VMGoodbye, replacement or DVC close | Endpoint drops the machine. The runtime must cancel all work and release devices. |

`Runtime::submit` receives an ordered batch after validation. For a
signaling request, keep its single-use `Completion` until the executor
has an actual result. Call `finish` and wake the session loop to drain
`poll_outbound`. The runtime owns execution timeouts. Reacquisition or
release disconnects old completions even if every numeric ID repeats.
Received replies cannot confirm local work. Handler failures use the
embedded errorCause path. An envelope success flag alone cannot establish
a successful operation.

These are local execution rules for the subset in
[signaling.rs](src/signaling.rs). The response encoder uses the recovered
field shapes and has only been checked against the Rust parser. Sync routes,
unknown methods and audio acknowledgments have no generated response.
No Teams service runtime ships with this adapter. Keep VoiceOpening in
preflight until that runtime exists.

Enable `srtp` for `voice::session::VoiceSession`. Construct a fresh
`RtpTransport::aes128_gcm` with negotiated directions, SSRCs, starting
sequence and timestamp, and independent traffic keys. Grant the devices
to the session on a media worker. Dispatch approved audio commands with
`apply` and forward lifecycle events to `observe`. Send capture datagrams
through the media socket, supply monotonic arrival times to `receive`,
and schedule `play` every 10 ms. Drop the session on disconnect or a change
of owner. Recreate it with new keys when changing streams.

The local profile defaults to 10 ms mono Opus per fixed RTP header.
For 20 ms, pass the same `codecs::PacketTime::Ms20` to
`codecs::select_audio_for` and `RtpTransport::aes128_gcm_for`.
`VoiceSession` derives the packet time from the transport. A 20 ms packet
advances RTP by 960 samples. The device still plays two 10 ms ticks.
Changing duration requires a fresh stream.
The duplex
test selects a payload type from a normalized offer and runs two synthetic
endpoints over loopback UDP. Enable `keying` to negotiate directional
AES-128-GCM SRTP keys via DTLS on those same sockets.

For application-provided routes, supply an approved, connected blocking
UDP socket to `keying::Identity::negotiate`. Both sides need independently
trusted peer certificates and an agreed server name. After negotiation,
move the socket into `connectivity::MediaRoute::from_connected` for
nonblocking media. The application owns route selection and key renewal.

```sh
cargo test --locked -p slimcore-core --features keying --test voice_session --test keying
cargo test --locked -p slimcore-core --features srtp --test interop
```

The interop test runs Machine with a synthetic runtime, direct PIE messages
and a separate in-memory Opus/SRTP stream. The HIRD CI fixture retains
its private test marker.

## Viewer preflight and CI

Use `voice::opening::VoiceOpening::new()` on the relay worker. Call
`open` once, then `receive` on each complete DVC payload. Drain
`poll_outbound` before `poll_close`. Request a relay close for the returned
channel and call `close` on teardown. Discard the opening on a generation
change. `stats()` returns numeric counters, last message class and terminal
outcome. The 64 KiB limit matches the experimental relay. On a supported
VMHello this version returns `EngineUnavailable` locally. It never opens
devices or signals readiness. A close does not guarantee Teams fallback.

Enable `fixture` only in an isolated test build. Use
`fixture::controlled_endpoint()` and the sequence in `tests/fixture.rs`
to exercise the relay without Microsoft software. After shutdown,
`Controls::verify_echo` checks recorded commands against an in-memory
Opus/SRTP echo. The synthetic engine cannot establish live compatibility.

### Structural diagnostics

Read `VoiceOpening::trace()` after close and before reusing an opening.
The ring keeps the most recent 64 events. Include `dropped_events()` when
reporting an incomplete sequence. Events contain elapsed monotonic time
since open, stage, byte count and local outcome. No packet data is retained
in the trace. A zero-byte transition represents local work.

`PongDequeued` means the viewer took a response for delivery. Measure
delivery and the remote close separately in the relay. A sequence of
`Received(VmHello)`, `EngineStartBlocked`, `CloseRequested`, `Closed`
establishes local unavailability before an offer. It says nothing about
whether the service accepts Opus. Observe any return to ordinary Teams
audio independently on the remote desktop.
