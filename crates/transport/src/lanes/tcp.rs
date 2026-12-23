//! Remote TCP lane.
//!
//! Uses the exact same length-prefixed framing and nonblocking split contract
//! as `UnixTransport`, enabling simple `scheme://host:port` remote connections
//! before TLS/QUIC authentication is wired.
use std::{
    io,
    net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs},
    os::fd::{AsRawFd, RawFd},
    time::Duration,
};

use super::stream::StreamTransport;
use crate::transport::TransportError;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// A connected TCP lane.
pub type TcpTransport = StreamTransport<TcpStream>;

/// A listening TCP socket that hands out connected lanes.
#[derive(Debug)]
pub struct TcpAcceptor {
    listener: TcpListener,
}

impl TcpAcceptor {
    /// Bind `address` and start accepting TCP connections.
    pub fn bind(address: impl ToSocketAddrs) -> io::Result<Self> {
        let listener = TcpListener::bind(address)?;
        Ok(Self { listener })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub fn accept(&self) -> io::Result<TcpTransport> {
        self.listener
            .accept()
            .and_then(|(stream, _)| connected(stream))
    }

    pub fn try_accept(&self) -> io::Result<Option<TcpTransport>> {
        match self.listener.accept() {
            Ok((stream, _)) => connected(stream).map(Some),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.listener.set_nonblocking(nonblocking)
    }
}

impl AsRawFd for TcpAcceptor {
    fn as_raw_fd(&self) -> RawFd {
        self.listener.as_raw_fd()
    }
}

fn connected(stream: TcpStream) -> io::Result<TcpTransport> {
    stream.set_nonblocking(false)?;
    let _ = stream.set_nodelay(true);
    Ok(TcpTransport::from_stream(stream))
}

/// Connect to a remote TCP daemon endpoint with a bounded dial timeout.
pub fn connect_tcp(host: &str, port: u16) -> Result<TcpTransport, TransportError> {
    let addresses: Vec<SocketAddr> = (host, port).to_socket_addrs()?.collect();
    if addresses.is_empty() {
        return Err(TransportError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("no socket address resolved for {host}:{port}"),
        )));
    }
    let mut last_error = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(stream) => return connected(stream).map_err(TransportError::Io),
            Err(error) => last_error = Some(error),
        }
    }
    Err(TransportError::Io(last_error.unwrap_or_else(|| {
        io::Error::new(io::ErrorKind::ConnectionRefused, "TCP connection failed")
    })))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use octarium_protocol::{ChannelId, FrameKind, Limits, encode};

    use super::{TcpAcceptor, connect_tcp};
    use crate::{lane::DuplexTransport, transport::Transport};

    #[test]
    fn tcp_acceptor_and_client_move_frames_and_split_lanes() {
        let acceptor = TcpAcceptor::bind("127.0.0.1:0").expect("bind loopback");
        let port = acceptor.local_addr().unwrap().port();
        let mut client = connect_tcp("127.0.0.1", port).expect("connect tcp");
        let mut server = acceptor.accept().expect("accept tcp");

        let frame =
            encode(FrameKind::Ping, ChannelId::CONTROL, &(), &Limits::default()).expect("frame");
        client.send(&frame).expect("send");
        assert_eq!(server.receive().expect("recv"), frame);

        let mut client_lane = client.into_lane(Duration::from_secs(2)).expect("split");
        let mut server_lane = server.into_lane(Duration::from_secs(2)).expect("split");
        client_lane.send(&frame).expect("split send");
        assert_eq!(server_lane.receive().expect("split recv"), frame);
    }
}
