# SlimCore for IronRDP

A Rust workspace for the SlimCore AVD endpoint. **Experimental. Optimized Teams calls do not work yet.** The IronRDP dynamic virtual
channel (DVC) is `com.microsoft.rdc.dvc.cpc.1`.

| Crate | Current implementation |
| --- | --- |
| [slimcore-core](crates/slimcore-core) | Per-channel lifecycle, SCPie codec, handshake correlation, and IronRDP integration. PIE request parsing, Opus and H.264 over RTP/SRTP are available for local integration tests. |
| [slimcore-arch](crates/slimcore-arch) | PipeWire backends for speaker output, microphone, and camera. All three streams were tested concurrently on physical devices. |
| [slimcore-android](crates/slimcore-android) | JNI/Kotlin backends for speaker output, microphone, and Camera2. Tested in an emulator with permissions denied and granted. |
| [slimcore-windows](crates/slimcore-windows) | IWTS adapter for the original AVD plug-in and a proxy for its COM thread. In a Windows VM, the plug-in registered the DVC and replied to a Ping with a Pong. |

The workspace requires Rust 1.94 or later. Run the workspace tests with:

```sh
cargo test --workspace --all-features --locked
```

The crate READMEs describe device- and platform-specific tests. The
[core integration guide](crates/slimcore-core/README.md) covers the media
features. Local tests exercise PIE dispatch, codec selection, a DTLS
handshake, encrypted Opus over UDP, H.264 playback and frame delivery to a
viewer. They use synthetic peers and locally supplied stream parameters.

The [Windows callback trace](docs/DVC-FRAMING.md) supports direct PIE
records and batches after startup. A live call still needs confirmation
of the initial exchange, Teams service
signaling, peer authentication and route selection through ICE or a relay.
The current tests do not establish which media profile Teams will select.

[Compare SlimCore versions and update the implementation](docs/SLIMCORE-UPGRADES.md)

## License

This repository's code is available under the [MIT license](LICENSE).
Microsoft's original AVD plug-in and SlimCore components are covered by their
own licenses.
