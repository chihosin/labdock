// A PTY read can split either a UTF-8 character or a terminal escape sequence.
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};
#[derive(Debug, PartialEq)]
pub(super) enum Key {
    Text(char),
    Up,
    Down,
    Next,
    Previous,
    Home,
    End,
    PageUp,
    PageDown,
    Start,
    Escape,
}
#[derive(Default)]
pub(super) struct Input {
    bytes: VecDeque<u8>,
    escape: Option<Instant>,
}
impl Input {
    pub fn feed(&mut self, bytes: &[u8]) {
        self.bytes.extend(bytes)
    }
    pub fn next(&mut self) -> Option<Key> {
        loop {
            let b = *self.bytes.front()?;
            if b == 27 {
                let start = *self.escape.get_or_insert_with(Instant::now);
                let seq = matches!(self.bytes.get(1), Some(b'[' | b'O'));
                if seq
                    && let Some(last) = self
                        .bytes
                        .iter()
                        .enumerate()
                        .skip(2)
                        .find_map(|(i, b)| (0x40..=0x7e).contains(b).then_some(i))
                {
                    self.escape = None;
                    let bytes: Vec<_> = self.bytes.drain(..=last).collect();
                    return Some(match &bytes[2..] {
                        b"A" => Key::Up,
                        b"B" => Key::Down,
                        b"C" => Key::Next,
                        b"D" | b"Z" => Key::Previous,
                        b"H" | b"1~" => Key::Home,
                        b"F" | b"4~" => Key::End,
                        b"5~" => Key::PageUp,
                        b"6~" => Key::PageDown,
                        b"13;5u" | b"27;5;13~" => Key::Start,
                        _ => continue,
                    });
                }
                if (self.bytes.len() == 1 || seq) && start.elapsed() < Duration::from_millis(60) {
                    return None;
                }
                self.escape = None;
                if seq {
                    self.bytes.clear();
                    return None;
                }
                self.bytes.pop_front();
                return Some(Key::Escape);
            }
            let n = match b {
                0..=127 => 1,
                194..=223 => 2,
                224..=239 => 3,
                240..=244 => 4,
                _ => {
                    self.bytes.pop_front();
                    continue;
                }
            };
            let size = self.bytes.len().min(n);
            let s = match std::str::from_utf8(&self.bytes.make_contiguous()[..size]) {
                Ok(s) => s,
                Err(e) if e.error_len().is_none() => return None,
                Err(_) => {
                    self.bytes.pop_front();
                    continue;
                }
            };
            let ch = s.chars().next()?;
            self.bytes.drain(..n);
            return Some(Key::Text(ch));
        }
    }
}

#[test]
fn split_reads_and_unknown_sequences() {
    let mut input = Input::default();
    input.feed(&[0xf0, 3]);
    assert_eq!(input.next(), Some(Key::Text('\x03')));
    input.feed(&[0xe6]);
    assert_eq!(input.next(), None);
    input.feed(&[0xb5, 0x8b, 27, b'[']);
    assert_eq!(input.next(), Some(Key::Text('测')));
    assert_eq!(input.next(), None);
    input.feed(b"B\x1b[200~\x1b[13;5u");
    assert_eq!(input.next(), Some(Key::Down));
    assert_eq!(input.next(), Some(Key::Start));
}
