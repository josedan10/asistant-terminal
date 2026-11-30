//! Bounded scrollback for a PTY session (R7): capped by bytes and by lines; the oldest output
//! is dropped first.

use std::collections::VecDeque;

#[derive(Debug)]
pub struct Ring {
    buf: VecDeque<u8>,
    max_bytes: usize,
    max_lines: usize,
    newlines: usize,
}

impl Ring {
    pub fn new(max_bytes: usize, max_lines: usize) -> Self {
        assert!(max_bytes > 0 && max_lines > 0);
        Self {
            buf: VecDeque::new(),
            max_bytes,
            max_lines,
            newlines: 0,
        }
    }

    pub fn push(&mut self, data: &[u8]) {
        // Only the tail of an oversize chunk can ever survive.
        let data = &data[data.len().saturating_sub(self.max_bytes)..];
        self.newlines += data.iter().filter(|b| **b == b'\n').count();
        self.buf.extend(data);
        let excess = self.buf.len().saturating_sub(self.max_bytes);
        self.drop_front(excess);
        // Keep at most `max_lines` complete lines plus the current partial line.
        while self.newlines > self.max_lines {
            let Some(nl) = self.buf.iter().position(|b| *b == b'\n') else {
                break;
            };
            self.drop_front(nl + 1);
        }
    }

    fn drop_front(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        let removed = self.buf.drain(..n).filter(|b| *b == b'\n').count();
        self.newlines -= removed;
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn snapshot(&self) -> Vec<u8> {
        self.buf.iter().copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn keeps_everything_under_the_caps() {
        let mut r = Ring::new(64, 10);
        r.push(b"a\nb\n");
        r.push(b"c");
        assert_eq!(r.snapshot(), b"a\nb\nc");
    }

    #[test]
    fn drops_oldest_bytes_over_the_byte_cap() {
        let mut r = Ring::new(4, 100);
        r.push(b"abc");
        r.push(b"def");
        assert_eq!(r.snapshot(), b"cdef");
        r.push(b"0123456789");
        assert_eq!(r.snapshot(), b"6789");
    }

    #[test]
    fn drops_whole_oldest_lines_over_the_line_cap() {
        let mut r = Ring::new(1024, 2);
        r.push(b"one\ntwo\nthree\nfour");
        assert_eq!(r.snapshot(), b"two\nthree\nfour");
    }

    proptest! {
        #[test]
        fn caps_always_hold_and_the_tail_is_kept(
            chunks in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..40), 0..40),
            max_bytes in 1usize..64,
            max_lines in 1usize..8,
        ) {
            let mut r = Ring::new(max_bytes, max_lines);
            let mut all = Vec::new();
            for c in &chunks {
                r.push(c);
                all.extend_from_slice(c);
            }
            let snap = r.snapshot();
            prop_assert!(snap.len() <= max_bytes);
            prop_assert!(snap.iter().filter(|b| **b == b'\n').count() <= max_lines);
            prop_assert!(all.ends_with(&snap), "the ring holds a suffix of the output");
        }
    }
}
