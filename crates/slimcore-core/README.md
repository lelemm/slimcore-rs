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

The engine supplies the negotiated version, platform, vendor, capabilities and identity. Its connection predicate determines Pong states 2 and 3. Peer-specific values, startup error replies, timeout policy and the exact predicate still need verification. A load failure returns a local error and clears the operation. The separate `pie` reader models the engine's internal prefix checks. The mapping between those records and the DVC, call signaling and media interoperability still require a compatible engine and a live Teams/AVD session.

## Portable voice processing

Enable `voice` to build the Opus path with CMake and Ninja. On a media
worker, create one `voice::Uplink` and one `voice::Downlink` per audio stream.
Feed 48 kHz mono PCM16 into `Uplink::capture` via a `Microphone`. Its callback
receives 10 ms Opus packets. The packet index counts frames from zero and is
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
Synchronizing separate audio and video clocks still requires a common
presentation timeline. Test two endpoints with synthetic images on localhost:

```sh
cargo test --locked -p slimcore-core --features video,srtp --test video_session
```

## Control and protected audio

Create a fresh `negotiation::Negotiation` per engine operation. Call
`observe` on complete PIE records or batches to track scoped lifecycle
events. Pass ID events to `identity::reply` with the running engine's own
identity. A missing answer leaves the request unresolved. The helpers
operate on internal PIE records. The outer framing after ClientHello,
service signaling and media parameter exchange remain unverified.

Enable `srtp` for `voice::session::VoiceSession`. Construct a fresh
`RtpTransport::aes128_gcm` with negotiated directions, SSRCs, starting
sequence and timestamp, and independent traffic keys. Grant the devices
to the session on a media worker. Dispatch approved audio commands with
`apply` and forward lifecycle events to `observe`. Send capture datagrams
through the media socket, supply monotonic arrival times to `receive`,
and schedule `play` every 10 ms. Drop the session on disconnect or a change
of owner. Recreate it with new keys when changing streams.

The local profile uses one 10 ms mono Opus frame per fixed RTP header.
The test below connects two synthetic endpoints in memory. Separate UDP
loopback tests exercise loss, wraparound, tampering and replay rejection.

```sh
cargo test --locked -p slimcore-core --features srtp --test voice_session
```
