const MAX_AST_NODES: usize = 1024;
const MAX_NFA_INSTS: usize = 1024;
const MAX_GROUP_DEPTH: u8 = 32;

#[derive(Debug, Clone)]
enum NfaClassAtom {
    Range(char, char),
    Digit,
    NonDigit,
    Word,
    NonWord,
    Space,
    NonSpace,
}

impl NfaClassAtom {
    fn matches(&self, ch: char) -> bool {
        match *self {
            Self::Range(lo, hi) => {
                (lo..=hi).contains(&ch)
                    || (lo..=hi).contains(&ch.to_ascii_lowercase())
                    || (lo..=hi).contains(&ch.to_ascii_uppercase())
            }
            Self::Digit => ch.is_ascii_digit(),
            Self::NonDigit => !ch.is_ascii_digit(),
            Self::Word => ch.is_ascii_alphanumeric() || ch == '_',
            Self::NonWord => !(ch.is_ascii_alphanumeric() || ch == '_'),
            Self::Space => ch.is_ascii_whitespace(),
            Self::NonSpace => !ch.is_ascii_whitespace(),
        }
    }
}

#[derive(Debug, Clone)]
enum RegexNode {
    Empty,
    AnchorStart,
    AnchorEnd,
    Any,
    Char(char),
    Class {
        negated: bool,
        atoms: Vec<NfaClassAtom>,
    },
    Seq(Vec<RegexNode>),
    Alt(Vec<RegexNode>),
    ZeroOrOne(Box<RegexNode>),
    ZeroOrMore(Box<RegexNode>),
    OneOrMore(Box<RegexNode>),
}

fn subtree_size(node: &RegexNode) -> usize {
    match node {
        RegexNode::Empty
        | RegexNode::AnchorStart
        | RegexNode::AnchorEnd
        | RegexNode::Any
        | RegexNode::Char(_) => 1,
        RegexNode::Class { atoms, .. } => atoms.len().max(1),
        RegexNode::Seq(items) | RegexNode::Alt(items) => {
            let children = items
                .iter()
                .fold(0usize, |acc, item| acc.saturating_add(subtree_size(item)));
            1usize.saturating_add(children)
        }
        RegexNode::ZeroOrOne(sub) | RegexNode::ZeroOrMore(sub) | RegexNode::OneOrMore(sub) => {
            1usize.saturating_add(subtree_size(sub))
        }
    }
}

#[derive(Debug, Clone)]
enum NfaInst {
    Match,
    AnchorStart,
    AnchorEnd,
    Any,
    Char(char),
    Class {
        negated: bool,
        atoms: Vec<NfaClassAtom>,
    },
    Split(usize, usize),
    Jmp(usize),
}

