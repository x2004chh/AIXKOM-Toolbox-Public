//! CPython JSONDecodeError positions count Unicode characters, not UTF-8 bytes.
struct Parser {
    text: Vec<char>,
    at: usize,
}
type Error = (&'static str, usize);
impl Parser {
    fn peek(&self) -> Option<char> {
        self.text.get(self.at).copied()
    }
    fn space(&mut self) {
        while self
            .peek()
            .is_some_and(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
        {
            self.at += 1;
        }
    }
    fn string(&mut self) -> Result<(), Error> {
        let start = self.at;
        self.at += 1;
        loop {
            match self.peek() {
                None => return Err(("Unterminated string starting at", start)),
                Some('"') => {
                    self.at += 1;
                    return Ok(());
                }
                Some('\\') => {
                    self.at += 1;
                    match self.peek() {
                        Some('"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't') => self.at += 1,
                        Some('u') => {
                            let pos = self.at;
                            self.at += 1;
                            for _ in 0..4 {
                                if !self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                                    return Err(("Invalid \\uXXXX escape", pos));
                                }
                                self.at += 1;
                            }
                        }
                        None => return Err(("Unterminated string starting at", start)),
                        _ => return Err(("Invalid \\escape", self.at - 1)),
                    }
                }
                Some(c) if c < ' ' => return Err(("Invalid control character at", self.at)),
                _ => self.at += 1,
            }
        }
    }
    fn value(&mut self) -> Result<(), Error> {
        self.space();
        let start = self.at;
        match self.peek() {
            Some('"') => self.string(),
            Some('[' | '{') => {
                let object = self.peek() == Some('{');
                let end = if object { '}' } else { ']' };
                self.at += 1;
                self.space();
                if self.peek() == Some(end) {
                    self.at += 1;
                    return Ok(());
                }
                loop {
                    if object {
                        if self.peek() != Some('"') {
                            return Err((
                                "Expecting property name enclosed in double quotes",
                                self.at,
                            ));
                        }
                        self.string()?;
                        self.space();
                        if self.peek() != Some(':') {
                            return Err(("Expecting ':' delimiter", self.at));
                        }
                        self.at += 1;
                    }
                    self.value()?;
                    self.space();
                    if self.peek() == Some(end) {
                        self.at += 1;
                        return Ok(());
                    }
                    if self.peek() != Some(',') {
                        return Err(("Expecting ',' delimiter", self.at));
                    }
                    self.at += 1;
                    self.space();
                }
            }
            Some('t' | 'f' | 'n') => {
                let word = match self.peek().unwrap() {
                    't' => "true",
                    'f' => "false",
                    _ => "null",
                };
                for c in word.chars() {
                    if self.peek() != Some(c) {
                        return Err(("Expecting value", start));
                    }
                    self.at += 1;
                }
                Ok(())
            }
            Some('-' | '0'..='9') => {
                if self.peek() == Some('-') {
                    self.at += 1;
                }
                match self.peek() {
                    Some('0') => self.at += 1,
                    Some('1'..='9') => {
                        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                            self.at += 1;
                        }
                    }
                    _ => return Err(("Expecting value", start)),
                }
                if self.peek() == Some('.')
                    && self
                        .text
                        .get(self.at + 1)
                        .is_some_and(|c| c.is_ascii_digit())
                {
                    self.at += 1;
                    while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                        self.at += 1;
                    }
                }
                if self.peek().is_some_and(|c| c == 'e' || c == 'E') {
                    let before = self.at;
                    self.at += 1;
                    if self.peek().is_some_and(|c| c == '+' || c == '-') {
                        self.at += 1;
                    }
                    if self.peek().is_some_and(|c| c.is_ascii_digit()) {
                        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                            self.at += 1;
                        }
                    } else {
                        self.at = before;
                    }
                }
                Ok(())
            }
            _ => Err(("Expecting value", self.at)),
        }
    }
}
pub fn message(text: &str) -> Option<String> {
    let mut p = Parser {
        text: text.chars().collect(),
        at: 0,
    };
    let error = match p.value() {
        Err(e) => Some(e),
        Ok(()) => {
            p.space();
            (p.at < p.text.len()).then_some(("Extra data", p.at))
        }
    };
    error.map(|(reason, offset)| {
        let prefix = &p.text[..offset];
        let line = prefix.iter().filter(|c| **c == '\n').count() + 1;
        let col = prefix
            .iter()
            .rposition(|c| *c == '\n')
            .map_or(offset + 1, |n| offset - n);
        format!("{reason}: line {line} column {col} (char {offset})")
    })
}
#[cfg(test)]
#[test]
fn reports_character_positions() {
    assert_eq!(
        message("not json").unwrap(),
        "Expecting value: line 1 column 1 (char 0)"
    );
    assert_eq!(
        message("{\"中\":}").unwrap(),
        "Expecting value: line 1 column 6 (char 5)"
    );
    assert!(message("[1, true, null, {}]").is_none());
}
