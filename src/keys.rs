#[derive(Debug, PartialEq)]
pub enum Action {
    /// 原样转发给串口
    Forward(Vec<u8>),
    Quit,
    Help,
    ToggleLog,
    Bell,
}

/// 字节级 Escape 状态机。
///
/// 不依赖 stdin 的读取分块：前缀键和后续命令键可以落在不同 read 里，
/// 二进制数据中的前缀字节按 screen/minicom 的规则需要连按两次才能发送。
pub struct KeyStateMachine {
    escape: Option<u8>,
    pending: bool,
}

impl KeyStateMachine {
    pub fn new(escape: Option<u8>) -> Self {
        Self {
            escape,
            pending: false,
        }
    }

    pub fn feed(&mut self, input: &[u8]) -> Vec<Action> {
        let mut actions = Vec::new();
        let mut forward = Vec::new();

        for &byte in input {
            if !self.pending {
                if Some(byte) == self.escape {
                    self.pending = true;
                } else {
                    forward.push(byte);
                }
                continue;
            }

            self.pending = false;

            if Some(byte) == self.escape {
                // 连按两次前缀 -> 发送字面量
                forward.push(byte);
                continue;
            }

            flush(&mut forward, &mut actions);
            match byte {
                b'q' | b'x' => actions.push(Action::Quit),
                b'?' => actions.push(Action::Help),
                b'l' => actions.push(Action::ToggleLog),
                _ => actions.push(Action::Bell),
            }
        }

        flush(&mut forward, &mut actions);
        actions
    }
}

fn flush(forward: &mut Vec<u8>, actions: &mut Vec<Action>) {
    if !forward.is_empty() {
        actions.push(Action::Forward(std::mem::take(forward)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_plain_bytes_through() {
        let mut keys = KeyStateMachine::new(Some(0x01));
        assert_eq!(
            keys.feed(b"abc"),
            vec![Action::Forward(b"abc".to_vec())]
        );
    }

    #[test]
    fn detects_quit_across_chunks() {
        let mut keys = KeyStateMachine::new(Some(0x01));
        assert!(keys.feed(&[0x01]).is_empty());
        assert_eq!(keys.feed(b"q"), vec![Action::Quit]);
    }

    #[test]
    fn double_escape_sends_literal() {
        let mut keys = KeyStateMachine::new(Some(0x01));
        assert_eq!(
            keys.feed(&[0x01, 0x01, b'a']),
            vec![Action::Forward(vec![0x01, b'a'])]
        );
    }

    #[test]
    fn bytes_before_command_are_flushed_first() {
        let mut keys = KeyStateMachine::new(Some(0x01));
        assert_eq!(
            keys.feed(&[b'a', 0x01, b'q']),
            vec![Action::Forward(b"a".to_vec()), Action::Quit]
        );
    }

    #[test]
    fn unknown_key_rings_bell() {
        let mut keys = KeyStateMachine::new(Some(0x01));
        assert_eq!(keys.feed(&[0x01, b'z']), vec![Action::Bell]);
    }

    #[test]
    fn no_escape_forwards_everything() {
        let mut keys = KeyStateMachine::new(None);
        assert_eq!(
            keys.feed(&[0x01, b'q']),
            vec![Action::Forward(vec![0x01, b'q'])]
        );
    }
}
