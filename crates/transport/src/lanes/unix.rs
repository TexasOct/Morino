//! Local Unix-domain lane.
//!
//! The local deployment binds a socket in a per-user directory with mode `0600`;
//! a client on the same machine connects to that path. Framing and limits stay in
//! [`super::stream::StreamTransport`] and `octarium-protocol`.
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::{
        fd::AsRawFd,
        unix::{
            fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            net::{UnixListener as StdListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
};

use super::stream::StreamTransport;

/// A connected Unix-domain lane.
pub type UnixTransport = StreamTransport<UnixStream>;

/// A listening Unix-domain socket that hands out connected lanes.
#[derive(Debug)]
pub struct UnixAcceptor {
    listener: StdListener,
    path: PathBuf,
    inode: (u64, u64),
}

// Serialize cooperative bind/cleanup without unlinking the lock inode. A PID
// file is never evidence of ownership, and arbitrary path contents are not stale
// sockets. Keep this transport-local: business and management remain separate.
fn endpoint_lock(path: &Path) -> io::Result<File> {
    let lock = path.with_extension("bind.lock");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&lock)?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != nix::unistd::geteuid().as_raw()
        || metadata.nlink() != 1
        || metadata.mode() & 0o022 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unsafe socket bind lock",
        ));
    }
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "socket bind/cleanup is already in progress",
            ));
        }
        Err(std::fs::TryLockError::Error(error)) => return Err(error),
    }
    let named = fs::symlink_metadata(lock)?;
    if (named.dev(), named.ino()) != (metadata.dev(), metadata.ino()) {
        return Err(io::Error::other("socket lock path changed"));
    }
    Ok(file)
}

