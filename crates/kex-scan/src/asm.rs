//! Finding symbols in assembly sources that go through the C preprocessor.

use crate::cond::Conds;
use crate::lex::{Item, Kind, Lexer, Token};
use crate::rules;
use crate::{Def, DefKind, FileScan, Health};

pub fn scan(src: &[u8]) -> FileScan {
    let mut conds = Conds::new();
    let mut defs = Vec::new();
    let mut lexer = Lexer::new(src);
    // The first token of the current line when it is an identifier, and the
    // tokens of the line read so far.
    let mut head: Option<Token> = None;
    let mut seen = 0;
    while let Some(item) = lexer.next() {
        match item {
            Item::Directive(directive) => {
                conds.directive(&directive);
                if directive.name == b"define" {
                    let mut body = Lexer::new(directive.body);
                    if let Some(Item::Token(token)) = body.next()
                        && token.kind == Kind::Ident
                    {
                        defs.push(Def {
                            name: String::from_utf8_lossy(body.text(&token)).into_owned(),
                            kind: DefKind::Macro,
                            line: directive.line,
                            cond: conds.current(),
                        });
                    }
                }
                head = None;
            }
            Item::Token(token) => {
                conds.code();
                if token.first {
                    head = (token.kind == Kind::Ident).then_some(token);
                    seen = 0;
                    continue;
                }
                seen += 1;
                let Some(first) = head else {
                    continue;
                };
                let name = lexer.text(&first);
                match (seen, token.kind) {
                    (1, Kind::Punct(b':')) => {
                        defs.push(Def {
                            name: String::from_utf8_lossy(name).into_owned(),
                            kind: DefKind::Label,
                            line: first.line,
                            cond: conds.current(),
                        });
                        head = None;
                    }
                    (1, Kind::Punct(b'(')) if rules::find(rules::ASM_RULES, name).is_some() => {}
                    (2, Kind::Ident) => {
                        if let Some(rule) = rules::find(rules::ASM_RULES, name) {
                            for (kind, _, _) in rule.defs {
                                defs.push(Def {
                                    name: String::from_utf8_lossy(lexer.text(&token)).into_owned(),
                                    kind: *kind,
                                    line: token.line,
                                    cond: conds.current(),
                                });
                            }
                        }
                        head = None;
                    }
                    _ => head = None,
                }
            }
        }
    }
    conds.finish();
    defs.dedup_by(|a, b| a.line == b.line && a.kind == b.kind && a.name == b.name);
    FileScan {
        defs,
        conds: conds.table,
        includes: Vec::new(),
        health: Health {
            unbalanced: conds.unbalanced,
            ..Health::default()
        },
    }
}
