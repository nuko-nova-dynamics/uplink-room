//! Plain terminal output. Cursor positions on the wire count JavaScript UTF-16 units, not bytes.
//! Carry an unfinished control sequence, CR or surrogate until it can be rendered or safely resumed.
#[derive(Default)]
pub(super) struct Text {
    pub consumed: usize,
    pub pending: Vec<u16>,
    lines: String,
    line: Vec<char>,
    column: usize,
}

fn end(s: &[u16], i: usize) -> Option<usize> {
    let c = s[i];
    if c == 27 {
        let next = *s.get(i + 1)?;
        let result = match next {
            91 => {
                let mut j = i + 2;
                while s.get(j).is_some_and(|v| (48..=63).contains(v)) {
                    j += 1
                }
                while s.get(j).is_some_and(|v| (32..=47).contains(v)) {
                    j += 1
                }
                s.get(j).map(|v| j + usize::from((64..=126).contains(v)))
            }
            93 => {
                let mut j = i + 2;
                let mut result = None;
                while j < s.len() {
                    if s[j] == 7 {
                        result = Some(j + 1);
                        break;
                    }
                    if s[j] == 27 && s.get(j + 1) == Some(&92) {
                        result = Some(j + 2);
                        break;
                    }
                    j += 1;
                }
                result
            }
            40..=43 => s.get(i + 2).map(|_| i + 3),
            _ => Some(i + 2),
        };
        return result.or_else(|| (s.len() - i > 4096).then_some(i + 1));
    }
    if (0xd800..=0xdbff).contains(&c) {
        return s.get(i + 1).map(|_| i + 2);
    }
    if c == 13 {
        return s.get(i + 1).map(|n| i + 1 + usize::from(*n == 10));
    }
    Some(i + 1)
}

impl Text {
    pub fn push(&mut self, data: &[u16]) {
        self.consumed += data.len();
        let mut input = std::mem::take(&mut self.pending);
        input.extend_from_slice(data);
        let mut i = 0;
        while i < input.len() {
            let Some(e) = end(&input, i) else {
                self.pending.extend_from_slice(&input[i..]);
                break;
            };
            match input[i] {
                27 if e - i > 2 && input[i + 1] == 91 && input[e - 1] == 75 => {
                    let command = &input[i + 2..e - 1];
                    if command.iter().all(|v| (48..=57).contains(v) || *v == 59) {
                        let mode = command.iter().take_while(|v| **v != 59).fold(0u32, |n, v| {
                            n.saturating_mul(10).saturating_add((*v - 48) as u32)
                        });
                        match mode {
                            0 => self.line.truncate(self.column),
                            1 => {
                                for c in self.line.iter_mut().take(self.column + 1) {
                                    *c = ' ';
                                }
                            }
                            2 => self.line.clear(),
                            _ => {}
                        }
                    }
                }
                10 | 13 if input[i] == 10 || e - i == 2 => {
                    self.lines
                        .push_str(self.line.iter().collect::<String>().trim_end());
                    self.lines.push('\n');
                    self.line.clear();
                    self.column = 0;
                }
                13 => self.column = 0,
                8 => self.column = self.column.saturating_sub(1),
                c if (c == 9 || (c >= 32 && c != 127)) && self.column < 50_000 => {
                    let ch = char::decode_utf16(input[i..e].iter().copied())
                        .next()
                        .unwrap()
                        .unwrap_or(char::REPLACEMENT_CHARACTER);
                    if self.column >= self.line.len() {
                        self.line.resize(self.column, ' ');
                        self.line.push(ch);
                    } else {
                        self.line[self.column] = ch;
                    }
                    self.column += 1;
                }
                _ => {}
            }
            i = e;
        }
    }
    pub fn result(&self) -> String {
        let mut text = self.lines.clone();
        text.extend(self.line.iter());
        text
    }
}
