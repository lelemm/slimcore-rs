use slimcore_core::connectivity::MediaRoute;
use std::{
    io::{self, ErrorKind},
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    time::{Duration, Instant},
};

fn local() -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, 0))
}

fn next(route: &mut MediaRoute) -> io::Result<Vec<u8>> {
    let start = Instant::now();
    loop {
        if let Some(bytes) = route.receive()? {
            return Ok(bytes.to_vec());
        }
        if start.elapsed() >= Duration::from_secs(1) {
            return Err(ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn peer_is_pinned_until_terminal_close() -> io::Result<()> {
    let mut route = MediaRoute::bind(local(), 1200)?;
    let peer = UdpSocket::bind(local())?;
    let other = UdpSocket::bind(local())?;
    let dest = route.local_addr()?;
    assert_eq!(
        route.send(&[0; 12]).unwrap_err().kind(),
        ErrorKind::NotConnected
    );
    assert_eq!(route.receive().unwrap_err().kind(), ErrorKind::NotConnected);
    for addr in [local(), dest] {
        assert_eq!(
            route.connect(addr).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }
    other.send_to(&[1; 12], dest)?;
    route.connect(peer.local_addr()?)?;
    assert_eq!(
        route.connect(other.local_addr()?).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    other.send_to(&[2; 12], dest)?;
    peer.send_to(&[3; 12], dest)?;
    assert_eq!(next(&mut route)?, [3; 12]);
    assert!(route.receive()?.is_none());

    route.close();
    route.close();
    assert_eq!(
        route.local_addr().unwrap_err().kind(),
        ErrorKind::NotConnected
    );
    assert_eq!(
        route.connect(peer.local_addr()?).unwrap_err().kind(),
        ErrorKind::NotConnected
    );
    assert_eq!(
        route.send(&[0; 12]).unwrap_err().kind(),
        ErrorKind::NotConnected
    );
    assert_eq!(route.receive().unwrap_err().kind(), ErrorKind::NotConnected);
    Ok(())
}

#[test]
fn wire_limit_discards_oversize_without_delivering_a_prefix() -> io::Result<()> {
    for limit in [0, 11, 65_508, usize::MAX] {
        assert!(
            matches!(MediaRoute::bind(local(), limit), Err(e) if e.kind()==ErrorKind::InvalidInput)
        );
    }
    let mut sender = MediaRoute::bind(local(), 1200)?;
    let mut receiver = MediaRoute::bind(local(), 64)?;
    sender.connect(receiver.local_addr()?)?;
    receiver.connect(sender.local_addr()?)?;
    assert!(receiver.receive()?.is_none());
    for data in [&[0; 11][..], &[0; 65]] {
        assert_eq!(
            receiver.send(data).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }
    assert!(sender.receive()?.is_none());
    for len in [65, 1200] {
        sender.send(&vec![0; len])?;
        // Windows may surface WSAEMSGSIZE when the receive buffer overflows.
        let error = next(&mut receiver).unwrap_err();
        assert!(
            error.kind() == ErrorKind::InvalidData
                || (cfg!(windows) && error.raw_os_error() == Some(10040))
        );
    }
    let mut rtp = [0; 64];
    rtp[0] = 0x80;
    rtp[1] = 111;
    sender.send(&rtp)?;
    assert_eq!(next(&mut receiver)?, rtp);
    receiver.send(&rtp)?;
    assert_eq!(next(&mut sender)?, rtp);
    Ok(())
}

#[cfg(feature = "srtp")]
#[test]
fn duplex_opus_srtp_over_loopback() -> slimcore_core::media::MediaResult<()> {
    use slimcore_core::voice::{
        FRAME, Uplink,
        network::{MAX_DATAGRAM, RtpConfig, RtpTransport, SrtpKey},
    };
    let transport = |local: u8, remote: u8| {
        RtpTransport::aes128_gcm(
            RtpConfig {
                payload_type: 111,
                local_ssrc: local.into(),
                remote_ssrc: remote.into(),
                sequence: 1,
                timestamp: 0,
            },
            SrtpKey {
                key: &[local; 16],
                salt: &[0; 12],
            },
            SrtpKey {
                key: &[remote; 16],
                salt: &[0; 12],
            },
        )
    };
    let (mut a, mut b) = MediaRoute::pair(MAX_DATAGRAM)?;
    let mut left = transport(1, 2)?;
    let mut right = transport(2, 1)?;
    Uplink::new()?.encode(&[0; FRAME], |frame| {
        let expected = frame.bytes.clone();
        a.send(&left.send(frame)?)?;
        assert_eq!(
            right
                .receive(&next(&mut b)?, Duration::ZERO)?
                .unwrap()
                .bytes,
            expected
        );
        Ok(())
    })?;
    Uplink::new()?.encode(&[1; FRAME], |frame| {
        let wire = right.send(frame)?;
        b.send(&wire)?;
        assert!(left.receive(&next(&mut a)?, Duration::ZERO)?.is_some());
        b.send(&wire)?;
        assert!(left.receive(&next(&mut a)?, Duration::ZERO).is_err());
        Ok(())
    })?;
    assert_eq!(left.stats().received, 1);
    assert_eq!(right.stats().received, 1);
    assert_eq!(left.stats().rejected, 1);
    Ok(())
}
