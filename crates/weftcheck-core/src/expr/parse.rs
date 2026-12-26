//! Lexer and parser for mapping expressions (docs/spec-language.md §3). Positions are byte offsets into the
//! expression text, so diagnostics can point inside a spec string.

pub const MAX_EXPR_BYTES: usize = 16 * 1024;
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: Kind,
    pub pos: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Null,
    Bool(bool),
    Int(i64),
    /// A decimal literal, kept as written.
    Dec(String),
    Str(String),
    Col(String),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
    /// `x is null` (`negated` = `is not null`).
    IsNull(Box<Expr>, bool),
    Call(String, Vec<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Concat,
    Add,
    Sub,
    Mul,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Or => "or",
            BinOp::And => "and",
            BinOp::Eq => "=",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::Concat => "||",
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub pos: usize,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Quoted(String),
    Str(String),
    Num(String),
    Op(&'static str),
    End,
}

fn lex(src: &str) -> Result<Vec<(Tok, usize)>, ParseError> {
    let b = src.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push((Tok::Ident(src[start..i].to_string()), start));
        } else if c.is_ascii_digit() {
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            if i < b.len() && b[i] == b'.' {
                i += 1;
                let frac = i;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                if i == frac {
                    return Err(ParseError {
                        pos: start,
                        message: "a decimal needs digits after the point".into(),
                    });
                }
            }
            if i < b.len() && (b[i].is_ascii_alphabetic() || b[i] == b'_') {
                return Err(ParseError {
                    pos: start,
                    message: "invalid number (no exponents; use float('…'))".into(),
                });
            }
            out.push((Tok::Num(src[start..i].to_string()), start));
        } else if c == b'\'' {
            let mut s = String::new();
            i += 1;
            while let Some(rest) = src.get(i..) {
                let Some(q) = rest.find('\'') else {
                    return Err(ParseError {
                        pos: start,
                        message: "unterminated string literal".into(),
                    });
                };
                s.push_str(&rest[..q]);
                i += q + 1;
                if i < b.len() && b[i] == b'\'' {
                    s.push('\'');
                    i += 1;
                } else {
                    break;
                }
            }
            out.push((Tok::Str(s), start));
        } else if c == b'`' {
            let rest = &src[i + 1..];
            let Some(q) = rest.find('`') else {
                return Err(ParseError {
                    pos: start,
                    message: "unterminated `quoted` column name".into(),
                });
            };
            if q == 0 {
                return Err(ParseError {
                    pos: start,
                    message: "empty column name".into(),
                });
            }
            out.push((Tok::Quoted(rest[..q].to_string()), start));
            i += q + 2;
        } else {
            let two = src.get(i..i + 2).unwrap_or("");
            let op: &'static str = match two {
                "||" => "||",
                "<=" => "<=",
                ">=" => ">=",
                "<>" => "!=",
                "!=" => "!=",
                _ => match c {
                    b'=' => "=",
                    b'<' => "<",
                    b'>' => ">",
                    b'+' => "+",
                    b'-' => "-",
                    b'*' => "*",
                    b'(' => "(",
                    b')' => ")",
                    b',' => ",",
                    _ => {
                        let ch = src[i..].chars().next().unwrap_or('?');
                        let hint = if c == b'/' {
                            " (there is no division; see round())"
                        } else {
                            ""
                        };
                        return Err(ParseError {
                            pos: start,
                            message: format!("unexpected character {ch:?}{hint}"),
                        });
                    }
                },
            };
            i += if op.len() == 2 || two == "<>" { 2 } else { 1 };
            out.push((Tok::Op(op), start));
        }
    }
    out.push((Tok::End, src.len()));
    Ok(out)
}

struct Parser {
    toks: Vec<(Tok, usize)>,
    at: usize,
    depth: usize,
}

