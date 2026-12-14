# SlimCore for IronRDP

A Rust workspace for the SlimCore AVD endpoint. The IronRDP dynamic virtual
channel (DVC) is `com.microsoft.rdc.dvc.cpc.1`.

| Crate | Current implementation |
| --- | --- |
| [slimcore-core](crates/slimcore-core) | Per-channel lifecycle, SCPie codec, handshake correlation, and IronRDP integration. PIE request parsing, Opus over RTP/SRTP and H.264 video processing are available for local integration tests. |
| [slimcore-arch](crates/slimcore-arch) | PipeWire backends for speaker output, microphone, and camera. All three streams were tested concurrently on physical devices. |
| [slimcore-android](crates/slimcore-android) | JNI/Kotlin backends for speaker output, microphone, and Camera2. Tested in an emulator with permissions denied and granted. |
| [slimcore-windows](crates/slimcore-windows) | IWTS adapter for the original AVD plug-in and a proxy for its COM thread. In a Windows VM, the plug-in registered the DVC and replied to a Ping with a Pong. |

The workspace requires Rust 1.94 or later. Run the workspace tests with:

```sh
cargo test --workspace --all-features --locked
```

The crate READMEs describe device- and platform-specific tests. The
[core integration guide](crates/slimcore-core/README.md) covers the media
features. The duplex test uses synthetic peers and locally supplied stream
parameters. Teams signaling, media negotiation, key establishment and
video delivery still need implementation before an optimized call can run.

[Compare SlimCore versions and update the implementation](docs/SLIMCORE-UPGRADES.md)

## License

This repository's code is available under the [MIT license](LICENSE).
Microsoft's original AVD plug-in and SlimCore components are covered by their
own licenses.
