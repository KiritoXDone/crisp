//! A small, non-expanding math grammar shared by OCR and preview. No TeX
//! execution, macros, external resources or arbitrary markup.
#![forbid(unsafe_code)]

const SYMBOLS: &[(char, &str)] = &[
    ('α', "alpha"),
    ('β', "beta"),
    ('γ', "gamma"),
    ('δ', "delta"),
    ('ε', "epsilon"),
    ('ζ', "zeta"),
    ('η', "eta"),
    ('θ', "theta"),
    ('ι', "iota"),
    ('κ', "kappa"),
    ('λ', "lambda"),
    ('μ', "mu"),
    ('ν', "nu"),
    ('ξ', "xi"),
    ('ο', "omicron"),
    ('π', "pi"),
    ('ρ', "rho"),
    ('ς', "varsigma"),
    ('σ', "sigma"),
    ('τ', "tau"),
    ('υ', "upsilon"),
    ('φ', "phi"),
    ('χ', "chi"),
    ('ψ', "psi"),
    ('ω', "omega"),
    ('Γ', "Gamma"),
    ('Δ', "Delta"),
    ('Θ', "Theta"),
    ('Λ', "Lambda"),
    ('Ξ', "Xi"),
    ('Π', "Pi"),
    ('Σ', "Sigma"),
    ('Υ', "Upsilon"),
    ('Φ', "Phi"),
    ('Ψ', "Psi"),
    ('Ω', "Omega"),
    ('∑', "sum"),
    ('∏', "prod"),
    ('∫', "int"),
    ('∞', "infty"),
    ('±', "pm"),
    ('≤', "leq"),
    ('≥', "geq"),
    ('≠', "neq"),
    ('≈', "approx"),
    ('×', "times"),
    ('÷', "div"),
    ('·', "cdot"),
    ('∂', "partial"),
    ('∇', "nabla"),
    ('→', "to"),
    ('∈', "in"),
];

pub(super) fn command(c: char) -> Option<&'static str> {
    if c.is_ascii() {
        return None;
    }
    SYMBOLS
        .iter()
        .find(|(ch, _)| *ch == c)
        .map(|(_, name)| *name)
}

#[derive(Debug)]
pub(super) enum Expr {
    Group(Vec<Expr>),
    Parens(Box<Expr>),
    Frac(Box<Expr>, Box<Expr>),
    Sqrt(Box<Expr>),
    /// One shared base and one horizontal slot for sub, sup, or both.
    Scripts {
        base: Box<Expr>,
        sub: Option<Box<Expr>>,
        sup: Option<Box<Expr>>,
    },
    Operator(char),
    Greek(char),
    Symbol(char),
    Text(String),
    Space,
}

impl Expr {
    fn glyph(c: char) -> Self {
        match c {
            '∑' | '∏' | '∫' => Self::Operator(c),
            'α'..='ω' | 'Α'..='Ω' => Self::Greek(c),
            _ => Self::Symbol(c),
        }
    }

    fn unwrapped(self) -> Self {
        match self {
            Self::Parens(inner) => *inner,
            other => other,
        }
    }

    fn large(&self) -> bool {
        matches!(self, Self::Operator(_))
    }

    pub(super) fn latex(&self) -> String {
        self.format(false)
    }

    fn format(&self, compact: bool) -> String {
        match self {
            Self::Group(parts) => {
                let mut out = String::new();
                let mut space = false;
                let mut operand = false;
                let mut control_word = false;
                for part in parts {
                    if matches!(part, Self::Space) {
                        space = true;
                        continue;
                    }
                    let binary = matches!(part, Self::Symbol(c) if "=<>±≤≥≠≈×÷·→∈*".contains(*c)
                        || operand && "+-".contains(*c));
                    let value = part.format(compact);
                    if !out.is_empty()
                        && (!compact && (space || binary)
                            || control_word && value.starts_with(|c: char| c.is_ascii_alphabetic()))
                    {
                        out.push(' ');
                    }
                    out.push_str(&value);
                    space = binary
                        || part.large()
                        || matches!(part, Self::Scripts { base, .. } if base.large());
                    operand = !binary;
                    control_word = value.starts_with('\\')
                        && value.ends_with(|c: char| c.is_ascii_alphabetic());
                }
                out
            }
            Self::Parens(inner) => format!("({})", inner.format(compact)),
            Self::Frac(a, b) => format!(r"\frac{{{}}}{{{}}}", a.latex(), b.latex()),
            Self::Sqrt(inner) => format!(r"\sqrt{{{}}}", inner.latex()),
            Self::Scripts { base, sub, sup } => {
                let mut out = base.format(compact);
                // Grouping braces are usually supplied by the parent. A
                // scripted group needs its own braces to preserve the base.
                if matches!(**base, Self::Group(_)) {
                    out = format!("{{{out}}}");
                }
                for (marker, arg) in [('_', sub), ('^', sup)] {
                    if let Some(arg) = arg {
                        out.push(marker);
                        let value = arg.format(true);
                        if !base.large() && value.chars().count() == 1 {
                            out.push_str(&value);
                        } else {
                            out.push('{');
                            out.push_str(&value);
                            out.push('}');
                        }
                    }
                }
                out
            }
            Self::Operator(c) | Self::Greek(c) | Self::Symbol(c) => {
                command(*c).map_or_else(|| c.to_string(), |name| format!(r"\{name}"))
            }
            Self::Text(text) => text.clone(),
            Self::Space => " ".into(),
        }
    }
}

