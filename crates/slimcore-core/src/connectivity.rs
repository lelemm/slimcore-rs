//! Nonblocking UDP for a single application-approved media peer.
//!
//! The caller selects the route, authenticates media (e.g. with SRTP), and
//! schedules bounded work per tick. UDP connection alone proves neither peer
//! identity nor reachability. No signaling, ICE or relay discovery happens here.

use std::{
    io::{self, ErrorKind},
    net::{Ipv4Addr, SocketAddr, UdpSocket},
};

/// A bound socket becomes active once and closes permanently on close or drop.
/// Create a new route when the selected peer changes.
pub struct MediaRoute {
    state: State,
    buffer: Box<[u8]>,
}

enum State {
    Bound(UdpSocket),
    Active(UdpSocket, SocketAddr),
    Closed,
}

impl MediaRoute {
    /// Bind a numeric local address (port zero requests an ephemeral port).
    /// Use the media profile's maximum wire length, including protection.
    pub fn bind(local: SocketAddr, max_datagram: usize) -> io::Result<Self> {
        Self::from_socket(UdpSocket::bind(local)?, max_datagram, None)
    }

    /// Reuse a dedicated connected socket after key negotiation. The caller
    /// approves its current peer and relinquishes all other socket handles.
    pub fn from_connected(socket: UdpSocket, max_datagram: usize) -> io::Result<Self> {
        let peer = socket.peer_addr()?;
        Self::validate_peer(socket.local_addr()?, peer)?;
        Self::from_socket(socket, max_datagram, Some(peer))
    }

    fn from_socket(
        socket: UdpSocket,
        max_datagram: usize,
        peer: Option<SocketAddr>,
    ) -> io::Result<Self> {
        // Fixed RTP header through maximum UDP payload on IPv4.
        if !(12..=65_507).contains(&max_datagram) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "invalid RTP size limit",
            ));
        }
        socket.set_nonblocking(true)?;
        Ok(Self {
            state: match peer {
                Some(addr) => State::Active(socket, addr),
                None => State::Bound(socket),
            },
            // One extra byte detects datagrams truncated by recv_from.
            buffer: vec![0; max_datagram + 1].into_boxed_slice(),
        })
    }

    /// Two active loopback endpoints for local integration.
    pub fn pair(max_datagram: usize) -> io::Result<(Self, Self)> {
        let local = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let mut a = Self::bind(local, max_datagram)?;
        let mut b = Self::bind(local, max_datagram)?;
        a.connect(b.local_addr()?)?;
        b.connect(a.local_addr()?)?;
        Ok((a, b))
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        match &self.state {
            State::Bound(socket) | State::Active(socket, _) => socket.local_addr(),
            State::Closed => Err(ErrorKind::NotConnected.into()),
        }
    }

    fn validate_peer(local: SocketAddr, approved_peer: SocketAddr) -> io::Result<()> {
        let ip = approved_peer.ip().to_canonical();
        if approved_peer.port() == 0
            || ip.is_unspecified()
            || ip.is_multicast()
            || ip == Ipv4Addr::BROADCAST
            || local.is_ipv4() != approved_peer.is_ipv4()
            || local == approved_peer
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "invalid media peer",
            ));
        }
        Ok(())
    }

    /// Pin the destination and inbound source to the peer approved by the
    /// application. A socket-level connection error closes the route.
    pub fn connect(&mut self, approved_peer: SocketAddr) -> io::Result<()> {
        let local = self.local_addr()?;
        if matches!(self.state, State::Active(..)) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        Self::validate_peer(local, approved_peer)?;
        let State::Bound(socket) = std::mem::replace(&mut self.state, State::Closed) else {
            unreachable!()
        };
        socket.connect(approved_peer)?;
        self.state = State::Active(socket, approved_peer);
        Ok(())
    }

    /// Attempt one complete datagram. Backpressure returns WouldBlock without
    /// buffering or retrying the packet.
    pub fn send(&self, data: &[u8]) -> io::Result<()> {
        let State::Active(socket, _) = &self.state else {
            return Err(ErrorKind::NotConnected.into());
        };
        if !(12..self.buffer.len()).contains(&data.len()) {
            return Err(io::Error::new(ErrorKind::InvalidInput, "invalid RTP size"));
        }
        if socket.send(data)? != data.len() {
            return Err(ErrorKind::WriteZero.into());
        }
        Ok(())
    }

    /// Poll once. None indicates an empty socket or a discarded foreign
    /// datagram. Authenticate and parse the returned bytes before playout.
    pub fn receive(&mut self) -> io::Result<Option<&[u8]>> {
        let State::Active(socket, peer) = &self.state else {
            return Err(ErrorKind::NotConnected.into());
        };
        match socket.recv_from(&mut self.buffer) {
            // Packets queued before connect may still be delivered.
            Ok((_, source)) if source != *peer => Ok(None),
            Ok((len, _)) if (12..self.buffer.len()).contains(&len) => Ok(Some(&self.buffer[..len])),
            Ok(_) => Err(io::Error::new(ErrorKind::InvalidData, "invalid RTP size")),
            Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn close(&mut self) {
        self.state = State::Closed;
    }
}
