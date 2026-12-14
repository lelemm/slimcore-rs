# Platform video codecs

Enable `slimcore-core/platform-video` for a host-supplied encoder or decoder.
It enables `viewer`, `video::Packet`, `video::DisplayFrame`, the codec traits
and `video::playout::Playout`. Add `srtp` for `video::network::VideoTransport`.
The existing `srtp` feature also enables voice and Opus. Enable `video` only
when the application wants the bundled OpenH264 and JPEG implementation.
It includes `platform-video` and preserves `video::Uplink` and `video::Downlink`.

Create each codec on its media worker, with one instance per stream. The
traits accept dynamic dispatch and allow thread-affine implementations.
The host selects and configures the codec, acquires devices, and owns teardown.

* Implement `video::Encoder::encode` with a negotiated `media::VideoFrame`
  input. Return `Ok(None)` for a skipped frame. Each `Packet` carries the
  stream-relative capture timestamp and one ordered H.264 Baseline Annex B
  access unit without B frames. Use three- or four-byte start codes. The
  transport accepts up to 4 MiB per access unit.
* Implement `video::Decoder::decode_into` with a packet and a reusable
  `Vec<u8>`. Accept an empty vector for the default `decode` method. Return
  `Ok(None)` when no picture is available. Otherwise preserve the timestamp
  and return tightly packed RGBA8 in source orientation, overwriting every
  pixel. Use `Playout::take_buffer` for reuse and `Playout::submit` with
  the RTP timestamp from `VideoTransport::receive_timed`. Poll before the
  next decode to present due frames.

## Checks

Run the external codec integration test independently so Cargo feature
unification cannot hide a dependency on the bundled implementation.

```sh
cargo test --locked -p slimcore-core --features platform-video --test platform_video
cargo test --locked -p slimcore-core --features platform-video,srtp --lib video::
cargo test --locked -p slimcore-core --features video,srtp --test platform_video --test video_session
cargo tree --locked -p slimcore-core --features platform-video,srtp --edges normal,build
```

Check the consuming application's normal and build dependency tree too.
Neither OpenH264 nor zune-jpeg should appear through `platform-video`.
The workspace uses jpeg-encoder as a development dependency for test images.