// Slice advances only at character boundaries. Limit recursion through
// groups, radicals, fractions and scripts, including malformed inputs.
struct Parser<'a> {
    rest: &'a str,
    ocr: bool,
}

pub(super) fn parse(input: &str, ocr: bool) -> Option<Expr> {
    Parser { rest: input, ocr }.sequence(None, 0)
}

impl Parser<'_> {
    fn consume(&mut self, c: char) -> bool {
        if let Some(tail) = self.rest.trim_start().strip_prefix(c) {
            self.rest = tail;
            true
        } else {
            false
        }
    }

    fn sequence(&mut self, end: Option<char>, depth: u8) -> Option<Expr> {
        let mut parts = Vec::new();
        loop {
            let before = self.rest.len();
            self.rest = self.rest.trim_start();
            if let Some(close) = end {
                if self.consume(close) {
                    break;
                }
            } else if self.rest.is_empty() {
                break;
            }
            if !parts.is_empty() && before != self.rest.len() {
                parts.push(Expr::Space);
            }
            let mut part = self.term(depth)?;
            if self.ocr && self.consume('/') {
                let denominator = self.term(depth)?;
                part = Expr::Frac(
                    Box::new(part.unwrapped()),
                    Box::new(denominator.unwrapped()),
                );
            }
            parts.push(part);
        }
        Some(Expr::Group(parts))
    }

    fn term(&mut self, depth: u8) -> Option<Expr> {
        let base = self.atom(depth)?;
        let mut sub = None;
        let mut sup = None;
        // OCR often places the lower limit in parentheses after a sum.
        if self.ocr
            && base.large()
            && self.rest.trim_start().starts_with('(')
            && self
                .rest
                .split_once(')')
                .is_some_and(|(arg, _)| arg.contains('='))
        {
            sub = Some(Box::new(self.atom(depth + 1)?.unwrapped()));
        }
        while let Some(marker @ ('^' | '_')) = self.rest.trim_start().chars().next() {
            self.consume(marker);
            let slot = if marker == '_' { &mut sub } else { &mut sup };
            if slot.is_some() {
                return None;
            }
            let negative = self.consume('-');
            let mut arg = self.atom(depth + 1)?.unwrapped();
            if negative {
                arg = Expr::Group(vec![Expr::Symbol('-'), arg]);
            }
            *slot = Some(Box::new(arg));
        }
        if sub.is_none() && sup.is_none() {
            Some(base)
        } else {
            Some(Expr::Scripts {
                base: Box::new(base),
                sub,
                sup,
            })
        }
    }

    fn atom(&mut self, depth: u8) -> Option<Expr> {
        if depth >= 40 {
            return None;
        }
        self.rest = self.rest.trim_start();
        let c = self.rest.chars().next()?;
        self.rest = &self.rest[c.len_utf8()..];
        match c {
            '{' => self.sequence(Some('}'), depth + 1),
            '(' => Some(Expr::Parens(Box::new(self.sequence(Some(')'), depth + 1)?))),
            '}' | ')' | '^' | '_' => None,
            '/' if self.ocr => None,
            '√' => Some(Expr::Sqrt(Box::new(self.atom(depth + 1)?.unwrapped()))),
            '\\' => {
                let tail = self
                    .rest
                    .trim_start_matches(|c: char| c.is_ascii_alphabetic());
                let name = &self.rest[..self.rest.len() - tail.len()];
                self.rest = tail;
                match name {
                    "frac" => Some(Expr::Frac(
                        Box::new(self.atom(depth + 1)?),
                        Box::new(self.atom(depth + 1)?),
                    )),
                    "sqrt" => Some(Expr::Sqrt(Box::new(self.atom(depth + 1)?))),
                    "text" | "mathrm" if !self.ocr && self.consume('{') => {
                        let (text, tail) = self.rest.split_once('}')?;
                        self.rest = tail;
                        Some(Expr::Text(text.to_owned()))
                    }
                    "le" => Some(Expr::Symbol('≤')),
                    "ge" => Some(Expr::Symbol('≥')),
                    "ne" => Some(Expr::Symbol('≠')),
                    "sin" | "cos" | "tan" | "log" | "lim" | "exp" | "ln" | "max" | "min" => {
                        Some(Expr::Text(format!(r"\{name}")))
                    }
                    _ => match SYMBOLS.iter().find(|(_, n)| *n == name) {
                        Some((ch, _)) => Some(Expr::glyph(*ch)),
                        // Never promote arbitrary OCR commands into LaTeX.
                        None if self.ocr => None,
                        None => Some(Expr::Text(format!(r"\{name}"))),
                    },
                }
            }
            '0'..='9' => {
                let tail = self
                    .rest
                    .trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
                let digits = &self.rest[..self.rest.len() - tail.len()];
                self.rest = tail;
                Some(Expr::Text(format!("{c}{digits}")))
            }
            '−' => Some(Expr::Symbol('-')),
            _ => Some(Expr::glyph(c)),
        }
    }
}