struct Parser<'a> {
    chars: &'a [char],
    pos: usize,
    depth: u8,
    ast_nodes: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.chars.get(self.pos).copied()?;
        self.pos += 1;
        Some(ch)
    }

    fn charge_nodes(&mut self, count: usize) -> Result<(), &'static str> {
        let next = self
            .ast_nodes
            .checked_add(count)
            .ok_or("regex AST node budget exceeded")?;
        if next > MAX_AST_NODES {
            return Err("regex AST node budget exceeded");
        }
        self.ast_nodes = next;
        Ok(())
    }

    fn parse_expr(&mut self) -> Result<RegexNode, &'static str> {
        if self.depth > MAX_GROUP_DEPTH {
            return Err("regex group nesting depth exceeded");
        }
        let mut branches = vec![self.parse_branch()?];
        while self.peek() == Some('|') {
            self.next();
            branches.push(self.parse_branch()?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap_or(RegexNode::Empty))
        } else {
            self.charge_nodes(1)?;
            Ok(RegexNode::Alt(branches))
        }
    }

    fn parse_branch(&mut self) -> Result<RegexNode, &'static str> {
        let mut pieces = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == ')' || ch == '|' {
                break;
            }
            pieces.push(self.parse_piece()?);
        }
        match pieces.len() {
            0 => {
                self.charge_nodes(1)?;
                Ok(RegexNode::Empty)
            }
            1 => Ok(pieces.pop().unwrap_or(RegexNode::Empty)),
            _ => {
                self.charge_nodes(1)?;
                Ok(RegexNode::Seq(pieces))
            }
        }
    }

    fn parse_piece(&mut self) -> Result<RegexNode, &'static str> {
        let atom = self.parse_atom()?;
        let node = match self.peek() {
            Some('*') => {
                self.next();
                self.charge_nodes(1)?;
                RegexNode::ZeroOrMore(Box::new(atom))
            }
            Some('+') => {
                self.next();
                self.charge_nodes(1)?;
                RegexNode::OneOrMore(Box::new(atom))
            }
            Some('?') => {
                self.next();
                self.charge_nodes(1)?;
                RegexNode::ZeroOrOne(Box::new(atom))
            }
            Some('{') => self.parse_repeat_brace(atom)?,
            _ => return Ok(atom),
        };
        if self.peek() == Some('?') {
            self.next();
        }
        Ok(node)
    }

    fn parse_repeat_brace(&mut self, atom: RegexNode) -> Result<RegexNode, &'static str> {
        self.next();
        let min = self.parse_usize()?;
        let max_opt = match self.peek() {
            Some('}') => {
                self.next();
                Some(min)
            }
            Some(',') => {
                self.next();
                if self.peek() == Some('}') {
                    self.next();
                    None
                } else {
                    let max = self.parse_usize()?;
                    if self.next() != Some('}') || max < min {
                        return Err("invalid regex repeat quantifier");
                    }
                    Some(max)
                }
            }
            _ => return Err("unterminated regex repeat quantifier"),
        };
        if min > 32 || max_opt.is_some_and(|m| m > 32) {
            return Err("regex repeat quantifier exceeds limit");
        }

        let atom_size = subtree_size(&atom);
        match max_opt {
            Some(0) => {
                self.charge_nodes(1)?;
                Ok(RegexNode::Empty)
            }
            Some(max) => {
                let opt_count = max - min;
                let extra_clones = max - 1;
                let clone_nodes = atom_size
                    .checked_mul(extra_clones)
                    .ok_or("regex AST node budget exceeded")?;
                let extra_nodes = clone_nodes
                    .checked_add(opt_count)
                    .and_then(|n| n.checked_add(usize::from(max > 1)))
                    .ok_or("regex AST node budget exceeded")?;
                self.charge_nodes(extra_nodes)?;

                if max == 1 {
                    return Ok(if min == 1 {
                        atom
                    } else {
                        RegexNode::ZeroOrOne(Box::new(atom))
                    });
                }

                let mut seq = Vec::with_capacity(max);
                if opt_count == 0 {
                    for _ in 0..(min - 1) {
                        seq.push(atom.clone());
                    }
                    seq.push(atom);
                } else {
                    for _ in 0..min {
                        seq.push(atom.clone());
                    }
                    for _ in 0..(opt_count - 1) {
                        seq.push(RegexNode::ZeroOrOne(Box::new(atom.clone())));
                    }
                    seq.push(RegexNode::ZeroOrOne(Box::new(atom)));
                }
                Ok(RegexNode::Seq(seq))
            }
            None => {
                let clone_nodes = atom_size
                    .checked_mul(min)
                    .ok_or("regex AST node budget exceeded")?;
                let extra_nodes = clone_nodes
                    .checked_add(1 + usize::from(min > 0))
                    .ok_or("regex AST node budget exceeded")?;
                self.charge_nodes(extra_nodes)?;

                if min == 0 {
                    return Ok(RegexNode::ZeroOrMore(Box::new(atom)));
                }
                let mut seq = Vec::with_capacity(min + 1);
                for _ in 0..min {
                    seq.push(atom.clone());
                }
                seq.push(RegexNode::ZeroOrMore(Box::new(atom)));
                Ok(RegexNode::Seq(seq))
            }
        }
    }

    fn parse_usize(&mut self) -> Result<usize, &'static str> {
        let start = self.pos;
        let mut val = 0usize;
        while let Some(c) = self.peek().filter(|c| c.is_ascii_digit()) {
            self.next();
            val = val
                .checked_mul(10)
                .and_then(|v| v.checked_add((c as u8 - b'0') as usize))
                .ok_or("regex integer overflow")?;
        }
        if self.pos > start {
            Ok(val)
        } else {
            Err("expected integer in regex quantifier")
        }
    }

    fn parse_atom(&mut self) -> Result<RegexNode, &'static str> {
        let ch = self.next().ok_or("unexpected end of regex")?;
        match ch {
            '^' => {
                self.charge_nodes(1)?;
                Ok(RegexNode::AnchorStart)
            }
            '$' => {
                self.charge_nodes(1)?;
                Ok(RegexNode::AnchorEnd)
            }
            '.' => {
                self.charge_nodes(1)?;
                Ok(RegexNode::Any)
            }
            '(' => {
                if self.depth >= MAX_GROUP_DEPTH {
                    return Err("regex group nesting depth exceeded");
                }
                self.depth += 1;
                if self.peek() == Some('?') {
                    self.next();
                    match self.peek() {
                        Some(':') => {
                            self.next();
                        }
                        Some('i') => {
                            self.next();
                            if self.peek() == Some(':') {
                                self.next();
                            } else if self.peek() == Some(')') {
                                self.next();
                                self.depth -= 1;
                                self.charge_nodes(1)?;
                                return Ok(RegexNode::Empty);
                            } else {
                                return Err("unsupported inline regex flag");
                            }
                        }
                        _ => return Err("unsupported regex group modifier"),
                    }
                }
                let inner = self.parse_expr()?;
                if self.next() != Some(')') {
                    return Err("unclosed regex group");
                }
                self.depth -= 1;
                Ok(inner)
            }
            '[' => self.parse_char_class(),
            '\\' => self.parse_escape(),
            '*' | '+' | '?' | ')' | '|' => Err("unexpected regex metacharacter"),
            lit => {
                self.charge_nodes(1)?;
                Ok(RegexNode::Char(lit))
            }
        }
    }

    fn parse_escape(&mut self) -> Result<RegexNode, &'static str> {
        let ch = self.next().ok_or("dangling escape in regex")?;
        let atom = match ch {
            'd' => NfaClassAtom::Digit,
            'D' => NfaClassAtom::NonDigit,
            'w' => NfaClassAtom::Word,
            'W' => NfaClassAtom::NonWord,
            's' => NfaClassAtom::Space,
            'S' => NfaClassAtom::NonSpace,
            '0'..='9' => return Err("regex backreferences are not supported"),
            other => {
                self.charge_nodes(1)?;
                return Ok(RegexNode::Char(other));
            }
        };
        self.charge_nodes(1)?;
        Ok(RegexNode::Class {
            negated: false,
            atoms: vec![atom],
        })
    }

    fn parse_char_class(&mut self) -> Result<RegexNode, &'static str> {
        let negated = if self.peek() == Some('^') {
            self.next();
            true
        } else {
            false
        };
        let mut atoms = Vec::new();
        let mut first = true;
        while let Some(ch) = self.next() {
            if ch == ']' && !first {
                return Ok(RegexNode::Class { negated, atoms });
            }
            first = false;
            self.charge_nodes(1)?;
            if ch == '\\' {
                let esc = self
                    .next()
                    .ok_or("dangling escape in regex character class")?;
                atoms.push(match esc {
                    'd' => NfaClassAtom::Digit,
                    'D' => NfaClassAtom::NonDigit,
                    'w' => NfaClassAtom::Word,
                    'W' => NfaClassAtom::NonWord,
                    's' => NfaClassAtom::Space,
                    'S' => NfaClassAtom::NonSpace,
                    other => NfaClassAtom::Range(other, other),
                });
                continue;
            }
            if self.peek() == Some('-') && self.chars.get(self.pos + 1).copied() != Some(']') {
                self.next();
                let end_raw = self.next().ok_or("unterminated regex character range")?;
                let end_ch = if end_raw == '\\' {
                    self.next().ok_or("dangling escape in regex range")?
                } else {
                    end_raw
                };
                if end_ch < ch {
                    return Err("reversed regex character range");
                }
                atoms.push(NfaClassAtom::Range(ch, end_ch));
            } else {
                atoms.push(NfaClassAtom::Range(ch, ch));
            }
        }
        Err("unclosed regex character class")
    }
}

