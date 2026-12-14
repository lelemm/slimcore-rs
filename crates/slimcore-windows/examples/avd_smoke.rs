#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use slimcore_core::transport::{CHANNEL_NAME, ChannelEndpoint};
    let path = std::env::args_os()
        .nth(1)
        .ok_or("Supply the trusted MsTeamsPluginAvd.dll path")?;
    // The operator selects the trusted native binary and its dependencies.
    let mut endpoint = unsafe { slimcore_windows::AvdWorker::new(std::fs::canonicalize(path)?) };
    endpoint.open(1)?;
    println!("IWTSPlugin initialized and connected, listener {CHANNEL_NAME}");
    println!("DVC accepted");
    // Test vector based on REA hello-recv 0x1800168e0, ping-handler 0x18001677c.
    // No session, URLs or service configuration are supplied.
    endpoint.receive(
        1,
        br#"{"contentType":"scpie","messageName":"Ping","requestId":1,"timestamp":42}"#,
    )?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    // ClientLog can precede Pong. Never print arbitrary native payloads.
    // Exact vector from the 2026.42.01.9 pre-hello probe (pong-encode RVA 0x5fcc0).
    let expected = br#"{"contentType":"scpie","messageName":"Pong","timestamp":42,"state":0}"#;
    loop {
        if std::time::Instant::now() > deadline {
            return Err("No matching pre-hello Pong within 5 seconds".into());
        }
        if let Some(message) = endpoint.poll_outbound()? {
            if message.channel_id != 1 {
                return Err("Unexpected outbound channel".into());
            }
            if message.payload == expected {
                break;
            }
        } else {
            if endpoint.take_closed()?.is_some() {
                return Err("Channel closed before Pong".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    println!("Pong matched on channel 1, timestamp 42 and state 0");
    endpoint.close(1)?;
    endpoint.shutdown()?;
    println!("Closed, disconnected and terminated. No VMHello or call attempted.");
    Ok(())
}
#[cfg(not(windows))]
fn main() {
    eprintln!("Requires native Windows");
    std::process::exit(1)
}
