//! Bounded nonblocking Unix frames. A peer cannot stall the PTY owner by
//! trickling bytes or keeping its write side open.
use std::{
    io::{ErrorKind, Read},
    os::unix::net::{UnixListener, UnixStream},
    path::Path,
    time::{Duration, Instant},
};

struct Pending {
    stream: UnixStream,
    bytes: Vec<u8>,
    expires: Instant,
}
pub(crate) struct Inbox {
    listener: UnixListener,
    pending: Vec<Pending>,
    limit: usize,
}
impl Inbox {
    pub(crate) fn bind(path: &Path, limit: usize) -> Result<Self, String> {
        let listener = UnixListener::bind(path).map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        Ok(Self {
            listener,
            pending: Vec::new(),
            limit,
        })
    }
    pub(crate) fn drain(&mut self, capacity: usize) -> Vec<Result<(UnixStream, Vec<u8>), ()>> {
        let mut result = Vec::new();
        for _ in self.pending.len()..capacity.min(16) {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if stream.set_nonblocking(true).is_err() {
                        result.push(Err(()));
                        continue;
                    }
                    self.pending.push(Pending {
                        stream,
                        bytes: Vec::new(),
                        expires: Instant::now() + Duration::from_millis(250),
                    });
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => {
                    result.push(Err(()));
                    break;
                }
            }
        }
        let mut index = 0;
        while index < self.pending.len() {
            let pending = &mut self.pending[index];
            let mut complete = None;
            if Instant::now() >= pending.expires {
                complete = Some(false);
            } else {
                // At most two reads per peer per turn, independent of peer speed.
                for _ in 0..2 {
                    let mut buffer = [0u8; 8193];
                    match pending
                        .stream
                        .read(&mut buffer[..(self.limit + 1 - pending.bytes.len()).min(8193)])
                    {
                        Ok(0) => {
                            complete = Some(true);
                            break;
                        }
                        Ok(count) => {
                            pending.bytes.extend_from_slice(&buffer[..count]);
                            if pending.bytes.len() > self.limit {
                                complete = Some(false);
                                break;
                            }
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        Err(_) => {
                            complete = Some(false);
                            break;
                        }
                    }
                }
            }
            if let Some(valid) = complete {
                let pending = self.pending.swap_remove(index);
                result.push(if valid {
                    Ok((pending.stream, pending.bytes))
                } else {
                    Err(())
                });
            } else {
                index += 1;
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use std::{io::Write, net::Shutdown, os::unix::net::UnixStream};

    use super::*;

    #[test]
    fn incomplete_peer_never_blocks_other_frames_and_has_absolute_deadline() {
        let root = tempfile::tempdir().unwrap();
        let socket = root.path().join("events");
        let mut inbox = Inbox::bind(&socket, 8192).unwrap();
        let mut slow = UnixStream::connect(&socket).unwrap();
        slow.write_all(b"{").unwrap();
        assert!(inbox.drain(16).is_empty());
        assert_eq!(inbox.pending.len(), 1);
        let expiry = inbox.pending[0].expires;
        let mut fast = UnixStream::connect(&socket).unwrap();
        fast.write_all(b"{}").unwrap();
        fast.shutdown(Shutdown::Write).unwrap();
        let result = inbox.drain(16);
        assert_eq!(result.len(), 1);
        assert_eq!(result.into_iter().next().unwrap().unwrap().1, b"{}");
        slow.write_all(b" ").unwrap();
        assert!(inbox.drain(16).is_empty());
        assert_eq!(
            inbox.pending[0].expires, expiry,
            "new bytes must not renew a deadline"
        );
        inbox.pending[0].expires = Instant::now();
        assert!(inbox.drain(16)[0].is_err());
        assert!(inbox.pending.is_empty());
    }

    #[test]
    fn oversized_frames_are_refused_without_waiting_for_eof() {
        let root = tempfile::tempdir().unwrap();
        let socket = root.path().join("events");
        let mut inbox = Inbox::bind(&socket, 4096).unwrap();
        let mut peer = UnixStream::connect(&socket).unwrap();
        for _ in 0..16 {
            peer.write_all(&[b'x'; 256]).unwrap();
            assert!(inbox.drain(1).is_empty());
        }
        peer.write_all(b"x").unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        let result = loop {
            let result = inbox.drain(1);
            if !result.is_empty() {
                break result;
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        };
        assert!(result[0].is_err());
        assert!(inbox.pending.is_empty());
    }
}
