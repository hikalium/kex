//! Splitting C and assembly sources into tokens and preprocessor directives.
//!
//! The lexer never fails: bytes it does not understand become punctuation,
//! and an unterminated literal ends at the end of its line.

/// What a token is. Operators made of several characters are [`Kind::Op`],
/// so `==` is never mistaken for an assignment.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Ident,
    Number,
    Str,
    Char,
    Punct(u8),
    Op,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Token {
    pub kind: Kind,
    pub start: u32,
    pub end: u32,
    /// Line of the first byte, counted from 1.
    pub line: u32,
    /// True when no other token precedes this one on its line.
    pub first: bool,
    /// True when the token starts in column 1.
    pub col0: bool,
}

/// A `#` line. `body` is the raw text after the directive name up to the end
/// of the logical line, with continuations and comments still in place.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Directive<'a> {
    pub name: &'a [u8],
    pub body: &'a [u8],
    pub body_start: u32,
    pub line: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Item<'a> {
    Token(Token),
    Directive(Directive<'a>),
}

pub struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
    line: u32,
    line_start: bool,
    line_pos: usize,
}

pub fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

pub fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

impl<'a> Lexer<'a> {
    pub fn new(src: &'a [u8]) -> Self {
        // Offsets are stored as u32; larger inputs are cut, which no kernel
        // source comes near.
        let src = &src[..src.len().min(u32::MAX as usize)];
        Self {
            src,
            pos: 0,
            line: 1,
            line_start: true,
            line_pos: 0,
        }
    }

    pub fn text(&self, token: &Token) -> &'a [u8] {
        &self.src[token.start as usize..token.end as usize]
    }

    fn peek(&self, ahead: usize) -> u8 {
        *self.src.get(self.pos + ahead).unwrap_or(&0)
    }

    /// Skips a block comment whose `/*` starts at `pos`, counting lines.
    fn block_comment(&mut self) {
        self.pos += 2;
        while self.pos < self.src.len() {
            if self.src[self.pos] == b'*' && self.peek(1) == b'/' {
                self.pos += 2;
                return;
            }
            if self.src[self.pos] == b'\n' {
                self.line += 1;
                self.line_pos = self.pos + 1;
            }
            self.pos += 1;
        }
    }

    fn line_comment(&mut self) {
        while self.pos < self.src.len() && self.src[self.pos] != b'\n' {
            // A backslash at the end of a line continues the comment.
            let ends = usize::from(self.peek(1) == b'\r');
            if self.src[self.pos] == b'\\' && self.peek(1 + ends) == b'\n' {
                self.pos += 1 + ends;
                self.line += 1;
                self.line_pos = self.pos + 1;
            }
            self.pos += 1;
        }
    }

    /// Skips a quoted literal starting at `pos`. Returns false, leaving `pos`
    /// after the opening quote, when the line ends before the closing quote.
    fn quoted(&mut self, quote: u8) -> bool {
        let mut at = self.pos + 1;
        let mut lines = 0;
        let mut line_pos = self.line_pos;
        while at < self.src.len() {
            match self.src[at] {
                // A backslash at the end of a line continues the literal.
                b'\\' if self.src.get(at + 1) == Some(&b'\n') => {
                    at += 2;
                    lines += 1;
                    line_pos = at;
                }
                b'\\' if self.src[at + 1..].starts_with(b"\r\n") => {
                    at += 3;
                    lines += 1;
                    line_pos = at;
                }
                b'\\' => at += 2,
                b'\n' => break,
                b if b == quote => {
                    self.pos = at + 1;
                    self.line += lines;
                    self.line_pos = line_pos;
                    return true;
                }
                _ => at += 1,
            }
        }
        self.pos += 1;
        false
    }

    /// Reads a directive whose `#` is at `pos`.
    fn directive(&mut self) -> Directive<'a> {
        let line = self.line;
        self.pos += 1;
        while matches!(self.peek(0), b' ' | b'\t') {
            self.pos += 1;
        }
        let name_start = self.pos;
        while is_ident(self.peek(0)) {
            self.pos += 1;
        }
        let name = &self.src[name_start..self.pos];
        let body_start = self.pos;
        while self.pos < self.src.len() {
            match self.src[self.pos] {
                b'\n' => break,
                b'\\' if self.peek(1) == b'\n' => {
                    self.pos += 2;
                    self.line += 1;
                    self.line_pos = self.pos;
                }
                b'\\' if self.peek(1) == b'\r' && self.peek(2) == b'\n' => {
                    self.pos += 3;
                    self.line += 1;
                    self.line_pos = self.pos;
                }
                b'/' if self.peek(1) == b'*' => self.block_comment(),
                b'/' if self.peek(1) == b'/' => self.line_comment(),
                b'"' | b'\'' => {
                    let quote = self.src[self.pos];
                    self.quoted(quote);
                }
                _ => self.pos += 1,
            }
        }
        Directive {
            name,
            body: &self.src[body_start..self.pos],
            body_start: body_start as u32,
            line,
        }
    }
}