pub fn parse(src: &str) -> Result<Expr, ParseError> {
    if src.len() > MAX_EXPR_BYTES {
        return Err(ParseError {
            pos: 0,
            message: format!("expression longer than {MAX_EXPR_BYTES} bytes"),
        });
    }
    let mut p = Parser {
        toks: lex(src)?,
        at: 0,
        depth: 0,
    };
    let e = p.or()?;
    match p.peek() {
        Tok::End => Ok(e),
        t => Err(ParseError {
            pos: p.pos(),
            message: format!("unexpected {} after the expression", describe(t)),
        }),
    }
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::Ident(s) | Tok::Quoted(s) => format!("name `{s}`"),
        Tok::Str(_) => "string".into(),
        Tok::Num(n) => format!("number {n}"),
        Tok::Op(o) => format!("`{o}`"),
        Tok::End => "end of expression".into(),
    }
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.at].0
    }
    fn pos(&self) -> usize {
        self.toks[self.at].1
    }
    fn bump(&mut self) -> (Tok, usize) {
        let t = self.toks[self.at].clone();
        if self.at + 1 < self.toks.len() {
            self.at += 1;
        }
        t
    }
    fn is_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Tok::Ident(s) if s == kw)
    }
    fn is_op(&self, op: &str) -> bool {
        matches!(self.peek(), Tok::Op(o) if *o == op)
    }
    fn expect_op(&mut self, op: &str) -> Result<(), ParseError> {
        if self.is_op(op) {
            self.bump();
            Ok(())
        } else {
            Err(ParseError {
                pos: self.pos(),
                message: format!("expected `{op}`, found {}", describe(self.peek())),
            })
        }
    }
    fn enter(&mut self) -> Result<(), ParseError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(ParseError {
                pos: self.pos(),
                message: format!("expression nested deeper than {MAX_DEPTH}"),
            });
        }
        Ok(())
    }

    fn binary_chain(
        &mut self,
        next: fn(&mut Self) -> Result<Expr, ParseError>,
        ops: &[(&str, BinOp, bool)],
    ) -> Result<Expr, ParseError> {
        let mut left = next(self)?;
        loop {
            let Some(&(_, op, _)) = ops
                .iter()
                .find(|(s, _, kw)| if *kw { self.is_kw(s) } else { self.is_op(s) })
            else {
                return Ok(left);
            };
            let pos = self.pos();
            self.bump();
            let right = next(self)?;
            left = Expr {
                kind: Kind::Bin(op, Box::new(left), Box::new(right)),
                pos,
            };
        }
    }

    fn or(&mut self) -> Result<Expr, ParseError> {
        self.enter()?;
        let e = self.binary_chain(Self::and, &[("or", BinOp::Or, true)]);
        self.depth -= 1;
        e
    }
    fn and(&mut self) -> Result<Expr, ParseError> {
        self.binary_chain(Self::not, &[("and", BinOp::And, true)])
    }
    fn not(&mut self) -> Result<Expr, ParseError> {
        if self.is_kw("not") {
            let pos = self.pos();
            self.bump();
            self.enter()?;
            let inner = self.not()?;
            self.depth -= 1;
            return Ok(Expr {
                kind: Kind::Not(Box::new(inner)),
                pos,
            });
        }
        self.cmp()
    }
    fn cmp(&mut self) -> Result<Expr, ParseError> {
        let left = self.concat()?;
        const CMP: [(&str, BinOp); 6] = [
            ("=", BinOp::Eq),
            ("!=", BinOp::Ne),
            ("<", BinOp::Lt),
            ("<=", BinOp::Le),
            (">", BinOp::Gt),
            (">=", BinOp::Ge),
        ];
        let e = if let Some(&(_, op)) = CMP.iter().find(|(s, _)| self.is_op(s)) {
            let pos = self.pos();
            self.bump();
            let right = self.concat()?;
            Expr {
                kind: Kind::Bin(op, Box::new(left), Box::new(right)),
                pos,
            }
        } else if self.is_kw("is") {
            let pos = self.pos();
            self.bump();
            let negated = self.is_kw("not");
            if negated {
                self.bump();
            }
            if !self.is_kw("null") {
                return Err(ParseError {
                    pos: self.pos(),
                    message: "expected `null` after `is`".into(),
                });
            }
            self.bump();
            Expr {
                kind: Kind::IsNull(Box::new(left), negated),
                pos,
            }
        } else {
            return Ok(left);
        };
        if CMP.iter().any(|(s, _)| self.is_op(s)) || self.is_kw("is") {
            return Err(ParseError {
                pos: self.pos(),
                message: "comparisons do not chain; use `and`".into(),
            });
        }
        Ok(e)
    }
    fn concat(&mut self) -> Result<Expr, ParseError> {
        self.binary_chain(Self::add, &[("||", BinOp::Concat, false)])
    }
    fn add(&mut self) -> Result<Expr, ParseError> {
        self.binary_chain(Self::mul, &[("+", BinOp::Add, false), ("-", BinOp::Sub, false)])
    }
    fn mul(&mut self) -> Result<Expr, ParseError> {
        self.binary_chain(Self::unary, &[("*", BinOp::Mul, false)])
    }
    fn unary(&mut self) -> Result<Expr, ParseError> {
        if self.is_op("-") {
            let pos = self.pos();
            self.bump();
            self.enter()?;
            let inner = self.unary()?;
            self.depth -= 1;
            // Fold negative literals, so that i64::MIN is an Int literal.
            return Ok(match inner.kind {
                Kind::Int(n) => Expr {
                    kind: Kind::Int(-n),
                    pos,
                },
                Kind::Dec(ref d) if !d.contains('.') && !d.starts_with('-') => match format!("-{d}").parse::<i64>() {
                    Ok(n) => Expr {
                        kind: Kind::Int(n),
                        pos,
                    },
                    Err(_) => Expr {
                        kind: Kind::Dec(format!("-{d}")),
                        pos,
                    },
                },
                Kind::Dec(ref d) if !d.starts_with('-') => Expr {
                    kind: Kind::Dec(format!("-{d}")),
                    pos,
                },
                _ => Expr {
                    kind: Kind::Neg(Box::new(inner)),
                    pos,
                },
            });
        }
        self.primary()
    }
    fn primary(&mut self) -> Result<Expr, ParseError> {
        let (tok, pos) = self.bump();
        let kind = match tok {
            // An integer literal too large for i64 is kept exactly as a decimal.
            Tok::Num(n) if n.contains('.') => Kind::Dec(n),
            Tok::Num(n) => n.parse::<i64>().map(Kind::Int).unwrap_or(Kind::Dec(n)),
            Tok::Str(s) => Kind::Str(s),
            Tok::Quoted(c) => Kind::Col(c),
            Tok::Op("(") => {
                let e = self.or()?;
                self.expect_op(")")?;
                return Ok(e);
            }
            Tok::Ident(id) => match id.as_str() {
                "null" => Kind::Null,
                "true" => Kind::Bool(true),
                "false" => Kind::Bool(false),
                "and" | "or" | "not" | "is" => {
                    return Err(ParseError {
                        pos,
                        message: format!("unexpected keyword `{id}`"),
                    });
                }
                _ if self.is_op("(") => {
                    self.bump();
                    let mut args = Vec::new();
                    if !self.is_op(")") {
                        loop {
                            args.push(self.or()?);
                            if self.is_op(",") {
                                self.bump();
                            } else {
                                break;
                            }
                        }
                    }
                    self.expect_op(")")?;
                    Kind::Call(id, args)
                }
                _ => Kind::Col(id),
            },
            t => {
                return Err(ParseError {
                    pos,
                    message: format!("unexpected {}", describe(&t)),
                });
            }
        };
        Ok(Expr { kind, pos })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(e: &Expr) -> String {
        match &e.kind {
            Kind::Null => "null".into(),
            Kind::Bool(b) => b.to_string(),
            Kind::Int(i) => i.to_string(),
            Kind::Dec(d) => format!("{d}d"),
            Kind::Str(s) => format!("'{s}'"),
            Kind::Col(c) => c.clone(),
            Kind::Neg(x) => format!("(-{})", show(x)),
            Kind::Not(x) => format!("(not {})", show(x)),
            Kind::Bin(op, a, b) => format!("({} {} {})", show(a), op.symbol(), show(b)),
            Kind::IsNull(x, n) => format!("({} is {}null)", show(x), if *n { "not " } else { "" }),
            Kind::Call(f, args) => format!("{f}({})", args.iter().map(show).collect::<Vec<_>>().join(", ")),
        }
    }

    fn p(s: &str) -> String {
        show(&parse(s).unwrap_or_else(|e| panic!("{s}: {e:?}")))
    }

    #[test]
    fn precedence_follows_the_spec_table() {
        assert_eq!(p("a or b and not c = d"), "(a or (b and (not (c = d))))");
        assert_eq!(p("a || b = c || d"), "((a || b) = (c || d))");
        assert_eq!(p("a + b * c - d"), "((a + (b * c)) - d)");
        assert_eq!(p("-a * b"), "((-a) * b)");
        assert_eq!(p("x is not null and y is null"), "((x is not null) and (y is null))");
        assert_eq!(p("(a + b) * c"), "((a + b) * c)");
    }

    #[test]
    fn literals_and_calls() {
        assert_eq!(p("'it''s'"), "'it's'");
        assert_eq!(p("1.50"), "1.50d");
        assert_eq!(p("-9223372036854775808"), "-9223372036854775808");
        assert_eq!(p("9223372036854775808"), "9223372036854775808d");
        assert_eq!(p("-1.5"), "-1.5d");
        assert_eq!(p("coalesce(a, 'x', null)"), "coalesce(a, 'x', null)");
        assert_eq!(p("now()"), "now()");
        assert_eq!(p("`Order Date` <> 3"), "(Order Date != 3)");
    }

    #[test]
    fn errors_point_at_the_problem() {
        let cases = [
            ("a = b = c", 6, "do not chain"),
            ("a / 2", 2, "no division"),
            ("'open", 0, "unterminated"),
            ("lower(a", 7, "expected `)`"),
            ("1.", 0, "digits after"),
            ("1e5", 0, "no exponents"),
            ("a b", 2, "unexpected name"),
            ("x is 3", 5, "expected `null`"),
            ("", 0, "unexpected end"),
        ];
        for (src, pos, msg) in cases {
            let e = parse(src).unwrap_err();
            assert_eq!(e.pos, pos, "{src}: {e:?}");
            assert!(e.message.contains(msg), "{src}: {}", e.message);
        }
    }

    #[test]
    fn hostile_input_is_bounded() {
        let deep = format!("{}a{}", "(".repeat(200), ")".repeat(200));
        assert!(parse(&deep).unwrap_err().message.contains("nested"));
        let negs = format!("{}a", "-".repeat(500));
        assert!(parse(&negs).unwrap_err().message.contains("nested"));
        assert!(parse(&"a".repeat(MAX_EXPR_BYTES + 1)).is_err());
    }

    #[test]
    fn never_panics_on_mutated_input() {
        // Seeded mutation harness: byte-level edits of valid expressions.
        let seeds = [
            "lower(trim(email)) || '@x'",
            "if(a is null, 1.5, b * 2)",
            "`x y` >= -3 and not ok",
            "ref('t', id)",
        ];
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        let alphabet = b"()',`|*+-=<>!. aZ09_\\";
        for _ in 0..20_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let seed = seeds[(state % seeds.len() as u64) as usize];
            let mut bytes = seed.as_bytes().to_vec();
            for k in 0..(1 + state % 4) {
                let at = ((state >> (8 + k)) as usize) % (bytes.len() + 1);
                let ch = alphabet[((state >> (16 + k)) as usize) % alphabet.len()];
                match (state >> (24 + k)) % 3 {
                    0 if at < bytes.len() => bytes[at] = ch,
                    1 => bytes.insert(at, ch),
                    _ if at < bytes.len() => {
                        bytes.remove(at);
                    }
                    _ => {}
                }
            }
            if let Ok(s) = String::from_utf8(bytes) {
                let _ = parse(&s);
            }
        }
    }
}
