# DVC and host RPC message boundaries

The Windows AVD plug-in relays one opaque byte span per call between
`com.microsoft.rdc.dvc.cpc.1` and the local SlimCore host on the RPC route
described below. The plug-in also handles its own control messages, including
`ClientHello` and `Pong`. The static trace establishes the relay boundaries
and the arguments at each handoff. The engine accepts direct PIE records on the traced path. The first
engine payload after a successful `ClientHello` and the ordering of runtime
traffic remain unverified.

## Inputs and reproduction

| Binary | File version | SHA-256 |
| --- | --- | --- |
| `MsTeamsPluginAvd.dll` | `2026.42.01.9` | `370a59efe39c45d61bc0fb99ca02eaa1695b55fcd5438b1317fb699609354d74` |
| `MsTeamsVdi.exe` | `2026.47.01.10` | `1d914c5dc67b2b2edae4bf44b6379da5e1f14337b2ae8676d0d0becd386ae7fc` |
| `SlimCoreVdi.dll` | package `2026.47.1.11` | `ccc26cccfb598b581066b7c6b8bbefb866ce1bc709c329d125bb4363c48b1230` |

Addresses are preferred PE virtual addresses for these binaries. With local
paths in `plugin` and `host`, use Zword 0.2.2 (commit `026c080ccff0`) and
GNU objdump. Keep the store and disassembly outside the checkout.

```sh
sha256sum "$plugin" "$host"
for va in 0x1800044e0 0x1800168e0 0x1800155d0 0x180017290 \
          0x180032220 0x18002f7e0 0x18002db50 0x180031a30 \
          0x180017250 0x180004fe0; do
  zword decompile "$plugin" "$va" --assume-entry --text --store "$store"
done
objdump -d -Mintel "$plugin"
objdump -d -Mintel "$host"
objdump -p "$plugin"
objdump -p "$host"
objdump -s --start-address=0x18006fe40 --stop-address=0x18006fe80 "$plugin"
objdump -s --start-address=0x180072c80 --stop-address=0x180072ca8 "$plugin"
objdump -s --start-address=0x180075280 --stop-address=0x1800752e0 "$plugin"
objdump -s --start-address=0x180075730 --stop-address=0x180075948 "$plugin"
objdump -s --start-address=0x14000e070 --stop-address=0x14000e290 "$host"
objdump -s --start-address=0x14000e600 --stop-address=0x14000e660 "$host"
```

## DVC to local host

1. The `IWTSVirtualChannelCallback::OnDataReceived` entry at
   `0x1800044e0` puts the supplied buffer pointer at descriptor offset
   `+0x00` and the zero-extended 32-bit length at `+0x08`. It calls the
   connection object's vtable slot at `+0x08` once. The connection vtable
   at `0x18006fe68` places `0x1800168e0` in this slot.
2. The dispatcher checks for its control messages. On the fallback path,
   `0x180017123` through `0x180017154` selects the connection object at
   `+0x2b0` if `+0x2c0` is null or the byte at `+0x28e` is nonzero.
   If the selected object is present, `0x180017211` through `0x180017226`
   copies the whole descriptor and calls `0x1800155d0`. The latter loads
   the registered handler from `+0xe8` at `0x18001562f`, copies the
   descriptor again, and invokes the handler at `0x18001570a`
   (callable pointer at handler `+0x38`, vtable slot `+0x10`).
3. The setup call at `0x1800146c7` creates the object with vtable
   `0x18006fe40` and assigns it at the connection's `+0x2b0` through
   `0x1800146d2`. The call at `0x180014737` also stores the object
   in the startup configuration at config offset `+0x10` (config
   base `rbp+0x290`). The RPC startup path at `0x18002ed60` takes this
   object as its first registered interface at `0x18002ee8f`
   through `0x18002e838`. The matching registry lookup is `0x18002f3e4`.
4. The RPC server routine at `0x180032220` (table entry `0x180075398`)
   looks up that interface and calls its slot `+0x08` at
   `0x18003228b`. The slot resolves to `0x180017290`, which installs the
   supplied callable at object offset `+0xe8` through `0x18001730a`.
   The supplied callable table `0x180072c80` selects `0x18002f7e0` at
   `+0x10`. That function copies the descriptor and calls `0x18002db50`.