impl<'a> Iterator for Lexer<'a> {
    type Item = Item<'a>;

    fn next(&mut self) -> Option<Item<'a>> {
        loop {
            let b = *self.src.get(self.pos)?;
            match b {
                b'\n' => {
                    self.pos += 1;
                    self.line += 1;
                    self.line_start = true;
                    self.line_pos = self.pos;
                }
                b' ' | b'\t' | b'\r' | 0x0b | 0x0c => self.pos += 1,
                b'\\' if self.peek(1) == b'\n' => {
                    self.pos += 2;
                    self.line += 1;
                    self.line_pos = self.pos;
                }
                b'\\' if self.peek(1) == b'\r' && self.peek(2) == b'\n' => {
                    self.pos += 3;
                    self.line += 1;
                    self.line_pos = self.pos;
                }
                b'/' if self.peek(1) == b'*' => self.block_comment(),
                b'/' if self.peek(1) == b'/' => self.line_comment(),
                b'#' if self.line_start => {
                    let directive = self.directive();
                    return Some(Item::Directive(directive));
                }
                _ => break,
            }
        }
        let start = self.pos;
        let line = self.line;
        let first = self.line_start;
        let col0 = start == self.line_pos;
        self.line_start = false;
        let b = self.src[start];
        let kind = if is_ident_start(b) {
            while is_ident(self.peek(0)) {
                self.pos += 1;
            }
            Kind::Ident
        } else if b.is_ascii_digit() || (b == b'.' && self.peek(1).is_ascii_digit()) {
            self.pos += 1;
            loop {
                let c = self.peek(0);
                // A sign belongs to the number only after an exponent.
                // `e` is a digit of a hexadecimal number, whose exponent is `p`.
                let hex = matches!(&self.src[start..self.pos], [b'0', b'x' | b'X', ..]);
                let marks: &[u8] = if hex { b"pP" } else { b"eE" };
                let exponent = matches!(c, b'+' | b'-') && marks.contains(&self.src[self.pos - 1]);
                if exponent || is_ident(c) || c == b'.' {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            Kind::Number
        } else if b == b'"' {
            self.quoted(b'"');
            Kind::Str
        } else if b == b'\'' {
            if self.quoted(b'\'') {
                Kind::Char
            } else {
                Kind::Punct(b'\'')
            }
        } else {
            self.pos += 1;
            let c = self.peek(0);
            let pair = matches!(
                (b, c),
                (
                    b'=' | b'!'
                        | b'<'
                        | b'>'
                        | b'+'
                        | b'-'
                        | b'*'
                        | b'/'
                        | b'%'
                        | b'&'
                        | b'|'
                        | b'^',
                    b'='
                ) | (b'<', b'<')
                    | (b'>', b'>')
                    | (b'&', b'&')
                    | (b'|', b'|')
                    | (b'-', b'>')
                    | (b'+', b'+')
                    | (b'-', b'-')
                    | (b'#', b'#')
            );
            if pair {
                self.pos += 1;
                if matches!((b, c), (b'<', b'<') | (b'>', b'>')) && self.peek(0) == b'=' {
                    self.pos += 1;
                }
                Kind::Op
            } else {
                Kind::Punct(b)
            }
        };
        Some(Item::Token(Token {
            kind,
            start: start as u32,
            end: self.pos as u32,
            line,
            first,
            col0,
        }))
    }
}

/// The text of a directive body with comments removed, continuations joined
/// and runs of white space reduced to one space.
pub fn clean(body: &[u8]) -> String {
    let mut out = String::new();
    let mut lexer = Lexer::new(body);
    lexer.line_start = false;
    let mut last_end = 0;
    while let Some(item) = lexer.next() {
        let Item::Token(token) = item else {
            unreachable!(
                "line_start is only set after a newline, which a body's tokens never follow"
            );
        };
        if !out.is_empty() && token.start > last_end {
            out.push(' ');
        }
        out.push_str(&String::from_utf8_lossy(lexer.text(&token)));
        last_end = token.end;
        lexer.line_start = false;
    }
    out
}

/// Calls `f` with the line and text of every identifier outside comments and
/// literals, including those on directive lines. These are the lexical
/// references that a name search matches.
pub fn identifiers<'a>(src: &'a [u8], mut f: impl FnMut(u32, &'a [u8])) {
    let mut lexer = Lexer::new(src);
    while let Some(item) = lexer.next() {
        match item {
            Item::Token(token) if token.kind == Kind::Ident => f(token.line, lexer.text(&token)),
            Item::Token(_) => {}
            Item::Directive(directive) => {
                if matches!(
                    directive.name,
                    b"include" | b"include_next" | b"error" | b"warning"
                ) {
                    continue;
                }
                let mut inner = Lexer::new(directive.body);
                inner.line = directive.line;
                inner.line_start = false;
                while let Some(item) = inner.next() {
                    inner.line_start = false;
                    if let Item::Token(token) = item
                        && token.kind == Kind::Ident
                    {
                        f(token.line, inner.text(&token));
                    }
                }
            }
        }
    }
}
