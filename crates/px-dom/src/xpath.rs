//! XPath 1.0 (W3C, 16 November 1999) on a document, as `document.evaluate` has it.
//!
//! Names in an HTML document are matched as HTML says ("interactions with XPath"): one
//! without a prefix is for elements of HTML, whatever its case.
//!
//! Expressions come from web pages. One can neither nest deeper than [`MAX_DEPTH`] nor look
//! at more nodes than [`MAX_WORK`].

use std::cell::{Cell, OnceCell};
use std::collections::HashMap;

use html5ever::ns;

use crate::arena::Arena;
use crate::handle::NodeId;
use crate::node::{Node, NodeData};
use crate::{QualName, text_of};

/// The longest expression that is read, in bytes.
pub const MAX_LENGTH: usize = 64 << 10;
/// How deep one may nest.
pub const MAX_DEPTH: usize = 64;
/// How many nodes one may look at.
pub const MAX_WORK: u64 = 10_000_000;

/// Why there is no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// It is no expression.
    Syntax,
    /// It uses a prefix that nobody has given a meaning.
    Prefix,
    /// It is too long, too deep or too much work.
    TooMuch,
}

/// A node, or an attribute of one, which is a node to XPath.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Found {
    Node(NodeId),
    Attribute(NodeId, QualName),
}

/// What an expression comes to.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// Nodes, in the order of the document.
    Nodes(Vec<Found>),
    Number(f64),
    Text(String),
    Truth(bool),
}

// ---- reading -----------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Token {
    /// `(`, `)`, `[`, `]`, `.`, `..`, `@`, `,`, `::`, and the operators.
    Sign(&'static str),
    /// A name as it stands: `a`, `a:b`, `a:*`, `*`.
    Name(Option<String>, String),
    Number(f64),
    Text(String),
    Variable,
}

const SIGNS: &[&str] = &[
    "::", "..", "//", "!=", "<=", ">=", "(", ")", "[", "]", ".", "@", ",", "/", "|", "+", "-", "=",
    "<", ">",
];

fn is_name_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn is_name_part(c: char) -> bool {
    is_name_start(c) || c.is_numeric() || matches!(c, '-' | '.' | '\u{B7}')
}

fn name_at(text: &str) -> Option<&str> {
    let end = text.find(|c| !is_name_part(c)).unwrap_or(text.len());
    text.get(..end).filter(|n| n.starts_with(is_name_start))
}

/// Whether what follows this is an operator (3.7).
fn ends_operand(last: Option<&Token>) -> bool {
    !matches!(
        last,
        None | Some(Token::Sign(
            "@" | "::"
                | "("
                | "["
                | ","
                | "/"
                | "//"
                | "|"
                | "+"
                | "-"
                | "="
                | "!="
                | "<"
                | "<="
                | ">"
                | ">="
                | "and"
                | "or"
                | "mod"
                | "div"
                | "*"
        ))
    )
}