fn emit_nfa(node: &RegexNode, insts: &mut Vec<NfaInst>) -> Option<()> {
    if insts.len() >= MAX_NFA_INSTS {
        return None;
    }
    match node {
        RegexNode::Empty => {}
        RegexNode::AnchorStart => insts.push(NfaInst::AnchorStart),
        RegexNode::AnchorEnd => insts.push(NfaInst::AnchorEnd),
        RegexNode::Any => insts.push(NfaInst::Any),
        RegexNode::Char(c) => insts.push(NfaInst::Char(*c)),
        RegexNode::Class { negated, atoms } => insts.push(NfaInst::Class {
            negated: *negated,
            atoms: atoms.clone(),
        }),
        RegexNode::Seq(items) => {
            for item in items {
                emit_nfa(item, insts)?;
            }
        }
        RegexNode::Alt(branches) => {
            let mut jmps = Vec::new();
            for (idx, branch) in branches.iter().enumerate() {
                if idx + 1 < branches.len() {
                    let split_idx = insts.len();
                    insts.push(NfaInst::Split(0, 0));
                    let b_start = insts.len();
                    emit_nfa(branch, insts)?;
                    let jmp_idx = insts.len();
                    insts.push(NfaInst::Jmp(0));
                    let next_start = insts.len();
                    insts[split_idx] = NfaInst::Split(b_start, next_start);
                    jmps.push(jmp_idx);
                } else {
                    emit_nfa(branch, insts)?;
                }
            }
            let end = insts.len();
            for j in jmps {
                insts[j] = NfaInst::Jmp(end);
            }
        }
        RegexNode::ZeroOrOne(sub) => {
            let split_idx = insts.len();
            insts.push(NfaInst::Split(0, 0));
            let sub_start = insts.len();
            emit_nfa(sub, insts)?;
            insts[split_idx] = NfaInst::Split(sub_start, insts.len());
        }
        RegexNode::ZeroOrMore(sub) => {
            let split_idx = insts.len();
            insts.push(NfaInst::Split(0, 0));
            let sub_start = insts.len();
            emit_nfa(sub, insts)?;
            insts.push(NfaInst::Jmp(split_idx));
            insts[split_idx] = NfaInst::Split(sub_start, insts.len());
        }
        RegexNode::OneOrMore(sub) => {
            let sub_start = insts.len();
            emit_nfa(sub, insts)?;
            let end = insts.len() + 1;
            insts.push(NfaInst::Split(sub_start, end));
        }
    }
    (insts.len() <= MAX_NFA_INSTS).then_some(())
}