impl UnixAcceptor {
    /// Bind `path` (mode `0600`) and start accepting.
    ///
    /// A stale socket from a previous run is replaced only when nothing answers
    /// on it; an active listener surfaces `AddrInUse` instead of being stolen.
    pub fn bind(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let _lock = endpoint_lock(&path)?;
        match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if !metadata.file_type().is_socket()
                    || metadata.uid() != nix::unistd::geteuid().as_raw()
                {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "refusing to replace a non-owned socket path",
                    ));
                }
                match UnixStream::connect(&path) {
                    Ok(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            format!("{} is already accepting connections", path.display()),
                        ));
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                        ) =>
                    {
                        let current = fs::symlink_metadata(&path)?;
                        if (current.dev(), current.ino()) != (metadata.dev(), metadata.ino()) {
                            return Err(io::Error::other(
                                "socket changed during stale-endpoint inspection",
                            ));
                        }
                        fs::remove_file(&path)?;
                    }
                    Err(error) => return Err(error),
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let listener = StdListener::bind(&path)?;
        let metadata = fs::symlink_metadata(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        Ok(Self {
            listener,
            path,
            inode: (metadata.dev(), metadata.ino()),
        })
    }

    /// Wait for one client.
    pub fn accept(&self) -> io::Result<UnixTransport> {
        self.listener
            .accept()
            .and_then(|(stream, _)| connected(stream))
    }

    /// Accept a waiting client, or `Ok(None)` when none has connected.
    ///
    /// Only meaningful on a listener switched with [`Self::set_nonblocking`].
    pub fn try_accept(&self) -> io::Result<Option<UnixTransport>> {
        match self.listener.accept() {
            Ok((stream, _)) => connected(stream).map(Some),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Switch the listener between blocking and polling accepts.
    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.listener.set_nonblocking(nonblocking)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl AsRawFd for UnixAcceptor {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        self.listener.as_raw_fd()
    }
}

impl Drop for UnixAcceptor {
    fn drop(&mut self) {
        let Ok(_lock) = endpoint_lock(&self.path) else {
            return;
        };
        if fs::symlink_metadata(&self.path).is_ok_and(|metadata| {
            metadata.file_type().is_socket() && (metadata.dev(), metadata.ino()) == self.inode
        }) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// An accepted stream always blocks, even when the listener polls.
///
/// BSD-derived systems make an accepted socket inherit the listener's
/// non-blocking flag, which would turn every frame read into `WouldBlock`.
fn connected(stream: UnixStream) -> io::Result<UnixTransport> {
    stream.set_nonblocking(false)?;
    Ok(UnixTransport::from_stream(stream))
}

/// Connect to a listening lane.
pub fn connect(path: impl AsRef<Path>) -> io::Result<UnixTransport> {
    UnixStream::connect(path).map(UnixTransport::from_stream)
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::Shutdown,
        os::unix::{fs::PermissionsExt, net::UnixStream},
        path::PathBuf,
        sync::atomic::{AtomicU32, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    use octarium_protocol::{ChannelId, FrameKind, Limits, encode};

    use super::{UnixAcceptor, UnixTransport, connect};
    use crate::{
        lane::{DuplexTransport, FrameLane},
        transport::{Transport, TransportError, send_frame, send_frame_interruptible},
    };

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn socket_path() -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("a system clock after the epoch")
            .as_nanos();
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "octarium-unix-{}-{stamp}-{unique}.sock",
            std::process::id()
        ))
    }

    fn ping() -> Vec<u8> {
        encode(FrameKind::Ping, ChannelId::CONTROL, &(), &Limits::default()).expect("a valid frame")
    }

    #[test]
    fn a_paired_lane_moves_a_frame() {
        let (left, right) = UnixStream::pair().expect("a socket pair");
        let mut left = UnixTransport::from_stream(left);
        let mut right = UnixTransport::from_stream(right);

        let frame = ping();
        left.send(&frame).expect("the frame");
        assert_eq!(right.receive().expect("the frame"), frame);
    }

    #[test]
    fn the_acceptor_binds_a_private_socket_and_serves_a_frame() {
        let path = socket_path();
        let acceptor = UnixAcceptor::bind(&path).expect("the socket");
        let mode = std::fs::metadata(&path)
            .expect("the socket file")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "the socket must stay user only");

        let mut client = connect(&path).expect("the connection");
        let mut server = acceptor.accept().expect("the accepted lane");

        let frame = ping();
        client.send(&frame).expect("the frame");
        assert_eq!(server.receive().expect("the frame"), frame);
    }

    #[test]
    fn a_stale_socket_file_is_replaced_and_a_live_one_is_refused() {
        let path = socket_path();
        drop(std::os::unix::net::UnixListener::bind(&path).expect("a stale socket"));
        let acceptor = UnixAcceptor::bind(&path).expect("a stale socket is replaced");

        let refused = UnixAcceptor::bind(&path);
        assert!(matches!(refused, Err(error) if error.kind() == std::io::ErrorKind::AddrInUse));
        drop(acceptor);
        assert!(!path.exists(), "dropping the acceptor removes its socket");
    }

    #[test]
    fn regular_files_and_symlinks_are_never_removed_to_bind_a_socket() {
        let path = socket_path();
        std::fs::write(&path, b"keep").unwrap();
        assert!(UnixAcceptor::bind(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"keep");
        let alias = socket_path();
        std::os::unix::fs::symlink(&path, &alias).unwrap();
        assert!(UnixAcceptor::bind(&alias).is_err());
        assert!(
            std::fs::symlink_metadata(&alias)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        std::fs::remove_file(alias).unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn dropping_an_old_listener_does_not_remove_a_new_incarnation() {
        let path = socket_path();
        let old = UnixAcceptor::bind(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let replacement = UnixAcceptor::bind(&path).unwrap();
        drop(old);
        assert!(
            path.exists(),
            "old cleanup must not remove a different inode"
        );
        assert!(connect(&path).is_ok());
        drop(replacement);
    }

    #[test]
    fn an_empty_lane_is_closed() {
        let (left, right) = UnixStream::pair().expect("a socket pair");
        let mut reader = UnixTransport::from_stream(right);
        left.shutdown(Shutdown::Write).expect("the half close");

        let closed = reader.receive();
        assert!(
            matches!(closed, Err(TransportError::Closed)),
            "unexpected result: {closed:?}"
        );
    }

    #[test]
    fn a_frame_truncated_mid_header_is_a_malformed_lane() {
        let (left, right) = UnixStream::pair().expect("a socket pair");
        let mut reader = UnixTransport::from_stream(right);
        let mut writer = left;
        writer.write_all(&[0_u8; 4]).expect("a partial header");
        writer.shutdown(Shutdown::Write).expect("the half close");

        let truncated = reader.receive();
        assert!(
            matches!(
                truncated,
                Err(TransportError::Io(ref error))
                    if error.kind() == std::io::ErrorKind::InvalidData
            ),
            "unexpected result: {truncated:?}"
        );
    }

    #[test]
    fn splitting_keeps_partial_input_only_on_the_reader() {
        let (mut peer, stream) = UnixStream::pair().unwrap();
        let mut transport = UnixTransport::from_stream(stream);
        let frame = ping();
        peer.write_all(&frame[..4]).unwrap();
        assert!(matches!(
            transport.receive_timeout(std::time::Duration::from_millis(20)),
            Err(TransportError::Timeout)
        ));
        let mut lane = transport
            .into_lane(std::time::Duration::from_secs(1))
            .unwrap();
        lane.writer.send(&frame).unwrap();
        let mut peer = UnixTransport::from_stream(peer);
        assert_eq!(peer.receive().unwrap(), frame);
        peer.stream.write_all(&frame[4..]).unwrap();
        assert_eq!(lane.reader.receive().unwrap(), frame);
        lane.cancel.shutdown().unwrap();
        assert!(matches!(lane.reader.receive(), Err(TransportError::Closed)));
    }

    #[test]
    fn cancellation_wakes_a_blocked_unix_reader_without_the_writer() {
        let (_peer, stream) = UnixStream::pair().unwrap();
        let mut lane = UnixTransport::from_stream(stream)
            .into_lane(std::time::Duration::from_secs(1))
            .unwrap();
        let (done, result) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || done.send(lane.reader.receive()).unwrap());
        lane.cancel.shutdown().unwrap();
        assert!(matches!(
            result
                .recv_timeout(std::time::Duration::from_secs(1))
                .unwrap(),
            Err(TransportError::Closed)
        ));
        reader.join().unwrap();
    }

    fn saturated_lane(timeout: std::time::Duration) -> (UnixStream, FrameLane) {
        let (mut stream, peer) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        let bytes = [0_u8; 8192];
        let mut filled = 0;
        loop {
            match stream.write(&bytes) {
                Ok(count) => {
                    assert!(count > 0);
                    filled += count;
                    assert!(filled <= 32 << 20, "unexpectedly unbounded socket buffer");
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => panic!("fill socket buffer: {error}"),
            }
        }
        stream.set_nonblocking(false).unwrap();
        let lane = UnixTransport::from_stream(stream)
            .into_lane(timeout)
            .unwrap();
        (peer, lane)
    }

    #[test]
    fn native_splitting_installs_a_real_write_deadline() {
        let (_peer, mut lane) = saturated_lane(std::time::Duration::from_millis(50));
        let started = std::time::Instant::now();
        let result = lane.writer.send(&[0_u8; 64 << 10]);
        assert!(matches!(
            result,
            Err(TransportError::WriteTimeout { written: 0, .. })
        ));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        lane.cancel.shutdown().unwrap();
    }

    #[test]
    fn independent_cancellation_wakes_both_a_blocked_reader_and_writer() {
        let (_peer, mut lane) = saturated_lane(std::time::Duration::from_secs(5));
        let (done, results) = std::sync::mpsc::channel();
        let read_done = done.clone();
        let reader = std::thread::spawn(move || {
            read_done.send(lane.reader.receive().is_err()).unwrap();
        });
        let writer = std::thread::spawn(move || {
            done.send(lane.writer.send(&[0_u8; 64 << 10]).is_err())
                .unwrap();
        });
        assert!(matches!(
            results.recv_timeout(std::time::Duration::from_millis(20)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));
        lane.cancel.shutdown().unwrap();
        for _ in 0..2 {
            assert!(
                results
                    .recv_timeout(std::time::Duration::from_secs(1))
                    .unwrap()
            );
        }
        reader.join().unwrap();
        writer.join().unwrap();
    }

    #[test]
    fn a_read_timeout_does_not_consume_a_partial_frame() {
        let (left, right) = UnixStream::pair().expect("a socket pair");
        let mut reader = UnixTransport::from_stream(right);
        let mut writer = left;
        writer.write_all(&[0_u8; 4]).expect("a partial header");

        let timed_out = reader.receive_timeout(std::time::Duration::from_millis(20));
        assert!(
            matches!(timed_out, Err(TransportError::Timeout)),
            "unexpected result: {timed_out:?}"
        );

        writer.shutdown(Shutdown::Write).expect("the half close");
        let truncated = reader.receive();
        assert!(
            matches!(
                truncated,
                Err(TransportError::Io(ref error))
                    if error.kind() == std::io::ErrorKind::InvalidData
            ),
            "the partial header must still be there: {truncated:?}"
        );
    }

    #[test]
    fn nonblocking_send_reports_backpressure_without_a_timeout_error() {
        let (_peer, mut lane) = saturated_lane(std::time::Duration::from_millis(50));
        let frame = [0_u8; 64 << 10];
        let started = std::time::Instant::now();
        assert!(matches!(
            lane.writer.send_from(&frame, 0),
            Err(TransportError::Backpressure)
        ));
        assert!(started.elapsed() < std::time::Duration::from_millis(500));
        lane.cancel.shutdown().unwrap();
    }

    #[test]
    fn send_frame_times_out_with_the_partial_write_offset() {
        use std::time::{Duration, Instant};

        let (stream, mut peer) = UnixStream::pair().unwrap();
        let mut lane = UnixTransport::from_stream(stream)
            .into_lane(Duration::from_secs(5))
            .unwrap();
        let frame = vec![7_u8; 8 << 20];
        let started = Instant::now();
        let result = send_frame(lane.writer.as_mut(), &frame, Duration::from_millis(50));
        let Err(TransportError::WriteTimeout { written, total }) = result else {
            panic!("expected a write timeout, got {result:?}");
        };
        assert_eq!(total, frame.len());
        assert!(written > 0 && written < total);
        assert!(started.elapsed() < Duration::from_secs(2));
        lane.cancel.shutdown().unwrap();
        let mut received = Vec::new();
        peer.read_to_end(&mut received).unwrap();
        assert_eq!(received, frame[..written]);
    }

    #[test]
    fn interrupted_frame_stops_at_its_written_prefix() {
        use std::{
            sync::atomic::{AtomicBool, Ordering},
            time::{Duration, Instant},
        };

        let (stream, mut peer) = UnixStream::pair().unwrap();
        let mut lane = UnixTransport::from_stream(stream)
            .into_lane(Duration::from_secs(5))
            .unwrap();
        let frame = vec![7_u8; 8 << 20];
        let cancelled = AtomicBool::new(false);
        let started = Instant::now();
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                let mut first = [0_u8];
                peer.read_exact(&mut first).unwrap();
                cancelled.store(true, Ordering::Release);
                first[0]
            });
            let result = send_frame_interruptible(
                lane.writer.as_mut(),
                &frame,
                Duration::from_secs(5),
                || cancelled.load(Ordering::Acquire),
            );
            lane.cancel.shutdown().unwrap();
            assert!(matches!(result, Err(TransportError::Closed)));
            assert!(started.elapsed() < Duration::from_secs(2));
            assert_eq!(reader.join().unwrap(), frame[0]);
        });
        let mut rest = Vec::new();
        peer.read_to_end(&mut rest).unwrap();
        assert!(rest.len() + 1 < frame.len());
        assert_eq!(rest, frame[1..=rest.len()]);
    }

    #[test]
    fn send_frame_resumes_a_partially_written_frame() {
        let (mut peer, stream) = UnixStream::pair().unwrap();
        let mut lane = UnixTransport::from_stream(stream)
            .into_lane(std::time::Duration::from_secs(1))
            .unwrap();
        let frame = vec![7_u8; 256 << 10];
        let expected = frame.clone();
        let reader = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(30));
            let mut received = vec![0_u8; expected.len()];
            peer.read_exact(&mut received).unwrap();
            assert_eq!(received, expected);
        });
        send_frame(
            lane.writer.as_mut(),
            &frame,
            std::time::Duration::from_secs(2),
        )
        .expect("the complete frame");
        reader.join().unwrap();
        let _ = lane.cancel.shutdown();
    }
}
