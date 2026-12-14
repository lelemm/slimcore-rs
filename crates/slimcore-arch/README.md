# PipeWire backend on Linux

`PipeWireBackend` implements `slimcore_core::media::MediaBackend` in the user's PipeWire session. Building requires PipeWire and SPA development headers compatible with `pipewire` and `libspa` 0.10.1, pkg-config, and libclang. On Arch, see the `pipewire`, `libpipewire`, `pkgconf`, and `clang` packages. The smoke test uses WirePlumber for default routes.

The default build targets the PipeWire 0.3.48 runtime ABI. For Ubuntu 22.04, use newer development headers, such as PipeWire and SPA 1.6.12, and link against the Ubuntu 22.04 runtime libraries. The stock 0.3.48 development headers lack SPA declarations required by `libspa` 0.10.1.

Audio streams request a 10 ms latency. When PipeWire supplies no playback frame count, the backend fills up to 480 stereo frames per callback, limited by the mapped buffer capacity. Enable `pipewire-v0_3_49` when both the build and deployment use PipeWire 0.3.49 or later to honor PipeWire's requested playback frame count.

Run `cargo run -p slimcore-arch --example pipewire_smoke` in a graphical session. The test opens the camera and microphone, plays silence, and discards the captured data locally. It checks the defaults advertised by the registry and metadata, the negotiated formats, and simultaneous data delivery. The observed camera frame count can vary even when the negotiated rate is 30 fps.

| Stream | Accepted format |
| --- | --- |
| Playback | Stereo PCM S16LE at 48 kHz |
| Microphone | Mono PCM S16LE at 48 kHz |
| Camera | MJPEG at 1280×720 and 30/1 fps, with MemFd buffers |

Pass `None` for the default route or the `Device.id` from the latest device query for an explicit route. Explicit device selection requires a session manager that honors `target.object` and `node.dont-fallback`. Registry entries have `Unknown` access until the device opens. Query again after devices change.

Each open operation waits for format negotiation and the first valid buffer on a dedicated thread. Dropping the handle stops the thread and releases the stream. Playback applies backpressure and fills underruns with silence. Full capture queues drop new buffers. Video timestamps use the local monotonic clock and start at the first frame. The backend supports local media streams.

To test only the camera with local transcoding, run `cargo run --release --locked -p slimcore-arch --example video_smoke`. The example converts 30 MJPEG frames to H.264, decodes them to RGBA, and checks dimensions and timestamps. It discards all frames in memory.

## Capture consent on older session managers

WirePlumber 0.4.8 can fall back to a different source. If a device selection
is a consent boundary, use `DefaultRouteBackend::default()`. It lists only
speakers and rejects every named capture request before contacting PipeWire.
Offer the system default separately. After explicit per-call consent set
`allow_default_microphone` or `allow_default_camera` and pass `None` for
that stream. Never translate an existing device selection to `None`.
The default may change during the call. Drop the open streams on revocation,
viewer switch or teardown. Changing a flag affects future opens only.