fn add_nfa_closure(
    insts: &[NfaInst],
    start_pc: usize,
    pos: usize,
    text_len: usize,
    out: &mut Vec<usize>,
    visited: &mut [bool],
) {
    let mut stack = vec![start_pc];
    while let Some(pc) = stack.pop() {
        if pc >= insts.len() || visited[pc] {
            continue;
        }
        visited[pc] = true;
        match insts[pc] {
            NfaInst::Jmp(t) => stack.push(t),
            NfaInst::Split(a, b) => {
                stack.push(b);
                stack.push(a);
            }
            NfaInst::AnchorStart if pos == 0 => stack.push(pc + 1),
            NfaInst::AnchorEnd if pos == text_len => stack.push(pc + 1),
            NfaInst::AnchorStart | NfaInst::AnchorEnd => {}
            _ => out.push(pc),
        }
    }
}

/// Compiled linear-time Thompson NFA regex with bounded AST and instruction budgets.
#[derive(Debug, Clone)]
pub struct MiniRegex {
    insts: Vec<NfaInst>,
}

impl MiniRegex {
    pub fn compile(pattern: &str) -> Result<Self, &'static str> {
        let pat = pattern.trim();
        if pat.is_empty() {
            return Err("empty regex pattern");
        }
        let pat_chars: Vec<char> = pat.chars().collect();
        let mut parser = Parser {
            chars: &pat_chars,
            pos: 0,
            depth: 0,
            ast_nodes: 0,
        };
        let ast = parser.parse_expr()?;
        if parser.pos != pat_chars.len() {
            return Err("unexpected trailing characters in regex");
        }
        let mut insts = Vec::new();
        emit_nfa(&ast, &mut insts).ok_or("regex NFA instruction limit exceeded")?;
        insts.push(NfaInst::Match);
        Ok(Self { insts })
    }

    pub fn is_match(&self, text: &str) -> bool {
        let dom_chars: Vec<char> = text.chars().collect();
        let text_len = dom_chars.len();
        let mut curr = Vec::new();
        let mut next = Vec::new();
        let mut visited = vec![false; self.insts.len()];

        for pos in 0..=text_len {
            visited.fill(false);
            for &pc in &curr {
                visited[pc] = true;
            }
            add_nfa_closure(&self.insts, 0, pos, text_len, &mut curr, &mut visited);
            if curr
                .iter()
                .any(|&pc| matches!(self.insts[pc], NfaInst::Match))
            {
                return true;
            }
            let Some(&ch) = dom_chars.get(pos) else {
                break;
            };
            next.clear();
            visited.fill(false);
            for &pc in &curr {
                let matched = match &self.insts[pc] {
                    NfaInst::Any => true,
                    NfaInst::Char(c) => ch.eq_ignore_ascii_case(c),
                    NfaInst::Class { negated, atoms } => {
                        let any = atoms.iter().any(|a| a.matches(ch));
                        if *negated {
                            !any
                        } else {
                            any
                        }
                    }
                    _ => false,
                };
                if matched {
                    add_nfa_closure(
                        &self.insts,
                        pc + 1,
                        pos + 1,
                        text_len,
                        &mut next,
                        &mut visited,
                    );
                }
            }
            std::mem::swap(&mut curr, &mut next);
        }
        false
    }
}

