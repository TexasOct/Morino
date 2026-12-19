//! Preserve original write boundaries through partial, nonblocking PTY writes.
use std::collections::VecDeque;

use octarium_protocol::InputResult;

pub(crate) struct WriteCompletion(Option<Box<dyn FnOnce(InputResult) + Send>>);
impl WriteCompletion {
    pub(crate) fn new(done: impl FnOnce(InputResult) + Send + 'static) -> Self {
        Self(Some(Box::new(done)))
    }
    pub(crate) fn finish(mut self, result: InputResult) {
        if let Some(done) = self.0.take() {
            done(result);
        }
    }
}

impl Drop for WriteCompletion {
    fn drop(&mut self) {
        // Close, startup failure, fatal write, and unwind all settle the original
        // operation. Some bytes may have reached the PTY: never retry Failed.
        if let Some(done) = self.0.take() {
            done(InputResult::Failed);
        }
    }
}

pub(super) struct Write {
    bytes: Vec<u8>,
    offset: usize,
    completion: Option<WriteCompletion>,
}
impl Write {
    pub(super) fn new(bytes: Vec<u8>, completion: Option<WriteCompletion>) -> Self {
        Self {
            bytes,
            offset: 0,
            completion,
        }
    }
    pub(super) fn reject(mut self) {
        if let Some(completion) = self.completion.take() {
            completion.finish(InputResult::NotAdmitted);
        }
    }
    pub(super) fn take_bytes_and_finish(mut self) -> (Vec<u8>, Option<WriteCompletion>) {
        let bytes = std::mem::take(&mut self.bytes);
        let completion = self.completion.take();
        (bytes, completion)
    }
}

#[derive(Default)]
pub(super) struct Pending {
    queue: VecDeque<Write>,
    bytes: usize,
}
impl Pending {
    pub(super) fn push(&mut self, write: Write) {
        self.bytes += write.bytes.len();
        self.queue.push_back(write);
    }
    pub(super) fn len(&self) -> usize {
        self.bytes
    }
    pub(super) fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
    pub(super) fn front(&self) -> &[u8] {
        self.queue
            .front()
            .map_or(&[], |write| &write.bytes[write.offset..])
    }
    pub(super) fn advance(&mut self, count: usize) {
        let write = self.queue.front_mut().expect("pending PTY write");
        assert!(count <= write.bytes.len() - write.offset);
        write.offset += count;
        self.bytes -= count;
        if write.offset == write.bytes.len() {
            let mut write = self.queue.pop_front().expect("completed PTY write");
            if let Some(completion) = write.completion.take() {
                completion.finish(InputResult::Written);
            }
        }
    }
    pub(super) fn clear(&mut self) {
        self.queue.clear();
        self.bytes = 0;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn original_write_finishes_only_after_all_partial_writes() {
        let (send, receive) = mpsc::channel();
        let mut pending = Pending::default();
        pending.push(Write::new(
            vec![1, 2, 3],
            Some(WriteCompletion::new(move |r| {
                let _ = send.send(r);
            })),
        ));
        pending.advance(2);
        assert_eq!(pending.front(), &[3]);
        assert_eq!(pending.len(), 1);
        assert!(receive.try_recv().is_err());
        pending.advance(1);
        assert_eq!(receive.recv().unwrap(), InputResult::Written);
        assert!(pending.is_empty());
    }

    #[test]
    fn rejected_and_partially_written_operations_have_distinct_results() {
        for admitted in [false, true] {
            let (send, receive) = mpsc::channel();
            let write = Write::new(
                vec![1, 2],
                Some(WriteCompletion::new(move |r| {
                    let _ = send.send(r);
                })),
            );
            if admitted {
                let mut pending = Pending::default();
                pending.push(write);
                pending.advance(1);
                pending.clear();
            } else {
                write.reject();
            }
            assert_eq!(
                receive.recv().unwrap(),
                if admitted {
                    InputResult::Failed
                } else {
                    InputResult::NotAdmitted
                }
            );
            assert!(receive.try_recv().is_err());
        }
    }
}
