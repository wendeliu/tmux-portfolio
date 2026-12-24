//! Passive prompt detection. SSH carries no information about the remote
//! Readline buffer. Only arm on a fresh, recognizable primary prompt.
const TRIGGERS: [&[u8]; 4] = [b"//", b"??", b"\x1b[200~//", b"\x1b[200~??"];

#[derive(Default)]
pub(super) struct Prompt {
    tail: Vec<u8>,
    escape: Vec<u8>,
    alternate: bool,
    pub bracketed: bool,
    editing: bool,
    prefix: Vec<u8>,
}

impl Prompt {
    // Inspect only a small suffix, ignoring colors and OSC window titles.
    // Nothing in this stream is interpreted as a request or copied to Bash.
    pub fn output(&mut self, data: &[u8]) {
        for &byte in data {
            if !self.escape.is_empty() {
                if self.escape.starts_with(b"\x1b]") {
                    if byte == 7 || (byte == b'\\' && self.escape.last() == Some(&27)) {
                        self.escape.clear();
                    } else {
                        self.escape.truncate(2);
                        self.escape.push(byte);
                    }
                    continue;
                }
                self.escape.push(byte);
                if self.escape == b"\x1b]"
                    || (self.escape.starts_with(b"\x1b[")
                        && (self.escape.len() == 2 || !(0x40..=0x7e).contains(&byte))
                        && self.escape.len() < 64)
                {
                    continue;
                }
                match self.escape.as_slice() {
                    b"\x1b[?2004h" => self.bracketed = true,
                    b"\x1b[?2004l" => {
                        self.bracketed = false;
                        self.tail.clear();
                    }
                    b"\x1b[?1049h" | b"\x1b[?1047h" | b"\x1b[?47h" => {
                        self.alternate = true;
                        self.tail.clear();
                    }
                    b"\x1b[?1049l" | b"\x1b[?1047l" | b"\x1b[?47l" => {
                        self.alternate = false;
                        self.tail.clear();
                    }
                    _ => (),
                }
                self.escape.clear();
            } else if byte == 27 {
                self.escape.push(byte);
            } else if byte == b'\r' || byte == b'\n' {
                self.tail.clear();
            } else if !self.editing && !self.alternate && byte >= 32 {
                if self.tail.len() == 8 {
                    self.tail.remove(0);
                }
                self.tail.push(byte);
            }
        }
    }

    fn ready(&self) -> bool {
        !self.alternate
            && !self.editing
            && (self.tail.ends_with(b"$ ")
                || self.tail.ends_with(b"# ")
                || self.tail.ends_with(b"% ")
                || self.tail.ends_with("❯ ".as_bytes())
                || (self.tail.len() > 2 && self.tail.ends_with(b"> ")))
    }

    pub fn visible_prefix(&self) -> &[u8] {
        if self.partial_escape() {
            &[]
        } else {
            &self.prefix
        }
    }

    pub fn partial_escape(&self) -> bool {
        self.prefix.starts_with(&[27])
    }

    pub fn flush(&mut self, queue: &mut Vec<u8>) {
        self.editing = true;
        queue.append(&mut self.prefix);
    }

    pub fn submitted(&mut self) {
        self.editing = false;
        self.tail.clear();
        self.prefix.clear();
    }

    // Hold only a possible trigger. Once any other input has gone to SSH,
    // disarm until a new prompt, even after cursor motion or history recall.
    pub fn input(&mut self, data: &[u8], queue: &mut Vec<u8>) -> Option<Vec<u8>> {
        for (i, &byte) in data.iter().enumerate() {
            if !self.prefix.is_empty() || self.ready() {
                self.prefix.push(byte);
                if TRIGGERS.contains(&self.prefix.as_slice()) {
                    let mut initial = std::mem::take(&mut self.prefix);
                    initial.extend_from_slice(&data[i + 1..]);
                    return Some(initial);
                }
                if TRIGGERS.iter().any(|s| s.starts_with(&self.prefix)) {
                    continue;
                }
                self.flush(queue);
            } else {
                queue.push(byte);
                self.editing = true;
            }
            if matches!(byte, b'\r' | b'\n' | 3) {
                self.submitted();
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_colored_and_split_prompts() {
        for prompt in [
            "(base) [user@login docker]$ ",
            "\x1b]0;title\x07\x1b[?2004h\x1b[32mu@h:~#\x1b[0m ",
            "bash-4.2$ ",
        ] {
            let mut p = Prompt::default();
            for b in prompt.bytes() {
                p.output(&[b]);
            }
            let mut q = vec![];
            assert!(p.input(b"/", &mut q).is_none());
            assert_eq!(p.input(b"/test\r", &mut q).unwrap(), b"//test\r");
            assert!(q.is_empty());
        }
    }

    #[test]
    fn passthrough_without_a_fresh_prompt() {
        for (output, keys) in [
            ("", "//password\r"),
            ("Password: ", "//password\r"),
            ("\x1b[?2004h> ", "//continued\r"),
            ("$ ", " //path\r"),
            ("$ ", " ??path\r"),
            ("$ ", "echo ??query\r"),
            ("$ ", "?abc\r"),
            ("Password: ", "??password\r"),
            ("> ", "??continued\r"),
            ("$ ", "echo https://url\r"),
            ("$ ", "/usr/bin/env\r"),
            ("$ ", "\x1b[A//text\r"),
            ("$ \x1b[?1049h$ ", "//vim\r"),
            ("$ ", "\x1b[200~echo //a\r//b\x1b[201~\r"),
        ] {
            let mut p = Prompt::default();
            p.output(output.as_bytes());
            let mut q = vec![];
            for byte in keys.bytes() {
                assert!(p.input(&[byte], &mut q).is_none());
            }
            assert_eq!(q, keys.as_bytes());
        }
    }

    #[test]
    fn paste_and_prompt_like_echo() {
        let mut p = Prompt::default();
        let mut q = vec![];
        p.output(b"$ ");
        assert!(p.input(b"echo ", &mut q).is_none());
        p.output(b"echo $ ");
        assert!(p.input(b"//x\r", &mut q).is_none());
        assert_eq!(q, b"echo //x\r");
        p.output(b"\r\n$ ");
        assert!(p.input(b"\x1b[200~", &mut q).is_none());
        assert_eq!(
            p.input(b"//hi\x1b[201~", &mut q).unwrap(),
            b"\x1b[200~//hi\x1b[201~"
        );
    }
}