/// Pure-Rust linear-time Thompson NFA matcher for `DOMAIN-REGEX` rules (ReDoS-free).
pub fn domain_regex_matches(domain: &str, pattern: &str) -> bool {
    let dom = domain.trim().trim_end_matches('.');
    if dom.is_empty() {
        return false;
    }
    MiniRegex::compile(pattern).is_ok_and(|re| re.is_match(dom))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn nested_repeat_quantifiers_fail_fast_without_ast_blowup() {
        for malicious in ["((((a{32}){32}){32}){32})", "((a{16}){16}){16}"] {
            let started = Instant::now();
            let result = MiniRegex::compile(malicious);
            let elapsed = started.elapsed();
            assert!(
                result.is_err(),
                "expected compile Err for exponential repeat pattern '{malicious}'"
            );
            assert!(
                elapsed < Duration::from_millis(50),
                "expected fast rejection (<50ms) for '{malicious}', took {elapsed:?}"
            );
        }
    }

    #[test]
    fn normal_bounded_repeats_and_domain_patterns_still_match() {
        let re = MiniRegex::compile(r"^api-\d{1,3}\.macaron\.dev$").expect("valid pattern");
        assert!(re.is_match("api-42.macaron.dev"));
        assert!(!re.is_match("api-1234.macaron.dev"));
        assert!(domain_regex_matches("aaab", "^a{2,4}b$"));
        assert!(domain_regex_matches("aaaa", "^a{2,}$"));
        assert!(!domain_regex_matches("a", "^a{2,}$"));
        assert!(domain_regex_matches("b", "^a{0}b$"));
    }
}
