use crate::error::EngineError;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Dir {
    Out,
    In,
}

#[derive(Debug, Clone)]
pub struct NodePat {
    pub var: Option<String>,
    pub label: Option<String>,
    pub props: Vec<(String, Expr)>,
}

#[derive(Debug, Clone)]
pub struct RelPat {
    pub var: Option<String>,
    pub rel_type: String,
    pub dir: Dir,
    pub min_hops: u32,
    pub max_hops: u32,
    pub props: Vec<(String, Expr)>,
}

#[derive(Debug, Clone)]
pub struct Hop {
    pub start: NodePat,
    pub rel: RelPat,
    pub end: NodePat,
}

#[derive(Debug, Clone)]
pub enum Lit {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Param(String),
}

#[derive(Debug, Clone)]
pub enum Expr {
    Prop {
        var: String,
        prop: String,
    },
    Name {
        name: String,
    },
    Lit(Lit),
    Not(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Cmp {
        op: CmpOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    IsNull {
        expr: Box<Expr>,
        negated: bool,
    },
    StartsWith {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    EndsWith {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Contains {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    In {
        left: Box<Expr>,
        list: Vec<Expr>,
    },
}

#[derive(Debug, Clone, Copy)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
}

#[derive(Debug, Clone)]
pub enum ReturnItem {
    Prop {
        var: String,
        prop: String,
        alias: String,
    },
    Agg {
        func: AggFunc,
        arg: Option<(String, String)>,
        alias: String,
    },
    CountStar {
        alias: String,
    },
    Name {
        name: String,
        alias: String,
    },
}

#[derive(Debug, Clone)]
pub struct MatchClause {
    pub optional: bool,
    pub pattern: Pattern,
    pub where_clause: Option<Expr>,
}

#[derive(Debug, Clone)]
pub struct UnwindClause {
    pub expr: Expr,
    pub alias: String,
}

#[derive(Debug, Clone)]
pub struct WithClause {
    pub distinct: bool,
    pub items: Vec<ReturnItem>,
    pub where_clause: Option<Expr>,
}

#[derive(Debug, Clone, Copy)]
pub enum AggFunc {
    Count,
    CountDistinct,
    Sum,
    Avg,
    Min,
    Max,
    Collect,
}

#[derive(Debug, Clone)]
pub struct Pattern {
    pub nodes: Vec<NodePat>,
    pub rels: Vec<RelPat>,
}

#[derive(Debug, Clone)]
pub struct Query {
    pub unwind: Option<UnwindClause>,
    pub matches: Vec<MatchClause>,
    pub hop: Hop,
    pub pattern: Pattern,
    pub where_clause: Option<Expr>,
    pub with_clause: Option<WithClause>,
    pub distinct: bool,
    pub returns: Vec<ReturnItem>,
    pub order_by: Vec<(String, bool)>,
    pub skip: Option<u64>,
    pub limit: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct Statement {
    pub arms: Vec<Query>,
    pub union_all: bool,
}

struct Parser<'a> {
    s: &'a str,
    i: usize,
}

pub fn parse(input: &str) -> Result<Statement, EngineError> {
    let mut p = Parser { s: input, i: 0 };
    p.skip();
    if p.looking_keyword("CREATE")
        || p.looking_keyword("MERGE")
        || p.looking_keyword("SET")
        || p.looking_keyword("DELETE")
        || p.looking_keyword("REMOVE")
    {
        return Err(EngineError::Parse("write clauses are rejected".into()));
    }
    let mut arms = vec![parse_query(&mut p)?];
    let mut union_all = None;
    loop {
        p.skip();
        if !p.try_keyword("UNION") {
            break;
        }
        let all = p.try_keyword("ALL");
        match union_all {
            None => union_all = Some(all),
            Some(prev) if prev != all => {
                return Err(EngineError::Parse(
                    "mixing UNION and UNION ALL is rejected".into(),
                ));
            }
            Some(_) => {}
        }
        arms.push(parse_query(&mut p)?);
    }
    p.skip();
    if p.i != p.s.len() {
        let rest = &p.s[p.i..];
        if rest.to_uppercase().starts_with("CREATE")
            || rest.to_uppercase().starts_with("MERGE")
            || rest.to_uppercase().starts_with("SET")
            || rest.to_uppercase().starts_with("DELETE")
        {
            return Err(EngineError::Parse("write clauses are rejected".into()));
        }
        return Err(EngineError::Parse(format!("unexpected input: {rest}")));
    }
    Ok(Statement {
        union_all: union_all.unwrap_or(false),
        arms,
    })
}

fn parse_query(p: &mut Parser<'_>) -> Result<Query, EngineError> {
    p.skip();
    let unwind = if p.try_keyword("UNWIND") {
        let expr = p.expr()?;
        p.keyword("AS")?;
        let alias = p.ident()?;
        Some(UnwindClause { expr, alias })
    } else {
        None
    };
    p.skip();
    let mut matches = Vec::new();
    loop {
        p.skip();
        let optional = p.try_keyword("OPTIONAL");
        if optional {
            p.keyword("MATCH")?;
        } else if !p.try_keyword("MATCH") {
            break;
        }
        if optional && matches.is_empty() {
            return Err(EngineError::Parse(
                "OPTIONAL MATCH requires a preceding MATCH".into(),
            ));
        }
        let pattern = p.pattern()?;
        p.skip();
        let clause_where = if p.try_keyword("WHERE") {
            Some(p.expr()?)
        } else {
            None
        };
        matches.push(MatchClause {
            optional,
            pattern,
            where_clause: clause_where,
        });
    }
    if matches.is_empty() {
        return Err(EngineError::Parse("expected MATCH".into()));
    }
    let pattern = matches[0].pattern.clone();
    let hop = hop_from_pattern(&pattern);
    let where_clause = matches[0].where_clause.clone();
    p.skip();
    let with_clause = if p.try_keyword("WITH") {
        let distinct = p.try_keyword("DISTINCT");
        if p.try_star() {
            return Err(EngineError::Parse("WITH * is rejected".into()));
        }
        let mut items = vec![p.return_item_allow_name()?];
        loop {
            p.skip();
            if !p.try_char(',') {
                break;
            }
            items.push(p.return_item_allow_name()?);
        }
        p.skip();
        let with_where = if p.try_keyword("WHERE") {
            Some(p.expr()?)
        } else {
            None
        };
        Some(WithClause {
            distinct,
            items,
            where_clause: with_where,
        })
    } else {
        None
    };
    p.skip();
    p.keyword("RETURN")?;
    let distinct = p.try_keyword("DISTINCT");
    if p.try_star() {
        return Err(EngineError::Parse("RETURN * is rejected".into()));
    }
    let allow_name = with_clause.is_some();
    let mut returns = vec![if allow_name {
        p.return_item_allow_name()?
    } else {
        p.return_item()?
    }];
    loop {
        p.skip();
        if !p.try_char(',') {
            break;
        }
        returns.push(if allow_name {
            p.return_item_allow_name()?
        } else {
            p.return_item()?
        });
    }
    p.skip();
    let mut order_by = Vec::new();
    if p.try_keyword("ORDER") {
        p.keyword("BY")?;
        loop {
            p.skip();
            let mut name = p.ident()?;
            if p.try_char('.') {
                name.push('.');
                name.push_str(&p.ident()?);
            }
            p.skip();
            let desc = if p.try_keyword("DESC") {
                true
            } else {
                let _ = p.try_keyword("ASC");
                false
            };
            order_by.push((name, desc));
            p.skip();
            if !p.try_char(',') {
                break;
            }
        }
    }
    p.skip();
    let skip = if p.try_keyword("SKIP") {
        Some(p.uint()?)
    } else {
        None
    };
    p.skip();
    let limit = if p.try_keyword("LIMIT") {
        Some(p.uint()?)
    } else {
        None
    };
    p.skip();
    if p.i != p.s.len() {
        let rest = p.s[p.i..].trim_start();
        if !rest.to_uppercase().starts_with("UNION") {
            if rest.to_uppercase().starts_with("CREATE")
                || rest.to_uppercase().starts_with("MERGE")
                || rest.to_uppercase().starts_with("SET")
                || rest.to_uppercase().starts_with("DELETE")
                || rest.to_uppercase().starts_with("REMOVE")
            {
                return Err(EngineError::Parse("write clauses are rejected".into()));
            }
            return Err(EngineError::Parse(format!("unexpected input: {rest}")));
        }
    }
    Ok(Query {
        unwind,
        matches,
        hop,
        pattern,
        where_clause,
        with_clause,
        distinct,
        returns,
        order_by,
        skip,
        limit,
    })
}

fn hop_from_pattern(pattern: &Pattern) -> Hop {
    if pattern.rels.is_empty() {
        Hop {
            start: pattern.nodes[0].clone(),
            rel: RelPat {
                var: None,
                rel_type: String::new(),
                dir: Dir::Out,
                min_hops: 1,
                max_hops: 1,
                props: Vec::new(),
            },
            end: pattern.nodes[0].clone(),
        }
    } else {
        Hop {
            start: pattern.nodes[0].clone(),
            rel: pattern.rels[0].clone(),
            end: pattern.nodes[1].clone(),
        }
    }
}

impl<'a> Parser<'a> {
    fn skip(&mut self) {
        while let Some(c) = self.peek_char() {
            if c.is_whitespace() {
                self.i += c.len_utf8();
            } else {
                break;
            }
        }
    }

    fn peek_char(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }

    fn try_char(&mut self, c: char) -> bool {
        self.skip();
        if self.peek_char() == Some(c) {
            self.i += c.len_utf8();
            true
        } else {
            false
        }
    }

    fn char(&mut self, c: char) -> Result<(), EngineError> {
        if self.try_char(c) {
            Ok(())
        } else {
            Err(EngineError::Parse(format!("expected '{c}'")))
        }
    }

    fn try_star(&mut self) -> bool {
        self.try_char('*')
    }

    fn keyword(&mut self, kw: &str) -> Result<(), EngineError> {
        if self.try_keyword(kw) {
            Ok(())
        } else {
            Err(EngineError::Parse(format!("expected {kw}")))
        }
    }

    fn try_keyword(&mut self, kw: &str) -> bool {
        self.skip();
        let rest = &self.s[self.i..];
        if rest.len() >= kw.len() && rest[..kw.len()].eq_ignore_ascii_case(kw) {
            let after = rest[kw.len()..].chars().next();
            if after
                .map(|c| c.is_ascii_alphanumeric() || c == '_')
                .unwrap_or(false)
            {
                return false;
            }
            self.i += kw.len();
            true
        } else {
            false
        }
    }

    fn ident(&mut self) -> Result<String, EngineError> {
        self.skip();
        let start = self.i;
        let mut chars = self.s[self.i..].chars();
        let Some(first) = chars.next() else {
            return Err(EngineError::Parse("expected identifier".into()));
        };
        if !(first.is_ascii_alphabetic() || first == '_') {
            return Err(EngineError::Parse("expected identifier".into()));
        }
        self.i += first.len_utf8();
        while let Some(c) = self.peek_char() {
            if c.is_ascii_alphanumeric() || c == '_' {
                self.i += c.len_utf8();
            } else {
                break;
            }
        }
        Ok(self.s[start..self.i].to_string())
    }

    fn uint(&mut self) -> Result<u64, EngineError> {
        self.skip();
        let start = self.i;
        while self
            .peek_char()
            .map(|c| c.is_ascii_digit())
            .unwrap_or(false)
        {
            self.i += 1;
        }
        if start == self.i {
            return Err(EngineError::Parse("expected integer".into()));
        }
        self.s[start..self.i]
            .parse()
            .map_err(|_| EngineError::Parse("invalid integer".into()))
    }

    fn pattern(&mut self) -> Result<Pattern, EngineError> {
        let mut nodes = vec![self.node()?];
        let mut rels = Vec::new();
        loop {
            self.skip();
            let next = self.s[self.i..].chars().next();
            if next != Some('-') && next != Some('<') {
                break;
            }
            let (dir, rel) = if self.try_char('-') {
                let rel = self.rel()?;
                self.char('-')?;
                self.char('>')?;
                (Dir::Out, rel)
            } else if self.s[self.i..].starts_with("<-") {
                self.i += 2;
                let rel = self.rel()?;
                self.char('-')?;
                (Dir::In, rel)
            } else {
                return Err(EngineError::Parse(
                    "undirected or missing relationship rejected".into(),
                ));
            };
            rels.push(RelPat { dir, ..rel });
            nodes.push(self.node()?);
        }
        if rels.iter().any(|r| r.max_hops != 1 || r.min_hops != 1) && rels.len() > 1 {
            return Err(EngineError::Parse(
                "variable-length segments cannot appear in a chain".into(),
            ));
        }
        Ok(Pattern { nodes, rels })
    }

    fn node(&mut self) -> Result<NodePat, EngineError> {
        self.char('(')?;
        self.skip();
        let var = if self.peek_char() == Some(':')
            || self.peek_char() == Some(')')
            || self.peek_char() == Some('{')
        {
            None
        } else {
            Some(self.ident()?)
        };
        self.skip();
        let label = if self.try_char(':') {
            Some(self.ident()?)
        } else {
            None
        };
        self.skip();
        let mut props = Vec::new();
        if self.try_char('{') {
            loop {
                self.skip();
                if self.try_char('}') {
                    break;
                }
                let k = self.ident()?;
                self.char(':')?;
                let v = self.primary()?;
                props.push((k, v));
                self.skip();
                if self.try_char(',') {
                    continue;
                }
                self.char('}')?;
                break;
            }
        }
        self.char(')')?;
        Ok(NodePat { var, label, props })
    }

    fn rel(&mut self) -> Result<RelPat, EngineError> {
        self.char('[')?;
        self.skip();
        let var = if self.peek_char() == Some(':') || self.peek_char() == Some(']') {
            None
        } else {
            Some(self.ident()?)
        };
        self.skip();
        self.char(':')?;
        let rel_type = self.ident()?;
        self.skip();
        if self.peek_char() == Some('|') {
            return Err(EngineError::Parse(
                "multiple relationship types rejected".into(),
            ));
        }
        let (min_hops, max_hops) = if self.try_char('*') {
            self.parse_hops()?
        } else {
            (1, 1)
        };
        self.skip();
        let mut props = Vec::new();
        if self.try_char('{') {
            loop {
                self.skip();
                if self.try_char('}') {
                    break;
                }
                let k = self.ident()?;
                self.char(':')?;
                let v = self.primary()?;
                props.push((k, v));
                self.skip();
                if self.try_char(',') {
                    continue;
                }
                self.char('}')?;
                break;
            }
        }
        self.char(']')?;
        Ok(RelPat {
            var,
            rel_type,
            dir: Dir::Out,
            min_hops,
            max_hops,
            props,
        })
    }

    fn parse_hops(&mut self) -> Result<(u32, u32), EngineError> {
        self.skip();
        if self.peek_char() == Some(']') || self.peek_char() == Some('-') {
            return Err(EngineError::Parse(
                "unbounded variable-length path rejected".into(),
            ));
        }
        if self.s[self.i..].starts_with("..") {
            self.i += 2;
            let max = self.uint()? as u32;
            return Ok((1, max));
        }
        let first = self.uint()? as u32;
        self.skip();
        if self.s[self.i..].starts_with("..") {
            self.i += 2;
            self.skip();
            if !(self
                .peek_char()
                .map(|c| c.is_ascii_digit())
                .unwrap_or(false))
            {
                return Err(EngineError::Parse(
                    "unbounded variable-length path rejected".into(),
                ));
            }
            let max = self.uint()? as u32;
            Ok((first, max))
        } else {
            Ok((first, first))
        }
    }

    fn return_item_allow_name(&mut self) -> Result<ReturnItem, EngineError> {
        self.skip();
        let save = self.i;
        if let Ok(name) = self.ident() {
            self.skip();
            if self.peek_char() != Some('.') && self.peek_char() != Some('(') {
                let alias = self.optional_alias(&name)?;
                return Ok(ReturnItem::Name { name, alias });
            }
        }
        self.i = save;
        self.return_item()
    }

    fn return_item(&mut self) -> Result<ReturnItem, EngineError> {
        self.skip();
        if self.try_keyword("COUNT") {
            self.char('(')?;
            self.skip();
            if self.try_star() {
                self.char(')')?;
                let alias = self.optional_alias("count(*)")?;
                return Ok(ReturnItem::CountStar { alias });
            }
            let distinct = self.try_keyword("DISTINCT");
            let var = self.ident()?;
            self.char('.')?;
            let prop = self.ident()?;
            self.char(')')?;
            let alias = if distinct {
                self.optional_alias(&format!("count(DISTINCT {var}.{prop})"))?
            } else {
                self.optional_alias(&format!("count({var}.{prop})"))?
            };
            return Ok(ReturnItem::Agg {
                func: if distinct {
                    AggFunc::CountDistinct
                } else {
                    AggFunc::Count
                },
                arg: Some((var, prop)),
                alias,
            });
        }
        for (kw, func) in [
            ("SUM", AggFunc::Sum),
            ("AVG", AggFunc::Avg),
            ("MIN", AggFunc::Min),
            ("MAX", AggFunc::Max),
            ("COLLECT", AggFunc::Collect),
        ] {
            if self.try_keyword(kw) {
                self.char('(')?;
                let var = self.ident()?;
                self.char('.')?;
                let prop = self.ident()?;
                self.char(')')?;
                let alias =
                    self.optional_alias(&format!("{}({var}.{prop})", kw.to_ascii_lowercase()))?;
                return Ok(ReturnItem::Agg {
                    func,
                    arg: Some((var, prop)),
                    alias,
                });
            }
        }
        let var = self.ident()?;
        if self.peek_char() != Some('.') {
            return Err(EngineError::Parse(
                "returning node/relationship objects is rejected".into(),
            ));
        }
        self.char('.')?;
        let prop = self.ident()?;
        let alias = self.optional_alias(&format!("{var}.{prop}"))?;
        Ok(ReturnItem::Prop { var, prop, alias })
    }

    fn optional_alias(&mut self, default: &str) -> Result<String, EngineError> {
        self.skip();
        if self.try_keyword("AS") {
            self.ident()
        } else {
            Ok(default.to_string())
        }
    }

    fn expr(&mut self) -> Result<Expr, EngineError> {
        self.or_expr()
    }

    fn or_expr(&mut self) -> Result<Expr, EngineError> {
        let mut left = self.and_expr()?;
        while self.try_keyword("OR") {
            let right = self.and_expr()?;
            left = Expr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn and_expr(&mut self) -> Result<Expr, EngineError> {
        let mut left = self.not_expr()?;
        while self.try_keyword("AND") {
            let right = self.not_expr()?;
            left = Expr::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn not_expr(&mut self) -> Result<Expr, EngineError> {
        if self.try_keyword("NOT") {
            Ok(Expr::Not(Box::new(self.not_expr()?)))
        } else {
            self.cmp_expr()
        }
    }

    fn cmp_expr(&mut self) -> Result<Expr, EngineError> {
        let left = self.primary()?;
        self.skip();
        if self.try_keyword("IS") {
            let negated = self.try_keyword("NOT");
            self.keyword("NULL")?;
            return Ok(Expr::IsNull {
                expr: Box::new(left),
                negated,
            });
        }
        if self.try_keyword("STARTS") {
            self.keyword("WITH")?;
            let right = self.primary()?;
            return Ok(Expr::StartsWith {
                left: Box::new(left),
                right: Box::new(right),
            });
        }
        if self.try_keyword("ENDS") {
            self.keyword("WITH")?;
            let right = self.primary()?;
            return Ok(Expr::EndsWith {
                left: Box::new(left),
                right: Box::new(right),
            });
        }
        if self.try_keyword("CONTAINS") {
            let right = self.primary()?;
            return Ok(Expr::Contains {
                left: Box::new(left),
                right: Box::new(right),
            });
        }
        if self.try_keyword("IN") {
            self.char('[')?;
            let mut list = Vec::new();
            loop {
                self.skip();
                if self.try_char(']') {
                    break;
                }
                list.push(self.primary()?);
                self.skip();
                if self.try_char(',') {
                    continue;
                }
                self.char(']')?;
                break;
            }
            return Ok(Expr::In {
                left: Box::new(left),
                list,
            });
        }
        let op = if self.try_str("<>") {
            Some(CmpOp::Ne)
        } else if self.try_str("<=") {
            Some(CmpOp::Le)
        } else if self.try_str(">=") {
            Some(CmpOp::Ge)
        } else if self.try_char('=') {
            Some(CmpOp::Eq)
        } else if self.try_char('<') {
            Some(CmpOp::Lt)
        } else if self.try_char('>') {
            Some(CmpOp::Gt)
        } else {
            None
        };
        if let Some(op) = op {
            let right = self.primary()?;
            Ok(Expr::Cmp {
                op,
                left: Box::new(left),
                right: Box::new(right),
            })
        } else {
            Ok(left)
        }
    }

    fn try_str(&mut self, s: &str) -> bool {
        self.skip();
        if self.s[self.i..].starts_with(s) {
            self.i += s.len();
            true
        } else {
            false
        }
    }

    fn primary(&mut self) -> Result<Expr, EngineError> {
        self.skip();
        if self.try_char('(') {
            let e = self.expr()?;
            self.char(')')?;
            return Ok(e);
        }
        if matches!(self.peek_char(), Some('$' | '\'' | '"' | '-'))
            || self
                .peek_char()
                .map(|c| c.is_ascii_digit())
                .unwrap_or(false)
            || self.looking_keyword("TRUE")
            || self.looking_keyword("FALSE")
            || self.looking_keyword("NULL")
        {
            return Ok(Expr::Lit(self.lit()?));
        }
        let var = self.ident()?;
        self.skip();
        if self.try_char('.') {
            let prop = self.ident()?;
            Ok(Expr::Prop { var, prop })
        } else {
            Ok(Expr::Name { name: var })
        }
    }

    fn looking_keyword(&self, kw: &str) -> bool {
        let rest = self.s[self.i..].trim_start();
        rest.len() >= kw.len() && rest[..kw.len()].eq_ignore_ascii_case(kw)
    }

    fn lit(&mut self) -> Result<Lit, EngineError> {
        self.skip();
        if self.try_keyword("NULL") {
            return Ok(Lit::Null);
        }
        if self.try_keyword("TRUE") {
            return Ok(Lit::Bool(true));
        }
        if self.try_keyword("FALSE") {
            return Ok(Lit::Bool(false));
        }
        if self.try_char('$') {
            return Ok(Lit::Param(self.ident()?));
        }
        if self.peek_char() == Some('\'') || self.peek_char() == Some('"') {
            let q = self.peek_char().unwrap();
            self.i += 1;
            let start = self.i;
            while let Some(c) = self.peek_char() {
                if c == q {
                    let s = self.s[start..self.i].to_string();
                    self.i += 1;
                    return Ok(Lit::String(s));
                }
                self.i += c.len_utf8();
            }
            return Err(EngineError::Parse("unterminated string".into()));
        }
        let neg = self.try_char('-');
        self.skip();
        let start = self.i;
        while self
            .peek_char()
            .map(|c| c.is_ascii_digit() || c == '.')
            .unwrap_or(false)
        {
            self.i += 1;
        }
        if start == self.i {
            return Err(EngineError::Parse("expected literal".into()));
        }
        let raw = &self.s[start..self.i];
        if raw.contains('.') {
            let mut v: f64 = raw
                .parse()
                .map_err(|_| EngineError::Parse("invalid float".into()))?;
            if neg {
                v = -v;
            }
            Ok(Lit::Float(v))
        } else {
            let mut v: i64 = raw
                .parse()
                .map_err(|_| EngineError::Parse("invalid int".into()))?;
            if neg {
                v = -v;
            }
            Ok(Lit::Int(v))
        }
    }
}