5. At `0x18002db54` and `0x18002db58`, the RPC method wrapper reads the
   32-bit length and buffer pointer. It passes both to `0x18003b100`
   at `0x18002db62`. The latter dispatches once to `NdrClientCall2`
   through `0x18005dcd6`. Its procedure descriptor at `0x180075022`
   selects operation 0. The client interface at `0x180075280` and
   the host server interface at `0x14000e0d0` share the UUID and
   interface version. The host server routine table at `0x14000e240`
   selects `0x140008910` for operation 0. The host reconstructs a
   pointer-and-length descriptor from the received arguments and
   passes it to its own callback at `0x1400089c6`.

## Local host to DVC

1. In the host, the `RpcTransport::Send` path at `0x140007720` reads
   the pointer and 32-bit length and calls `0x140004cac` at
   `0x14000772f`. The stub uses `NdrClientCall2` with operation 0
   (descriptor `0x14000e352`). The host client interface at
   `0x14000e600` and the plug-in server interface at `0x180075730`
   share the UUID and interface version.
2. The plug-in server table at `0x1800758d0` selects `0x180031a30`
   for operation 0. That function uses the same registry lookup,
   stores the RPC buffer and zero-extended length in a descriptor
   at `0x180031a6b` and `0x180031a70`, and calls the interface
   slot at `+0x10` through `0x180031a79`.
3. Slot `+0x10` of `0x18006fe40` selects `0x180017250`, which
   copies the descriptor and invokes the writer stored at object
   offset `+0x48`. The factory is supplied the writer with vtable
   `0x18006ec68` at `0x180001f87`. Its invoke slot at `+0x10`
   selects `0x180004fe0`, which issues one
   `IWTSVirtualChannel::Write(length, buffer, nullptr)` through
   `0x180004ffd`. The two arguments come directly from the
   descriptor. The writer reports a nonnegative HRESULT as success.

The offsets in the pointer-and-length descriptor describe an in-process
object on x64. The local RPC stub marshals the buffer as a separate
argument with a length. The DVC adapter passes the pointed-to bytes
directly to or from the channel API. These paths show no plug-in-added
header, payload parsing, concatenation, or splitting for the relayed
span. The code that produces or consumes this span inside the engine
can still impose its own message format.

For comparison, the plug-in's load-completion handler `0x180015780`
calls the `ClientHello` serializer `0x18005efc0` at `0x180015c0d`
and passes the serialized string's data pointer and length to its
control writer at `0x180015c44`. This writer is supplied with vtable
`0x18006ec38` at `0x180001e3b`, whose invoke slot selects
`0x180004fb0` and calls the same channel API at `0x180004fcd`.

## From the host callback to the engine parser

For a new build, start from the engine export `SlimCoreStartEx`
(`0x18036d930`). Follow the virtual calls by slot and recheck the literal
bytes. Addresses below are for the engine unless marked as host.

1. The host transport table pairs callback registration at offset +8
   (host `0x140007770`, calling `0x140006cb8`) with Send at +16
   (host `0x140007720`). Engine setup through `0x180299088`,
   `0x180298f70` and `0x180298e0c` installs a callable with table
   `0x180f38b28` via the registration slot.
2. The callable at `0x18029b240` copies the incoming span into a string.
   Follow the queued task constructed at `0x180293ca0`, table
   `0x180f387f8`, to `0x18029f2d0` and then `0x18029832c`.
   This routine searches for `{"contentType":"app/pie","messageName":"`
   and `syncId":`. Inspect the 32 bytes at `0x180f38c00` and the
   immediate constants that complete the strings.
3. The sync branch uses slot +0x80 of table `0x180f392b8`
   (`0x1802aaaf0` to `0x1809be610`). The ordinary branch uses +0x78
   (`0x1802aaa20` to `0x1809be3f4` and `0x1809be428`). The latter
   forwards the entire view to the dispatcher at `0x1809be8e8`.
   Check the prefix parser at `0x1809bf104`, batch splitting at
   `0x1809be824` and ID handling at `0x1809bd414`.
4. On output, the callable at `0x18036d6e0` (table `0x180f45d78`)
   passes string data and length to the transport Send slot.

These paths support testing a complete `app/pie` or `app/piebatch` JSON
record directly in a DVC message. No extra envelope was found on this
route. The ID handler recognizes `instance`, `version` and `check/method`.
It does not establish which the remote application sends first. A sync
branch in the native engine also does not imply Rust supports sync replies.

`cargo test --locked -p slimcore-core --features srtp --test interop`
exercises a raw instance request and correlated reply, then a batch of
two handler messages. Startup, identity, sequence and call parameters
are synthetic. The separate HIRD CI fixture retains its test-only marker.