fn tokens(text: &str) -> Result<Vec<Token>, Refused> {
    let mut out: Vec<Token> = Vec::new();
    let mut rest = text;
    let space = |c: char| matches!(c, ' ' | '\t' | '\r' | '\n');
    loop {
        rest = rest.trim_start_matches(space);
        let Some(first) = rest.chars().next() else {
            return Ok(out);
        };
        let after = |n: usize| rest.get(n..).ok_or(Refused::Syntax);
        let digit = |s: &str| s.starts_with(|c: char| c.is_ascii_digit());
        if digit(rest) || (first == '.' && digit(after(1)?)) {
            let whole = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            let mut end = whole;
            if after(whole)?.starts_with('.') {
                let part = after(whole + 1)?;
                let n = part
                    .find(|c: char| !c.is_ascii_digit())
                    .unwrap_or(part.len());
                end = whole + 1 + n;
            }
            let number = rest.get(..end).and_then(|n| n.parse().ok());
            out.push(Token::Number(number.ok_or(Refused::Syntax)?));
            rest = after(end)?;
            continue;
        }
        if matches!(first, '"' | '\'') {
            let inside = after(1)?;
            let (text, more) = inside.split_once(first).ok_or(Refused::Syntax)?;
            out.push(Token::Text(text.to_owned()));
            rest = more;
            continue;
        }
        if first == '$' {
            let name = name_at(after(1)?).ok_or(Refused::Syntax)?;
            rest = after(1 + name.len())?;
            out.push(Token::Variable);
            continue;
        }
        if first == '*' {
            let is_operator = ends_operand(out.last());
            out.push(if is_operator {
                Token::Sign("*")
            } else {
                Token::Name(None, "*".to_owned())
            });
            rest = after(1)?;
            continue;
        }
        if let Some(sign) = SIGNS.iter().find(|s| rest.starts_with(**s)) {
            out.push(Token::Sign(sign));
            rest = after(sign.len())?;
            continue;
        }
        let name = name_at(rest).ok_or(Refused::Syntax)?;
        rest = after(name.len())?;
        if ends_operand(out.last()) {
            let word = ["and", "or", "mod", "div"].iter().find(|w| **w == name);
            out.push(Token::Sign(word.ok_or(Refused::Syntax)?));
            continue;
        }
        let more = rest.strip_prefix(':').filter(|m| !m.starts_with(':'));
        let local = more.and_then(|m| {
            if m.starts_with('*') {
                Some("*")
            } else {
                name_at(m)
            }
        });
        match local {
            Some(local) => {
                rest = rest.get(1 + local.len()..).ok_or(Refused::Syntax)?;
                out.push(Token::Name(Some(name.to_owned()), local.to_owned()));
            }
            None => out.push(Token::Name(None, name.to_owned())),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Ancestor,
    AncestorOrSelf,
    Attribute,
    Child,
    Descendant,
    DescendantOrSelf,
    Following,
    FollowingSibling,
    Namespace,
    Parent,
    Preceding,
    PrecedingSibling,
    Self_,
}

impl Axis {
    fn of(name: &str) -> Option<Axis> {
        Some(match name {
            "ancestor" => Axis::Ancestor,
            "ancestor-or-self" => Axis::AncestorOrSelf,
            "attribute" => Axis::Attribute,
            "child" => Axis::Child,
            "descendant" => Axis::Descendant,
            "descendant-or-self" => Axis::DescendantOrSelf,
            "following" => Axis::Following,
            "following-sibling" => Axis::FollowingSibling,
            "namespace" => Axis::Namespace,
            "parent" => Axis::Parent,
            "preceding" => Axis::Preceding,
            "preceding-sibling" => Axis::PrecedingSibling,
            "self" => Axis::Self_,
            _ => return None,
        })
    }

    /// Whether positions on it count towards the beginning of the document.
    fn is_reverse(self) -> bool {
        matches!(
            self,
            Axis::Ancestor | Axis::AncestorOrSelf | Axis::Preceding | Axis::PrecedingSibling
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Test {
    /// An element, or an attribute on that axis: its prefix and its name, `*` for any.
    Name(Option<String>, String),
    Any,
    Text,
    Comment,
    Instruction(Option<String>),
}

#[derive(Clone, Debug)]
struct Step {
    axis: Axis,
    test: Test,
    predicates: Vec<Expr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Or,
    And,
    Equal,
    Unequal,
    Less,
    LessOrEqual,
    More,
    MoreOrEqual,
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    Union,
}

/// The operators from the loosest to the tightest.
const LEVELS: &[&[(&str, Op)]] = &[
    &[("or", Op::Or)],
    &[("and", Op::And)],
    &[("=", Op::Equal), ("!=", Op::Unequal)],
    &[
        ("<=", Op::LessOrEqual),
        (">=", Op::MoreOrEqual),
        ("<", Op::Less),
        (">", Op::More),
    ],
    &[("+", Op::Add), ("-", Op::Subtract)],
    &[
        ("*", Op::Multiply),
        ("div", Op::Divide),
        ("mod", Op::Remainder),
    ],
];

#[derive(Clone, Debug)]
enum Expr {
    /// The first, and what is done to it with others, one after the other.
    Chain(Box<Expr>, Vec<(Op, Expr)>),
    Negative(Box<Expr>),
    /// Steps from the root of the tree, or from where one is.
    Path(bool, Vec<Step>),
    /// Something else, some of it, and steps from there.
    From(Box<Expr>, Vec<Expr>, Vec<Step>),
    Number(f64),
    Text(String),
    Call(String, Vec<Expr>),
}

impl Expr {
    /// Whether, as a predicate, it is about a place in a list and not only about the node.
    fn is_about_places(&self) -> bool {
        let is_true_or_false = match self {
            Expr::Chain(_, rest) => rest.first().is_some_and(|(op, _)| {
                use Op::*;
                matches!(
                    op,
                    Or | And | Equal | Unequal | Less | LessOrEqual | More | MoreOrEqual | Union
                )
            }),
            Expr::Path(..) | Expr::From(..) | Expr::Text(_) => true,
            Expr::Number(_) | Expr::Negative(_) => false,
            Expr::Call(name, _) => !matches!(
                &**name,
                "last"
                    | "position"
                    | "count"
                    | "number"
                    | "sum"
                    | "floor"
                    | "ceiling"
                    | "round"
                    | "string-length"
            ),
        };
        !is_true_or_false || self.asks_for_place()
    }

    fn asks_for_place(&self) -> bool {
        match self {
            Expr::Chain(a, rest) => {
                a.asks_for_place() || rest.iter().any(|(_, b)| b.asks_for_place())
            }
            Expr::Negative(a) | Expr::From(a, _, _) => a.asks_for_place(),
            Expr::Call(name, all) => {
                matches!(&**name, "position" | "last") || all.iter().any(Expr::asks_for_place)
            }
            Expr::Path(..) | Expr::Number(_) | Expr::Text(_) => false,
        }
    }

    fn prefixes(&self, out: &mut Vec<String>) {
        let of_steps = |steps: &[Step], out: &mut Vec<String>| {
            for s in steps {
                if let Test::Name(Some(p), _) = &s.test
                    && !out.contains(p)
                {
                    out.push(p.clone());
                }
                s.predicates.iter().for_each(|p| p.prefixes(out));
            }
        };
        match self {
            Expr::Chain(a, rest) => {
                a.prefixes(out);
                rest.iter().for_each(|(_, b)| b.prefixes(out));
            }
            Expr::Negative(a) => a.prefixes(out),
            Expr::Path(_, steps) => of_steps(steps, out),
            Expr::From(a, predicates, steps) => {
                a.prefixes(out);
                predicates.iter().for_each(|p| p.prefixes(out));
                of_steps(steps, out);
            }
            Expr::Call(_, all) => all.iter().for_each(|a| a.prefixes(out)),
            Expr::Number(_) | Expr::Text(_) => {}
        }
    }
}

struct Parser {
    tokens: std::iter::Peekable<std::vec::IntoIter<Token>>,
    /// The token after the next, which tells a function from a name.
    ahead: std::vec::IntoIter<Token>,
    deep: usize,
}

type Read<T> = Result<T, Refused>;

impl Parser {
    fn next(&mut self) -> Option<Token> {
        self.ahead.next();
        self.tokens.next()
    }

    fn is(&mut self, sign: &str) -> bool {
        matches!(self.tokens.peek(), Some(Token::Sign(s)) if *s == sign)
    }

    fn take(&mut self, sign: &str) -> bool {
        let is = self.is(sign);
        if is {
            self.next();
        }
        is
    }

    fn expect(&mut self, sign: &str) -> Read<()> {
        self.take(sign).then_some(()).ok_or(Refused::Syntax)
    }

    /// Whether the token after the next is this.
    fn is_after(&self, sign: &str) -> bool {
        matches!(self.ahead.as_slice().first(), Some(Token::Sign(s)) if *s == sign)
    }

    fn expression(&mut self) -> Read<Expr> {
        self.deep += 1;
        if self.deep > MAX_DEPTH {
            return Err(Refused::TooMuch);
        }
        let out = self.level(LEVELS);
        self.deep -= 1;
        out
    }

    fn level(&mut self, levels: &[&[(&str, Op)]]) -> Read<Expr> {
        let Some((here, tighter)) = levels.split_first() else {
            return self.negative();
        };
        let first = self.level(tighter)?;
        let mut rest = Vec::new();
        while let Some((_, op)) = here.iter().find(|(sign, _)| self.is(sign)) {
            self.next();
            rest.push((*op, self.level(tighter)?));
        }
        Ok(chain(first, rest))
    }

    fn negative(&mut self) -> Read<Expr> {
        let mut odd = None;
        while self.take("-") {
            odd = Some(!odd.unwrap_or(false));
        }
        let first = self.path()?;
        let mut rest = Vec::new();
        while self.take("|") {
            rest.push((Op::Union, self.path()?));
        }
        let of = chain(first, rest);
        Ok(match odd {
            None => of,
            Some(true) => Expr::Negative(Box::new(of)),
            // It is a number all the same.
            Some(false) => Expr::Negative(Box::new(Expr::Negative(Box::new(of)))),
        })
    }

    fn path(&mut self) -> Read<Expr> {
        let own = match self.tokens.peek() {
            Some(Token::Number(n)) => Some(Expr::Number(*n)),
            Some(Token::Text(t)) => Some(Expr::Text(t.clone())),
            // Nobody can give one a value here.
            Some(Token::Variable) => return Err(Refused::Syntax),
            _ => None,
        };
        let kinds = ["comment", "text", "processing-instruction", "node"];
        let start = if let Some(own) = own {
            self.next();
            own
        } else if self.take("(") {
            let inside = self.expression()?;
            self.expect(")")?;
            inside
        } else if self.is_after("(")
            && let Some(Token::Name(None, name)) = self.tokens.peek().cloned()
            && !kinds.contains(&&*name)
        {
            self.next();
            self.next();
            let mut all = Vec::new();
            if !self.take(")") {
                loop {
                    all.push(self.expression()?);
                    if self.take(")") {
                        break;
                    }
                    self.expect(",")?;
                }
            }
            check_call(&name, all.len())?;
            Expr::Call(name, all)
        } else {
            return self.location();
        };
        let predicates = self.predicates()?;
        let steps = if self.is("/") || self.is("//") {
            self.steps(Vec::new())?
        } else {
            Vec::new()
        };
        if predicates.is_empty() && steps.is_empty() {
            return Ok(start);
        }
        Ok(Expr::From(Box::new(start), predicates, steps))
    }

    fn location(&mut self) -> Read<Expr> {
        if self.is("//") {
            return Ok(Expr::Path(true, self.steps(Vec::new())?));
        }
        let from_root = self.take("/");
        let is_step = matches!(
            self.tokens.peek(),
            Some(Token::Name(..) | Token::Sign("." | ".." | "@"))
        );
        if !is_step {
            // The root and nothing more is a path; nothing at all is none.
            return if from_root {
                Ok(Expr::Path(true, Vec::new()))
            } else {
                Err(Refused::Syntax)
            };
        }
        let first = vec![self.step()?];
        Ok(Expr::Path(from_root, self.steps(first)?))
    }

    /// More steps, each after a `/` or a `//`.
    fn steps(&mut self, mut out: Vec<Step>) -> Read<Vec<Step>> {
        loop {
            if self.take("//") {
                let mut next = self.step()?;
                // All below, one level at a time, is all below: far less work, and the
                // same unless somebody counts within each level.
                if next.axis == Axis::Child && !next.predicates.iter().any(Expr::is_about_places) {
                    next.axis = Axis::Descendant;
                } else {
                    out.push(Step {
                        axis: Axis::DescendantOrSelf,
                        test: Test::Any,
                        predicates: Vec::new(),
                    });
                }
                out.push(next);
            } else if self.take("/") {
                out.push(self.step()?);
            } else {
                return Ok(out);
            }
        }
    }

    fn step(&mut self) -> Read<Step> {
        let short = |axis| Step {
            axis,
            test: Test::Any,
            predicates: Vec::new(),
        };
        if self.take(".") {
            return Ok(short(Axis::Self_));
        }
        if self.take("..") {
            return Ok(short(Axis::Parent));
        }
        let mut axis = Axis::Child;
        if self.take("@") {
            axis = Axis::Attribute;
        } else if self.is_after("::") {
            let Some(Token::Name(None, name)) = self.next() else {
                return Err(Refused::Syntax);
            };
            axis = Axis::of(&name).ok_or(Refused::Syntax)?;
            self.next();
        }
        let Some(Token::Name(prefix, name)) = self.next() else {
            return Err(Refused::Syntax);
        };
        let test = if prefix.is_none() && self.take("(") {
            let test = match &*name {
                "node" => Test::Any,
                "text" => Test::Text,
                "comment" => Test::Comment,
                "processing-instruction" => {
                    let target = match self.tokens.peek() {
                        Some(Token::Text(t)) => Some(t.clone()),
                        _ => None,
                    };
                    if target.is_some() {
                        self.next();
                    }
                    Test::Instruction(target)
                }
                _ => return Err(Refused::Syntax),
            };
            self.expect(")")?;
            test
        } else {
            Test::Name(prefix, name)
        };
        Ok(Step {
            axis,
            test,
            predicates: self.predicates()?,
        })
    }

    fn predicates(&mut self) -> Read<Vec<Expr>> {
        let mut out = Vec::new();
        while self.take("[") {
            out.push(self.expression()?);
            self.expect("]")?;
        }
        Ok(out)
    }
}

fn chain(first: Expr, rest: Vec<(Op, Expr)>) -> Expr {
    if rest.is_empty() {
        first
    } else {
        Expr::Chain(Box::new(first), rest)
    }
}

/// Whether there is such a function, and it takes this many arguments.
fn check_call(name: &str, count: usize) -> Read<()> {
    let takes = match name {
        "last" | "position" | "true" | "false" => 0..=0,
        "local-name" | "namespace-uri" | "name" | "string" | "string-length"
        | "normalize-space" | "number" => 0..=1,
        "count" | "id" | "boolean" | "not" | "lang" | "sum" | "floor" | "ceiling" | "round" => {
            1..=1
        }
        "starts-with" | "contains" | "substring-before" | "substring-after" => 2..=2,
        "substring" => 2..=3,
        "translate" => 3..=3,
        "concat" => 2..=usize::MAX,
        _ => return Err(Refused::Syntax),
    };
    takes.contains(&count).then_some(()).ok_or(Refused::Syntax)
}

/// An expression that has been read.
#[derive(Clone, Debug)]
pub struct Expression {
    all: Expr,
    /// What its prefixes stand for.
    prefixes: HashMap<String, String>,
}

impl Expression {
    /// Read an expression.
    ///
    /// # Errors
    ///
    /// When it is none, or one of a size that is refused.
    pub fn read(text: &str) -> Result<Expression, Refused> {
        if text.len() > MAX_LENGTH {
            return Err(Refused::TooMuch);
        }
        let tokens = tokens(text)?;
        let mut ahead = tokens.clone().into_iter();
        ahead.next();
        let mut p = Parser {
            tokens: tokens.into_iter().peekable(),
            ahead,
            deep: 0,
        };
        let all = p.expression()?;
        if p.next().is_some() {
            return Err(Refused::Syntax);
        }
        Ok(Expression {
            all,
            prefixes: HashMap::new(),
        })
    }

    /// The prefixes in it, each of which needs a meaning before it is evaluated.
    #[must_use]
    pub fn prefixes(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.all.prefixes(&mut out);
        out
    }

    /// Say what namespace a prefix is for.
    pub fn give(&mut self, prefix: String, namespace: String) {
        self.prefixes.insert(prefix, namespace);
    }

    /// What it comes to at a node.
    ///
    /// # Errors
    ///
    /// When a prefix has no meaning, something that is no nodes is used as if it were, or it
    /// is too much work.
    pub fn at(&self, arena: &Arena, node: &Found) -> Result<Value, Refused> {
        self.at_within(arena, node, MAX_WORK)
    }

    /// [`Self::at`], looking at no more than so many nodes.
    ///
    /// # Errors
    ///
    /// The same.
    pub fn at_within(&self, arena: &Arena, node: &Found, work: u64) -> Result<Value, Refused> {
        let eval = Eval {
            arena,
            prefixes: &self.prefixes,
            places: OnceCell::new(),
            node: node.clone(),
            left: Cell::new(work),
        };
        eval.of(
            &self.all,
            &At {
                node: node.clone(),
                place: 1,
                count: 1,
            },
        )
    }
}

// ---- evaluating --------------------------------------------------------------------

struct At {
    node: Found,
    place: usize,
    count: usize,
}

struct Eval<'a> {
    arena: &'a Arena,
    prefixes: &'a HashMap<String, String>,
    /// Where each node of the tree is, once somebody has to know.
    places: OnceCell<HashMap<NodeId, usize>>,
    node: Found,
    left: Cell<u64>,
}

impl Value {
    #[must_use]
    pub fn truth(&self) -> bool {
        match self {
            Value::Nodes(n) => !n.is_empty(),
            Value::Number(n) => *n != 0.0 && !n.is_nan(),
            Value::Text(t) => !t.is_empty(),
            Value::Truth(b) => *b,
        }
    }

    #[must_use]
    pub fn text(&self, arena: &Arena) -> String {
        match self {
            Value::Nodes(n) => n.first().map(|n| n.text(arena)).unwrap_or_default(),
            Value::Number(n) => number_text(*n),
            Value::Text(t) => t.clone(),
            Value::Truth(b) => b.to_string(),
        }
    }

    #[must_use]
    pub fn number(&self, arena: &Arena) -> f64 {
        match self {
            Value::Number(n) => *n,
            Value::Truth(b) => f64::from(u8::from(*b)),
            _ => text_number(&self.text(arena)),
        }
    }
}

fn number_text(n: f64) -> String {
    if n.is_nan() {
        "NaN".to_owned()
    } else if n.is_infinite() {
        if n > 0.0 { "Infinity" } else { "-Infinity" }.to_owned()
    } else if n == 0.0 {
        "0".to_owned()
    } else {
        n.to_string()
    }
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

fn text_number(text: &str) -> f64 {
    let text = text.trim_matches(is_space);
    let digits = text.strip_prefix('-').unwrap_or(text);
    let plain = digits.chars().all(|c| c.is_ascii_digit() || c == '.');
    if !plain || !digits.contains(|c: char| c.is_ascii_digit()) {
        return f64::NAN;
    }
    text.parse().unwrap_or(f64::NAN)
}

impl Found {
    /// The node, or that of the attribute.
    #[must_use]
    pub fn node(&self) -> NodeId {
        match self {
            Found::Node(id) | Found::Attribute(id, _) => *id,
        }
    }

    /// Its text (5, "string-value").
    #[must_use]
    pub fn text(&self, arena: &Arena) -> String {
        match self {
            Found::Node(id) => match arena.get(*id).map(Node::data) {
                Some(NodeData::Comment { contents }) => contents.to_string(),
                Some(NodeData::ProcessingInstruction { contents, .. }) => contents.to_string(),
                _ => text_of(arena, *id),
            },
            Found::Attribute(id, name) => {
                let attrs = arena.get(*id).and_then(Node::attrs).unwrap_or_default();
                let found = attrs.iter().find(|a| a.name == *name);
                found.map(|a| a.value.to_string()).unwrap_or_default()
            }
        }
    }
}

type Done<T> = Result<T, Refused>;

impl Eval<'_> {
    /// Count work done.
    fn work(&self, nodes: usize) -> Done<()> {
        let nodes = u64::try_from(nodes).unwrap_or(u64::MAX);
        let left = self.left.get().checked_sub(nodes).ok_or(Refused::TooMuch)?;
        self.left.set(left);
        Ok(())
    }

    fn of(&self, e: &Expr, at: &At) -> Done<Value> {
        self.work(1)?;
        Ok(match e {
            Expr::Number(n) => Value::Number(*n),
            Expr::Text(t) => Value::Text(t.clone()),
            Expr::Negative(e) => Value::Number(-self.number(e, at)?),
            Expr::Path(from_root, steps) => {
                let start = if *from_root {
                    Found::Node(self.arena.root_of(at.node.node()))
                } else {
                    at.node.clone()
                };
                Value::Nodes(self.steps(vec![start], steps)?)
            }
            Expr::From(e, predicates, steps) => {
                let Value::Nodes(mut nodes) = self.of(e, at)? else {
                    return Err(Refused::Syntax);
                };
                for p in predicates {
                    nodes = self.those(nodes, p)?;
                }
                Value::Nodes(self.steps(nodes, steps)?)
            }
            Expr::Chain(first, rest) => {
                let mut had = self.of(first, at)?;
                for (op, e) in rest {
                    // What cannot change the answer is not looked at.
                    had = match op {
                        Op::Or => Value::Truth(had.truth() || self.of(e, at)?.truth()),
                        Op::And => Value::Truth(had.truth() && self.of(e, at)?.truth()),
                        _ => self.both(*op, had, self.of(e, at)?)?,
                    };
                }
                had
            }
            Expr::Call(name, all) => self.call(name, all, at)?,
        })
    }

    fn number(&self, e: &Expr, at: &At) -> Done<f64> {
        Ok(self.of(e, at)?.number(self.arena))
    }

    fn text(&self, e: &Expr, at: &At) -> Done<String> {
        Ok(self.of(e, at)?.text(self.arena))
    }

    fn both(&self, op: Op, a: Value, b: Value) -> Done<Value> {
        let (x, y) = match op {
            Op::Union => {
                let (Value::Nodes(mut a), Value::Nodes(b)) = (a, b) else {
                    return Err(Refused::Syntax);
                };
                a.extend(b);
                return Ok(Value::Nodes(self.in_order(a)?));
            }
            Op::Add | Op::Subtract | Op::Multiply | Op::Divide | Op::Remainder => {
                (a.number(self.arena), b.number(self.arena))
            }
            _ => return self.compare(op, &a, &b).map(Value::Truth),
        };
        Ok(Value::Number(match op {
            Op::Add => x + y,
            Op::Subtract => x - y,
            Op::Multiply => x * y,
            Op::Divide => x / y,
            _ => x % y,
        }))
    }

    /// 3.4: nodes compare as any one of them does.
    fn compare(&self, op: Op, a: &Value, b: &Value) -> Done<bool> {
        let is_equality = matches!(op, Op::Equal | Op::Unequal);
        let numbers = |x: f64, y: f64| match op {
            Op::Equal => x == y,
            Op::Unequal => x != y,
            Op::Less => x < y,
            Op::LessOrEqual => x <= y,
            Op::More => x > y,
            _ => x >= y,
        };
        let texts = |x: &str, y: &str| match op {
            Op::Equal => x == y,
            Op::Unequal => x != y,
            _ => numbers(text_number(x), text_number(y)),
        };
        let all = |n: &[Found]| -> Done<Vec<String>> {
            self.work(n.len())?;
            Ok(n.iter().map(|n| n.text(self.arena)).collect())
        };
        Ok(match (a, b) {
            (Value::Nodes(a), Value::Nodes(b)) => {
                let (a, b) = (all(a)?, all(b)?);
                self.work(a.len().saturating_mul(b.len()))?;
                a.iter().any(|x| b.iter().any(|y| texts(x, y)))
            }
            (Value::Nodes(_), Value::Truth(_)) | (Value::Truth(_), Value::Nodes(_)) => {
                let truth = |v: &Value| f64::from(u8::from(v.truth()));
                numbers(truth(a), truth(b))
            }
            (Value::Nodes(n), Value::Number(y)) => {
                all(n)?.iter().any(|x| numbers(text_number(x), *y))
            }
            (Value::Number(x), Value::Nodes(n)) => {
                all(n)?.iter().any(|y| numbers(*x, text_number(y)))
            }
            (Value::Nodes(n), Value::Text(y)) => all(n)?.iter().any(|x| texts(x, y)),
            (Value::Text(x), Value::Nodes(n)) => all(n)?.iter().any(|y| texts(x, y)),
            (Value::Truth(_), _) | (_, Value::Truth(_)) if is_equality => {
                (a.truth() == b.truth()) == (op == Op::Equal)
            }
            (Value::Text(x), Value::Text(y)) => texts(x, y),
            _ => numbers(a.number(self.arena), b.number(self.arena)),
        })
    }

    /// Nodes in the order of the document, each once.
    fn in_order(&self, mut nodes: Vec<Found>) -> Done<Vec<Found>> {
        if nodes.len() < 2 {
            return Ok(nodes);
        }
        self.work(nodes.len())?;
        let places = match self.places.get() {
            Some(p) => p,
            None => {
                let all = self.arena.descendants(self.arena.root_of(self.node.node()));
                let places: HashMap<NodeId, usize> = all.zip(0..).collect();
                self.work(places.len())?;
                self.places.get_or_init(|| places)
            }
        };
        let key = |n: &Found| {
            let place = places.get(&n.node()).copied().unwrap_or(usize::MAX);
            let within = match n {
                Found::Node(_) => 0,
                Found::Attribute(id, name) => {
                    let attrs = self
                        .arena
                        .get(*id)
                        .and_then(Node::attrs)
                        .unwrap_or_default();
                    1 + attrs.iter().position(|a| a.name == *name).unwrap_or(0)
                }
            };
            (place, within)
        };
        nodes.sort_by_cached_key(key);
        nodes.dedup();
        Ok(nodes)
    }

    fn steps(&self, mut nodes: Vec<Found>, steps: &[Step]) -> Done<Vec<Found>> {
        for step in steps {
            let mut out = Vec::new();
            let alone = nodes.len() < 2;
            for n in &nodes {
                let mut found = self.on_axis(n, step)?;
                for p in &step.predicates {
                    found = self.those(found, p)?;
                }
                if alone && step.axis.is_reverse() {
                    found.reverse();
                }
                out.append(&mut found);
            }
            nodes = if alone { out } else { self.in_order(out)? };
        }
        Ok(nodes)
    }

    /// Those that a predicate is true of. One that is a number is about the place.
    fn those(&self, nodes: Vec<Found>, predicate: &Expr) -> Done<Vec<Found>> {
        let count = nodes.len();
        let mut out = Vec::new();
        for (i, node) in nodes.into_iter().enumerate() {
            let at = At {
                node,
                place: i + 1,
                count,
            };
            let keep = match self.of(predicate, &at)? {
                Value::Number(n) => n == at.place as f64,
                other => other.truth(),
            };
            if keep {
                out.push(at.node);
            }
        }
        Ok(out)
    }

    /// What is on an axis and passes the test, nearest first.
    fn on_axis(&self, from: &Found, step: &Step) -> Done<Vec<Found>> {
        let a = self.arena;
        let id = match from {
            Found::Node(id) => *id,
            Found::Attribute(owner, _) => {
                // It has a parent and no children, and what follows its element's tag
                // follows it.
                let all: Vec<NodeId> = match step.axis {
                    Axis::Parent => vec![*owner],
                    Axis::Ancestor => a.ancestors(*owner).collect(),
                    Axis::AncestorOrSelf => a.ancestors(*owner).collect(),
                    Axis::Following => {
                        let below = a.descendants(*owner).skip(1);
                        below.chain(self.following(*owner)).collect()
                    }
                    Axis::Preceding => self.preceding(*owner),
                    _ => Vec::new(),
                };
                let is_self = matches!(
                    step.axis,
                    Axis::Self_ | Axis::AncestorOrSelf | Axis::DescendantOrSelf
                );
                let mut out: Vec<Found> = Vec::new();
                if is_self && step.test == Test::Any {
                    out.push(from.clone());
                }
                let up = matches!(step.axis, Axis::Ancestor | Axis::AncestorOrSelf);
                let all = up.then_some(*owner).into_iter().chain(all);
                out.extend(self.passing(all, step)?);
                return Ok(out);
            }
        };
        let siblings = |after: bool| -> Vec<NodeId> {
            let Some(parent) = a.get(id).and_then(Node::parent) else {
                return Vec::new();
            };
            let mut before: Vec<NodeId> = Vec::new();
            let mut all = a.child_ids(parent);
            before.extend(all.by_ref().take_while(|c| *c != id));
            if after {
                return all.collect();
            }
            before.reverse();
            before
        };
        match step.axis {
            Axis::Self_ => self.passing(std::iter::once(id), step),
            Axis::Child => self.passing(a.child_ids(id), step),
            Axis::Parent => self.passing(a.get(id).and_then(Node::parent).into_iter(), step),
            Axis::Descendant => self.passing(a.descendants(id).skip(1), step),
            Axis::DescendantOrSelf => self.passing(a.descendants(id), step),
            Axis::Ancestor => self.passing(self.up(id), step),
            Axis::AncestorOrSelf => self.passing(std::iter::once(id).chain(self.up(id)), step),
            Axis::FollowingSibling => self.passing(siblings(true).into_iter(), step),
            Axis::PrecedingSibling => self.passing(siblings(false).into_iter(), step),
            Axis::Following => self.passing(self.following(id), step),
            Axis::Preceding => self.passing(self.preceding(id).into_iter(), step),
            Axis::Namespace => Ok(Vec::new()),
            Axis::Attribute => {
                let attrs = a.get(id).and_then(Node::attrs).unwrap_or_default();
                self.work(attrs.len())?;
                let mut out = Vec::new();
                for attr in attrs {
                    if self.is_attribute(id, &attr.name, &step.test)? {
                        out.push(Found::Attribute(id, attr.name.clone()));
                    }
                }
                Ok(out)
            }
        }
    }

    fn up(&self, id: NodeId) -> impl Iterator<Item = NodeId> {
        self.arena.ancestors(id).filter(move |a| *a != id)
    }

    /// All that begin after the end of this one.
    fn following(&self, id: NodeId) -> impl Iterator<Item = NodeId> {
        let a = self.arena;
        let around = std::iter::once(id).chain(self.up(id));
        around.flat_map(move |at| {
            let parent = a.get(at).and_then(Node::parent);
            let all = parent.into_iter().flat_map(move |p| a.child_ids(p));
            all.skip_while(move |c| *c != at)
                .skip(1)
                .flat_map(move |c| a.descendants(c))
        })
    }

    /// All that end before the beginning of this one, the last first.
    fn preceding(&self, id: NodeId) -> Vec<NodeId> {
        let a = self.arena;
        let above: Vec<NodeId> = self.up(id).collect();
        let all = a.descendants(a.root_of(id)).take_while(|n| *n != id);
        let mut out: Vec<NodeId> = all.filter(|n| !above.contains(n)).collect();
        out.reverse();
        out
    }

    fn passing(&self, all: impl Iterator<Item = NodeId>, step: &Step) -> Done<Vec<Found>> {
        let mut out = Vec::new();
        for id in all {
            self.work(1)?;
            if self.passes(id, &step.test)? {
                out.push(Found::Node(id));
            }
        }
        Ok(out)
    }

    fn namespace(&self, prefix: &str) -> Done<&str> {
        let found = self.prefixes.get(prefix);
        found.map(String::as_str).ok_or(Refused::Prefix)
    }

    fn passes(&self, id: NodeId, test: &Test) -> Done<bool> {
        let Some(node) = self.arena.get(id) else {
            return Ok(false);
        };
        Ok(match (test, node.data()) {
            // There is none of those in XPath.
            (_, NodeData::Doctype { .. }) => false,
            (Test::Any, _)
            | (Test::Text, NodeData::Text { .. })
            | (Test::Comment, NodeData::Comment { .. }) => true,
            (Test::Instruction(wanted), NodeData::ProcessingInstruction { target, .. }) => {
                wanted.as_ref().is_none_or(|w| **w == **target)
            }
            (Test::Name(prefix, name), NodeData::Element { name: own, .. }) => match prefix {
                Some(p) => *own.ns == *self.namespace(p)? && (name == "*" || *own.local == **name),
                None if name == "*" => true,
                None if own.ns == ns!(html) => str::eq_ignore_ascii_case(&own.local, name),
                None => own.ns.is_empty() && *own.local == **name,
            },
            _ => false,
        })
    }

    fn is_attribute(&self, owner: NodeId, own: &QualName, test: &Test) -> Done<bool> {
        // How a namespace is declared is no attribute.
        if own.ns == ns!(xmlns) {
            return Ok(false);
        }
        Ok(match test {
            Test::Any => true,
            Test::Name(None, name) if name == "*" => true,
            Test::Name(None, name) => {
                let html = self.arena.get(owner).and_then(Node::element_name);
                let html = html.is_some_and(|n| n.ns == ns!(html));
                own.ns.is_empty()
                    && (*own.local == **name || html && str::eq_ignore_ascii_case(&own.local, name))
            }
            Test::Name(Some(p), name) => {
                *own.ns == *self.namespace(p)? && (name == "*" || *own.local == **name)
            }
            _ => false,
        })
    }

    fn call(&self, name: &str, all: &[Expr], at: &At) -> Done<Value> {
        let arg = |i: usize| all.get(i).ok_or(Refused::Syntax);
        let text = |i: usize| self.text(arg(i)?, at);
        let number = |i: usize| self.number(arg(i)?, at);
        // The argument, or without one the node there is.
        let own_text = || match all.first() {
            Some(e) => self.text(e, at),
            None => Ok(at.node.text(self.arena)),
        };
        let nodes = |i: usize| match self.of(arg(i)?, at)? {
            Value::Nodes(n) => Ok(n),
            _ => Err(Refused::Syntax),
        };
        let truth = |b: bool| Ok(Value::Truth(b));
        let said = |t: String| Ok(Value::Text(t));
        let comes_to = |n: f64| Ok(Value::Number(n));
        match name {
            "last" => comes_to(at.count as f64),
            "position" => comes_to(at.place as f64),
            "true" => truth(true),
            "false" => truth(false),
            "count" => comes_to(nodes(0)?.len() as f64),
            "local-name" | "name" | "namespace-uri" => {
                let node = match all.first() {
                    Some(_) => nodes(0)?.into_iter().next(),
                    None => Some(at.node.clone()),
                };
                said(node.map(|n| self.name_of(&n, name)).unwrap_or_default())
            }
            "id" => {
                let wanted = match self.of(arg(0)?, at)? {
                    Value::Nodes(n) => {
                        let all = n.iter().map(|n| n.text(self.arena));
                        all.collect::<Vec<_>>().join(" ")
                    }
                    other => other.text(self.arena),
                };
                let wanted: Vec<&str> = wanted.split(is_space).filter(|w| !w.is_empty()).collect();
                let root = self.arena.root_of(at.node.node());
                let mut found: HashMap<&str, NodeId> = HashMap::new();
                let mut out = Vec::new();
                for id in self.arena.descendants(root) {
                    self.work(1)?;
                    if let Some(own) = self.arena.attribute(id, "id")
                        && wanted.contains(&own)
                        && found.insert(own, id).is_none()
                    {
                        out.push(Found::Node(id));
                    }
                }
                Ok(Value::Nodes(out))
            }
            "string" => said(own_text()?),
            "concat" => {
                let mut out = String::new();
                for i in 0..all.len() {
                    out.push_str(&text(i)?);
                }
                said(out)
            }
            "starts-with" => truth(text(0)?.starts_with(&text(1)?)),
            "contains" => truth(text(0)?.contains(&text(1)?)),
            "substring-before" => {
                let (of, to) = (text(0)?, text(1)?);
                said(
                    of.split_once(&to)
                        .map(|p| p.0.to_owned())
                        .unwrap_or_default(),
                )
            }
            "substring-after" => {
                let (of, to) = (text(0)?, text(1)?);
                said(
                    of.split_once(&to)
                        .map(|p| p.1.to_owned())
                        .unwrap_or_default(),
                )
            }
            "substring" => {
                let (of, from) = (text(0)?, round(number(1)?));
                let to = match all.get(2) {
                    Some(_) => from + round(number(2)?),
                    None => f64::INFINITY,
                };
                let is_in = |i: usize| {
                    let place = (i + 1) as f64;
                    place >= from && place < to
                };
                let chars = of.chars().enumerate();
                said(chars.filter(|(i, _)| is_in(*i)).map(|(_, c)| c).collect())
            }
            "string-length" => comes_to(own_text()?.chars().count() as f64),
            "normalize-space" => {
                let text = own_text()?;
                let words = text.split(is_space).filter(|w| !w.is_empty());
                said(words.collect::<Vec<_>>().join(" "))
            }
            "translate" => {
                let (of, from, to) = (text(0)?, text(1)?, text(2)?);
                let mut with: HashMap<char, Option<char>> = HashMap::new();
                let mut to = to.chars();
                for c in from.chars() {
                    let t = to.next();
                    with.entry(c).or_insert(t);
                }
                let one = |c: char| with.get(&c).copied().unwrap_or(Some(c));
                said(of.chars().filter_map(one).collect())
            }
            "boolean" => truth(self.of(arg(0)?, at)?.truth()),
            "not" => truth(!self.of(arg(0)?, at)?.truth()),
            "lang" => {
                let wanted = text(0)?.to_ascii_lowercase();
                let id = at.node.node();
                let around = std::iter::once(id).chain(self.up(id));
                let said = around
                    .filter_map(|n| {
                        let attrs = self.arena.get(n)?.attrs()?;
                        let xml = attrs
                            .iter()
                            .find(|a| a.name.ns == ns!(xml) && &*a.name.local == "lang");
                        let own = attrs
                            .iter()
                            .find(|a| a.name.ns.is_empty() && &*a.name.local == "lang");
                        Some(xml.or(own)?.value.to_ascii_lowercase())
                    })
                    .next();
                let said = said.unwrap_or_default();
                let more = said.strip_prefix(&*wanted);
                truth(more.is_some_and(|m| m.is_empty() || m.starts_with('-')))
            }
            "number" => match all.first() {
                Some(e) => comes_to(self.number(e, at)?),
                None => comes_to(text_number(&at.node.text(self.arena))),
            },
            "sum" => {
                let all = nodes(0)?;
                self.work(all.len())?;
                let all = all.iter().map(|n| text_number(&n.text(self.arena)));
                comes_to(all.sum())
            }
            "floor" => comes_to(number(0)?.floor()),
            "ceiling" => comes_to(number(0)?.ceil()),
            "round" => comes_to(round(number(0)?)),
            _ => Err(Refused::Syntax),
        }
    }

    fn name_of(&self, n: &Found, what: &str) -> String {
        let node = self.arena.get(n.node());
        let name = match n {
            Found::Attribute(_, name) => Some(name),
            Found::Node(_) => node.and_then(Node::element_name),
        };
        let Some(name) = name else {
            return match node.map(Node::data) {
                Some(NodeData::ProcessingInstruction { target, .. }) if what != "namespace-uri" => {
                    target.to_string()
                }
                _ => String::new(),
            };
        };
        match what {
            "namespace-uri" => name.ns.to_string(),
            "local-name" => name.local.to_string(),
            _ => crate::qualified(name),
        }
    }
}

/// The nearest whole number, up from the middle.
fn round(n: f64) -> f64 {
    if n.is_finite() { (n + 0.5).floor() } else { n }
}
