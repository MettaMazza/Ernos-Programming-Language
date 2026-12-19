use crate::token::{Span, Token};
use crate::ast::{Program, Function, StructDef, EnumDef, MethodDef, TraitDef, TraitImpl, TypeAnnotation, Stmt, StmtNode, Expr, ExprNode, QuantDomain, Op, CompOp, LogicalOp};

#[derive(Debug)]
pub struct ParseError {
    pub message: String,
    pub span: Span,
}

#[derive(PartialOrd, PartialEq, Clone, Copy)]
enum Precedence {
    Lowest = 0,
    LogicalOr = 1,
    LogicalAnd = 2,
    Comparison = 3,
    Sum = 4,
    Product = 5,
    Call = 6,
    FieldAccess = 7,
}

enum LValue {
    Var(String),
    Field(Expr, String),
    Index(Expr, Expr),
}

enum ProseTopDef {
    Func(Function),
    Method(MethodDef),
}

pub struct Parser {
    tokens: Vec<(Token, Span)>,
    pos: usize,
    in_condition: bool,
    in_contract: bool,
    cur_fn_total: bool,
    cur_fn_nogc: bool,
    call_depth: usize,
    in_method: bool,
    synth_counter: usize,
    errors: Vec<ParseError>,
}

impl Parser {
    pub fn new(tokens: Vec<(Token, Span)>) -> Self {
        Self {
            tokens,
            pos: 0,
            in_condition: false,
            in_contract: false,
            cur_fn_total: false,
            cur_fn_nogc: false,
            call_depth: 0,
            in_method: false,
            synth_counter: 0,
            errors: Vec::new(),
        }
    }

    fn describe_token(tok: &Token) -> String {
        match tok {
            Token::Identifier(s) => format!("the word '{}'", s),
            Token::Integer(n) => format!("the number {}", n),
            Token::Float(f) => format!("the decimal {}", f),
            Token::StringLiteral(_) | Token::InterpStringParts(_) => "a piece of text".to_string(),
            Token::Period => "a period '.'".to_string(),
            Token::Dot => "a dot '.'".to_string(),
            Token::Comma => "a comma ','".to_string(),
            Token::Colon => "a colon ':'".to_string(),
            Token::Semicolon => "a semicolon ';'".to_string(),
            Token::Possessive => "possessive ''s'".to_string(),
            Token::Question => "'?'".to_string(),
            Token::LeftParen => "'('".to_string(),
            Token::RightParen => "')'".to_string(),
            Token::LeftBracket => "'['".to_string(),
            Token::RightBracket => "']'".to_string(),
            Token::LeftBrace => "'{'".to_string(),
            Token::RightBrace => "'}'".to_string(),
            Token::Newline => "the end of the line".to_string(),
            Token::BlankLine => "a blank line".to_string(),
            Token::Indent => "an indented block".to_string(),
            Token::Dedent => "the end of an indented block".to_string(),
            Token::EOF => "the end of the file".to_string(),
            Token::To => "'to' / 'be'".to_string(),
            Token::From => "'from'".to_string(),
            Token::In => "'in'".to_string(),
            Token::Of => "'of'".to_string(),
            Token::With => "'with'".to_string(),
            Token::And => "'and'".to_string(),
            Token::As => "'as'".to_string(),
            Token::Is => "'is'".to_string(),
            Token::Not => "'not'".to_string(),
            Token::If => "'if'".to_string(),
            Token::Else => "'else'".to_string(),
            Token::For => "'for'".to_string(),
            Token::Each => "'each'".to_string(),
            Token::While => "'while'".to_string(),
            Token::Repeat => "'repeat'".to_string(),
            Token::Return => "'return' / 'give back'".to_string(),
            Token::Set => "'set' / 'let'".to_string(),
            Token::Display => "'display' / 'show'".to_string(),
            Token::Check => "'check'".to_string(),
            Token::Define => "'define'".to_string(),
            Token::On => "'on'".to_string(),
            Token::Returning => "'returning'".to_string(),
            Token::Plus => "'+'".to_string(),
            Token::Minus => "'-'".to_string(),
            Token::Multiply => "'*'".to_string(),
            Token::Divide => "'/'".to_string(),
            Token::Modulo => "'%' / 'modulo'".to_string(),
            Token::Equals => "'==' / 'equals'".to_string(),
            Token::NotEquals => "'!='".to_string(),
            Token::LessThan => "'<'".to_string(),
            Token::GreaterThan => "'>'".to_string(),
            Token::LessEqual => "'<='".to_string(),
            Token::GreaterEqual => "'>='".to_string(),
            Token::LogicalAnd => "'&&' / 'and also'".to_string(),
            Token::LogicalOr => "'||' / 'or else'".to_string(),
            other => format!("{:?}", other),
        }
    }

    fn fresh_temp(&mut self, prefix: &str) -> String {
        let id = self.synth_counter;
        self.synth_counter += 1;
        format!("_ep_{}_{}", prefix, id)
    }

    fn peek_at(&self, offset: usize) -> &Token {
        let idx = self.pos + offset;
        if idx < self.tokens.len() {
            &self.tokens[idx].0
        } else {
            &Token::EOF
        }
    }

    fn token_word(tok: &Token) -> Option<&str> {
        match tok {
            Token::Identifier(s) => Some(s.as_str()),
            Token::To => Some("to"),
            Token::From => Some("from"),
            Token::In => Some("in"),
            Token::Of => Some("of"),
            Token::With => Some("with"),
            Token::And => Some("and"),
            Token::As => Some("as"),
            Token::Is => Some("is"),
            Token::Not => Some("not"),
            Token::For => Some("for"),
            Token::Each => Some("each"),
            Token::While => Some("while"),
            Token::Else => Some("else"),
            Token::If => Some("if"),
            Token::Return => Some("return"),
            Token::Set => Some("set"),
            Token::Display => Some("display"),
            Token::Repeat => Some("repeat"),
            Token::Check => Some("check"),
            Token::Break => Some("break"),
            Token::Continue => Some("continue"),
            Token::On => Some("on"),
            Token::Returning => Some("returning"),
            Token::Create => Some("create"),
            Token::Define => Some("define"),
            Token::Structure => Some("structure"),
            Token::Choice => Some("choice"),
            Token::Variant => Some("variant"),
            Token::Field => Some("field"),
            Token::Import => Some("import"),
            _ => None,
        }
    }

    fn is_word(&self, expected: &str) -> bool {
        Self::token_word(self.peek()).is_some_and(|w| w.eq_ignore_ascii_case(expected))
    }

    fn is_word_at(&self, offset: usize, expected: &str) -> bool {
        Self::token_word(self.peek_at(offset)).is_some_and(|w| w.eq_ignore_ascii_case(expected))
    }

    fn is_ident_word(&self, expected: &str) -> bool {
        matches!(self.peek(), Token::Identifier(w) if w.eq_ignore_ascii_case(expected))
    }

    fn is_ident_word_at(&self, offset: usize, expected: &str) -> bool {
        matches!(self.peek_at(offset), Token::Identifier(w) if w.eq_ignore_ascii_case(expected))
    }

    fn skip_newlines(&mut self) {
        while matches!(self.peek(), Token::Newline | Token::BlankLine) {
            self.advance();
        }
    }

    fn skip_single_newlines(&mut self) {
        while self.peek() == &Token::Newline {
            self.advance();
        }
    }

    fn consume_stmt_end(&mut self, inline_mode: bool) {
        if inline_mode {
            return;
        }
        if self.peek() == &Token::Period {
            self.advance();
        }
        if self.peek() == &Token::Newline {
            self.advance();
        }
    }

    fn is_prose_closer(&self) -> bool {
        if self.peek_at(1) == &Token::LeftParen {
            return false;
        }
        if self.is_ident_word("done") {
            return matches!(
                self.peek_at(1),
                Token::Period | Token::Newline | Token::BlankLine | Token::EOF | Token::Dedent
            );
        }
        if self.is_ident_word("end") {
            if matches!(
                self.peek_at(1),
                Token::Period | Token::Newline | Token::BlankLine | Token::EOF | Token::Dedent
            ) {
                return true;
            }
            return self.is_word_at(1, "if")
                || self.is_word_at(1, "while")
                || self.is_ident_word_at(1, "until")
                || self.is_word_at(1, "repeat")
                || self.is_ident_word_at(1, "loop")
                || self.is_word_at(1, "for")
                || self.is_word_at(1, "check")
                || self.is_ident_word_at(1, "when")
                || self.is_ident_word_at(1, "unless")
                || self.is_ident_word_at(1, "function")
                || self.is_ident_word_at(1, "procedure")
                || self.is_ident_word_at(1, "method");
        }
        if self.is_ident_word("that") && self.is_word_at(1, "is") && self.is_ident_word_at(2, "all") {
            return true;
        }
        false
    }

    fn consume_prose_closer(&mut self) {
        if self.is_ident_word("done") {
            self.advance();
        } else if self.is_ident_word("end") {
            self.advance();
            if !matches!(
                self.peek(),
                Token::Period | Token::Newline | Token::BlankLine | Token::EOF | Token::Dedent
            ) {
                self.advance();
            }
        } else if self.is_ident_word("that") && self.is_word_at(1, "is") && self.is_ident_word_at(2, "all") {
            self.advance();
            self.advance();
            self.advance();
        }
        if self.peek() == &Token::Period {
            self.advance();
        }
        if self.peek() == &Token::Newline {
            self.advance();
        }
    }

    fn lvalue_to_expr(lv: &LValue, span: Span) -> Expr {
        match lv {
            LValue::Var(name) => Expr::with_span(ExprNode::Identifier(name.clone()), span),
            LValue::Field(obj, field) => Expr::with_span(
                ExprNode::FieldAccess(Box::new(obj.clone()), field.clone()),
                span,
            ),
            LValue::Index(list, idx) => Expr::with_span(
                ExprNode::Call("get_list".to_string(), vec![list.clone(), idx.clone()]),
                span,
            ),
        }
    }

    fn lvalue_assign(lv: LValue, expr: Expr, type_ann: Option<TypeAnnotation>) -> Stmt {
        match lv {
            LValue::Var(name) => Stmt::new(StmtNode::Set(name, expr, type_ann)),
            LValue::Field(obj, field) => Stmt::new(StmtNode::FieldSet(Box::new(obj), field, expr)),
            LValue::Index(list, idx) => {
                let span = expr.span;
                Stmt::new(StmtNode::ExprStmt(Expr::with_span(
                    ExprNode::Call("set_list".to_string(), vec![list, idx, expr]),
                    span,
                )))
            }
        }
    }

    /// Parse an assignable target: `[the] var`, `var.f1.f2`, `[the] var's f1['s f2]`,
    /// `my f1['s f2]`, `the field of obj`, `[the] item <idx> of|in <list>`, or `[the] first [item] of|in <list>`.
    fn parse_lvalue(&mut self) -> Result<LValue, ParseError> {
        // Optional leading article "the" when followed by an identifier/field/item
        let had_the = if self.is_ident_word("the")
            && !matches!(self.peek_at(1), Token::To | Token::Is | Token::As | Token::Dot | Token::Possessive)
        {
            self.advance();
            true
        } else {
            false
        };

        // `[the] first [item|element] of|in <list>`
        if self.is_ident_word("first")
            && (matches!(self.peek_at(1), Token::Of | Token::In)
                || ((self.is_ident_word_at(1, "item") || self.is_ident_word_at(1, "element"))
                    && matches!(self.peek_at(2), Token::Of | Token::In)))
        {
            let span = self.peek_span();
            self.advance(); // "first"
            if self.is_ident_word("item") || self.is_ident_word("element") {
                self.advance();
            }
            self.advance(); // "of" / "in"
            let list = self.parse_expr(Precedence::Call)?;
            return Ok(LValue::Index(list, Expr::with_span(ExprNode::Integer(0), span)));
        }

        // `[the] item|element <idx> of|in <list>` (never matches `set item to 8` or `the item of order`)
        if (self.is_ident_word("item") || self.is_ident_word("element"))
            && !matches!(
                self.peek_at(1),
                Token::To | Token::Is | Token::As | Token::Of | Token::In
                | Token::Dot | Token::Possessive | Token::Newline | Token::BlankLine
                | Token::Period | Token::EOF | Token::Comma | Token::Semicolon
            )
        {
            let saved = self.pos;
            self.advance(); // "item" / "element"
            if let Ok(idx) = self.parse_expr(Precedence::Call) {
                if matches!(self.peek(), Token::Of | Token::In) {
                    self.advance(); // "of" / "in"
                    let list = self.parse_expr(Precedence::Call)?;
                    return Ok(LValue::Index(list, idx));
                }
            }
            self.pos = saved;
        }

        // Inside methods: `my <field>['s <field2>...]` -> `self.<field>[.<field2>...]`
        if self.in_method
            && !had_the
            && self.is_ident_word("my")
            && matches!(self.peek_at(1), Token::Identifier(_))
        {
            let my_span = self.peek_span();
            self.advance(); // consume "my"
            let mut obj_expr = Expr::with_span(ExprNode::Identifier("self".to_string()), my_span);
            let (mut last_field, _) = self.expect_identifier()?;
            while matches!(self.peek(), Token::Dot | Token::Possessive) {
                self.advance();
                obj_expr = Expr::with_span(ExprNode::FieldAccess(Box::new(obj_expr), last_field), my_span);
                let (nf, _) = self.expect_identifier()?;
                last_field = nf;
            }
            return Ok(LValue::Field(obj_expr, last_field));
        }

        let (raw_first, first_span) = self.expect_identifier()?;
        let first_name = if self.in_method && !had_the && raw_first.eq_ignore_ascii_case("me") {
            "self".to_string()
        } else {
            raw_first
        };

        // `the <field> of <obj>`
        if had_the && self.peek() == &Token::Of {
            self.advance(); // consume "of"
            let obj = self.parse_expr(Precedence::Call)?;
            return Ok(LValue::Field(obj, first_name));
        }

        // Chained `.field` or `'s field`
        if matches!(self.peek(), Token::Dot | Token::Possessive) {
            let mut obj_expr = Expr::with_span(ExprNode::Identifier(first_name), first_span);
            self.advance(); // consume '.' or "'s"
            let (mut last_field, _) = self.expect_identifier()?;
            while matches!(self.peek(), Token::Dot | Token::Possessive) {
                self.advance();
                obj_expr = Expr::with_span(ExprNode::FieldAccess(Box::new(obj_expr), last_field), first_span);
                let (nf, _) = self.expect_identifier()?;
                last_field = nf;
            }
            return Ok(LValue::Field(obj_expr, last_field));
        }

        Ok(LValue::Var(first_name))
    }

    fn can_start_prose_stmt(&self) -> bool {
        match self.peek() {
            Token::Set | Token::If | Token::Repeat | Token::While | Token::For
            | Token::Return | Token::Display | Token::Check | Token::Break
            | Token::Continue | Token::Spawn | Token::Send => true,
            Token::Identifier(w) => {
                if self.peek_at(1) == &Token::LeftParen
                    || self.peek_at(1) == &Token::Dot
                    || self.peek_at(1) == &Token::Possessive
                {
                    return true;
                }
                matches!(
                    w.to_ascii_lowercase().as_str(),
                    "say" | "show" | "print" | "let" | "remember" | "change" | "put"
                    | "add" | "increase" | "subtract" | "decrease" | "multiply" | "divide"
                    | "append" | "push" | "insert" | "remove" | "write" | "save"
                    | "call" | "run" | "ask" | "unless" | "until" | "when" | "give"
                    | "stop" | "skip" | "loop"
                    | "requires" | "require" | "ensures" | "ensure" | "guarantees" | "guarantee"
                    | "invariant" | "maintaining" | "maintains" | "decreases" | "decreasing"
                    | "always" | "never" | "it"
                )
            }
            _ => false,
        }
    }

    /// Skip tokens until we find one that can start a new statement.
    fn recover_to_next_statement(&mut self) {
        loop {
            match self.peek() {
                Token::Set | Token::If | Token::Repeat | Token::While |
                Token::For | Token::Return | Token::Display | Token::Define |
                Token::Check | Token::Break | Token::Continue | Token::Dedent |
                Token::EOF => break,
                Token::Newline | Token::BlankLine | Token::Period => {
                    self.advance();
                    // After newline/period, if the next token can start a statement, stop
                    match self.peek() {
                        Token::Set | Token::If | Token::Repeat | Token::While |
                        Token::For | Token::Return | Token::Display | Token::Define |
                        Token::Check | Token::Break | Token::Continue | Token::Dedent |
                        Token::Indent | Token::EOF | Token::Identifier(_) => break,
                        _ => {}
                    }
                }
                _ => { self.advance(); }
            }
        }
    }

    /// Skip tokens until we find one that can start a top-level item.
    fn recover_to_next_top_level(&mut self) {
        loop {
            match self.peek() {
                Token::Define | Token::Implement | Token::Import |
                Token::External | Token::Async | Token::Set |
                Token::EOF => break,
                _ => { self.advance(); }
            }
        }
    }

    fn peek(&self) -> &Token {
        if self.pos < self.tokens.len() {
            &self.tokens[self.pos].0
        } else {
            &Token::EOF
        }
    }

    fn peek_span(&self) -> Span {
        if self.pos < self.tokens.len() {
            self.tokens[self.pos].1.clone()
        } else {
            Span::new(1, 1)
        }
    }

    fn advance(&mut self) -> (Token, Span) {
        if self.pos < self.tokens.len() {
            let res = self.tokens[self.pos].clone();
            self.pos += 1;
            res
        } else {
            (Token::EOF, Span::new(1, 1))
        }
    }

    fn parse_doc_comments(&mut self) -> Option<String> {
        let mut docs = Vec::new();
        loop {
            match self.peek() {
                Token::DocComment(s) => {
                    docs.push(s.clone());
                    self.advance();
                }
                Token::Newline | Token::BlankLine => {
                    if self.pos + 1 < self.tokens.len() && matches!(self.tokens[self.pos + 1].0, Token::DocComment(_)) {
                        self.advance(); // consume Newline/BlankLine
                    } else {
                        break;
                    }
                }
                _ => break,
            }
        }
        if docs.is_empty() {
            None
        } else {
            Some(docs.join("\n"))
        }
    }

    fn expect(&mut self, expected: Token) -> Result<(), ParseError> {
        let (actual, span) = self.advance();
        if actual == expected {
            Ok(())
        } else {
            Err(ParseError {
                message: format!(
                    "Expected {}, but found {}",
                    Self::describe_token(&expected),
                    Self::describe_token(&actual)
                ),
                span,
            })
        }
    }

    fn expect_identifier(&mut self) -> Result<(String, Span), ParseError> {
        let (tok, span) = self.advance();
        match tok {
            Token::Identifier(name) => Ok((name, span)),
            // Allow keywords to be used as variable names in expression contexts
            Token::Choice => Ok(("choice".to_string(), span)),
            Token::Field => Ok(("field".to_string(), span)),
            Token::Variant => Ok(("variant".to_string(), span)),
            Token::Range => Ok(("range".to_string(), span)),
            Token::Trait => Ok(("trait".to_string(), span)),
            Token::Implement => Ok(("implement".to_string(), span)),
            Token::Structure => Ok(("structure".to_string(), span)),
            Token::Check => Ok(("check".to_string(), span)),
            // English alias keywords — allowed as identifiers for backward compatibility
            Token::Define => Ok(("describe".to_string(), span)),   // "describe" alias
            Token::Repeat => Ok(("loop".to_string(), span)),       // "loop" alias
            Token::Display => Ok(("show".to_string(), span)),      // "show"/"print" alias
            Token::Break => Ok(("stop".to_string(), span)),        // "stop" alias
            Token::Continue => Ok(("skip".to_string(), span)),     // "skip" alias
            Token::Each => Ok(("every".to_string(), span)),        // "every" alias
            Token::Multiply => Ok(("times".to_string(), span)),    // "times" alias
            Token::Returning => Ok(("returns".to_string(), span)), // "returns" alias
            _ => Err(ParseError {
                message: format!("Expected a name, but found {}", Self::describe_token(&tok)),
                span,
            }),
        }
    }

    fn token_precedence(&self, tok: &Token) -> Precedence {
        match tok {
            Token::LogicalOr => Precedence::LogicalOr,
            Token::Identifier(w) if w.eq_ignore_ascii_case("or") && self.in_condition && self.call_depth == 0 => {
                Precedence::LogicalOr
            }
            Token::LogicalAnd => Precedence::LogicalAnd,
            // Context-aware 'and': treat as logical AND in conditions when not inside a function call
            Token::And if self.in_condition && self.call_depth == 0 => Precedence::LogicalAnd,
            Token::LessThan | Token::GreaterThan | Token::LessEqual | Token::GreaterEqual
            | Token::Equals | Token::NotEquals | Token::Is => Precedence::Comparison,
            Token::Identifier(w) if w.eq_ignore_ascii_case("contains") => Precedence::Comparison,
            Token::Plus | Token::Minus => Precedence::Sum,
            Token::Identifier(w) if w.eq_ignore_ascii_case("joined") && self.peek_at(1) == &Token::With => {
                Precedence::Sum
            }
            Token::Multiply | Token::Divide | Token::Modulo => Precedence::Product,
            Token::LeftParen => Precedence::Call,
            Token::Dot | Token::Possessive => Precedence::FieldAccess,
            _ => Precedence::Lowest,
        }
    }

    /// Parse optional generic type parameters: `<T, E>` or `of T and E`.
    fn parse_optional_type_params(&mut self, allow_of: bool) -> Result<Vec<String>, ParseError> {
        let mut type_params = Vec::new();
        if self.peek() == &Token::LessThan {
            self.advance(); // consume '<'
            let (tp, _) = self.expect_identifier()?;
            type_params.push(tp);
            while self.peek() == &Token::Comma || self.peek() == &Token::And {
                self.advance();
                let (tp2, _) = self.expect_identifier()?;
                type_params.push(tp2);
            }
            self.expect(Token::GreaterThan)?;
        } else if allow_of && self.peek() == &Token::Of {
            self.advance(); // consume "of"
            let (tp, _) = self.expect_identifier()?;
            type_params.push(tp);
            while self.peek() == &Token::And || self.peek() == &Token::Comma {
                self.advance();
                let (tp2, _) = self.expect_identifier()?;
                type_params.push(tp2);
            }
        }
        Ok(type_params)
    }

    /// Skip `<T, U>` or `of T and U` during top-level lookahead starting at offset `start`.
    fn skip_type_params_offset(&self, start: usize) -> usize {
        if self.peek_at(start) == &Token::LessThan {
            let mut k = start + 1;
            let mut depth = 1usize;
            while depth > 0 {
                match self.peek_at(k) {
                    Token::LessThan => { depth += 1; k += 1; }
                    Token::GreaterThan => { depth -= 1; k += 1; }
                    Token::EOF | Token::Newline => return start,
                    _ => { k += 1; }
                }
            }
            return k;
        }
        if self.peek_at(start) == &Token::Of && matches!(self.peek_at(start + 1), Token::Identifier(_)) {
            let mut k = start + 2;
            while matches!(self.peek_at(k), Token::And | Token::Comma) && matches!(self.peek_at(k + 1), Token::Identifier(_)) {
                k += 2;
            }
            return k;
        }
        start
    }

    fn parse_type_annotation(&mut self) -> Result<TypeAnnotation, ParseError> {
        let (tok, span) = self.advance();
        match tok {
            Token::Identifier(name) => {
                if (name.eq_ignore_ascii_case("any") || name.eq_ignore_ascii_case("dyn"))
                    && matches!(self.peek(), Token::Identifier(_))
                {
                    let (tname, _) = self.expect_identifier()?;
                    return Ok(TypeAnnotation::TraitObj(tname));
                }
                match name.as_str() {
                    "Int" | "Number" | "Whole" | "Integer" => Ok(TypeAnnotation::Int),
                    "Float" | "Decimal" | "Real" => Ok(TypeAnnotation::Float),
                    "Bool" | "Flag" | "Boolean" | "Truth" => Ok(TypeAnnotation::Bool),
                    "Str" | "Text" | "String" => Ok(TypeAnnotation::Str),
                    "DynStr" => Ok(TypeAnnotation::DynStr),
                    "List" => {
                        // Allow `List<T>` or `List of Text`
                        if self.peek() == &Token::LessThan {
                            self.advance();
                            let elem = self.parse_type_annotation()?;
                            self.expect(Token::GreaterThan)?;
                            return Ok(TypeAnnotation::Generic("List".to_string(), vec![elem]));
                        }
                        if self.peek() == &Token::Of {
                            self.advance();
                            let elem = self.parse_type_annotation()?;
                            return Ok(TypeAnnotation::Generic("List".to_string(), vec![elem]));
                        }
                        Ok(TypeAnnotation::List)
                    }
                    "Map" | "Table" | "Dictionary" => {
                        if self.peek() == &Token::LessThan {
                            self.advance();
                            let mut type_args = Vec::new();
                            type_args.push(self.parse_type_annotation()?);
                            while self.peek() == &Token::Comma || self.peek() == &Token::And {
                                self.advance();
                                type_args.push(self.parse_type_annotation()?);
                            }
                            self.expect(Token::GreaterThan)?;
                            return Ok(TypeAnnotation::Generic("Map".to_string(), type_args));
                        }
                        if self.peek() == &Token::Of {
                            self.advance();
                            let mut type_args = Vec::new();
                            type_args.push(self.parse_type_annotation()?);
                            while self.peek() == &Token::And || self.peek() == &Token::Comma {
                                self.advance();
                                type_args.push(self.parse_type_annotation()?);
                            }
                            return Ok(TypeAnnotation::Generic("Map".to_string(), type_args));
                        }
                        Ok(TypeAnnotation::UserDefined("Map".to_string()))
                    }
                    _ => {
                        // Check for generic: Name<T, U> or Name of T and U
                        if self.peek() == &Token::LessThan {
                            self.advance(); // consume '<'
                            let mut type_args = Vec::new();
                            type_args.push(self.parse_type_annotation()?);
                            while self.peek() == &Token::Comma || self.peek() == &Token::And {
                                self.advance();
                                type_args.push(self.parse_type_annotation()?);
                            }
                            self.expect(Token::GreaterThan)?;
                            Ok(TypeAnnotation::Generic(name, type_args))
                        } else if self.peek() == &Token::Of {
                            self.advance(); // consume "of"
                            let mut type_args = Vec::new();
                            type_args.push(self.parse_type_annotation()?);
                            while self.peek() == &Token::And || self.peek() == &Token::Comma {
                                self.advance();
                                type_args.push(self.parse_type_annotation()?);
                            }
                            Ok(TypeAnnotation::Generic(name, type_args))
                        } else {
                            Ok(TypeAnnotation::UserDefined(name))
                        }
                    }
                }
            }
            _ => Err(ParseError {
                message: format!("Expected type name (Number/Int, Decimal/Float, Text/Str, Flag/Bool, List, Map, or a structure name), found {:?}", tok),
                span,
            }),
        }
    }

    pub fn parse_program(&mut self) -> Result<Program, Vec<ParseError>> {
        let mut imports = Vec::new();
        let mut externals = Vec::new();
        let mut functions = Vec::new();
        let mut struct_defs = Vec::new();
        let mut enum_defs = Vec::new();
        let mut method_defs = Vec::new();
        let mut trait_defs = Vec::new();
        let mut trait_impls = Vec::new();
        let mut top_level_constants = Vec::new();
        let mut script_stmts = Vec::new();
        let mut saw_top_level_exec = false;

        while self.peek() != &Token::EOF {
            // Skip leading newlines and blank lines
            if matches!(self.peek(), Token::Newline | Token::BlankLine | Token::Period) {
                self.advance();
                continue;
            }

            let doc_comment = self.parse_doc_comments();
            self.skip_newlines();
            if self.peek() == &Token::EOF {
                break;
            }

            let err = 'item: {
                let mut is_private = false;
                let mut is_total_prefix = false;
                let mut is_ghost_prefix = false;
                let mut is_nogc_prefix = false;
                let mut is_trusted_ext = false;
                loop {
                    if !is_private && self.peek() == &Token::Private {
                        self.advance();
                        is_private = true;
                        continue;
                    }
                    let next_is_fn_or_mod = matches!(self.peek_at(1), Token::Define | Token::Async | Token::Private)
                        || self.is_word_at(1, "to")
                        || self.is_ident_word_at(1, "total")
                        || self.is_ident_word_at(1, "ghost")
                        || self.is_ident_word_at(1, "lemma")
                        || self.is_ident_word_at(1, "nogc")
                        || self.is_ident_word_at(1, "no_gc")
                        || self.is_ident_word_at(1, "deterministic");
                    if !is_total_prefix && self.is_ident_word("total") && next_is_fn_or_mod {
                        self.advance();
                        is_total_prefix = true;
                        continue;
                    }
                    if !is_ghost_prefix && (self.is_ident_word("ghost") || self.is_ident_word("lemma")) && next_is_fn_or_mod {
                        self.advance();
                        is_ghost_prefix = true;
                        is_total_prefix = true; // ghost/lemma functions are always pure & total
                        continue;
                    }
                    if !is_nogc_prefix
                        && (self.is_ident_word("nogc") || self.is_ident_word("no_gc") || self.is_ident_word("deterministic"))
                        && next_is_fn_or_mod
                    {
                        self.advance();
                        is_nogc_prefix = true;
                        continue;
                    }
                    if !is_private && !is_total_prefix && !is_ghost_prefix && !is_nogc_prefix && !is_trusted_ext
                        && self.is_ident_word("trusted")
                        && self.peek_at(1) == &Token::External
                    {
                        self.advance();
                        is_trusted_ext = true;
                        continue;
                    }
                    break;
                }
                let has_any_mod = is_private || is_total_prefix || is_ghost_prefix || is_nogc_prefix || is_trusted_ext;
                if !has_any_mod && (self.peek() == &Token::Import
                    || ((self.is_ident_word("use") || self.is_ident_word("include"))
                        && matches!(self.peek_at(1), Token::StringLiteral(_))))
                {
                    self.advance(); // consume "import" / "use" / "include"
                    if let (Token::StringLiteral(path), _) = self.advance() {
                        let alias = if self.peek() == &Token::As {
                            self.advance();
                            match self.expect_identifier() {
                                Ok((alias_name, _)) => Some(alias_name),
                                Err(e) => break 'item Some(e),
                            }
                        } else {
                            None
                        };
                        imports.push((path, alias));
                        if self.peek() == &Token::Period {
                            self.advance();
                        }
                        self.skip_newlines();
                    } else {
                        break 'item Some(ParseError {
                            message: "Expected string literal after 'import'".to_string(),
                            span: self.peek_span(),
                        });
                    }
                } else if !is_private && self.peek() == &Token::External {
                    match self.parse_external_def(is_trusted_ext) {
                        Ok(ext) => externals.push(ext),
                        Err(e) => break 'item Some(e),
                    }
                } else if self.peek() == &Token::Async {
                    self.advance();
                    if self.is_word("to") {
                        match self.parse_prose_to_def(true, doc_comment) {
                            Ok(ProseTopDef::Func(mut func)) => {
                                func.is_private = is_private;
                                func.is_total = func.is_total || is_total_prefix;
                                func.is_ghost = is_ghost_prefix;
                                func.is_nogc = func.is_nogc || is_nogc_prefix;
                                functions.push(func);
                            }
                            Ok(ProseTopDef::Method(mut md)) => {
                                md.is_total = md.is_total || is_total_prefix;
                                md.is_nogc = md.is_nogc || is_nogc_prefix;
                                method_defs.push(md);
                            }
                            Err(e) => break 'item Some(e),
                        }
                    } else {
                        match self.parse_function(true, doc_comment) {
                            Ok(mut func) => {
                                func.is_private = is_private;
                                func.is_total = func.is_total || is_total_prefix;
                                func.is_ghost = is_ghost_prefix;
                                func.is_nogc = func.is_nogc || is_nogc_prefix;
                                functions.push(func);
                            }
                            Err(e) => break 'item Some(e),
                        }
                    }
                } else if (self.is_ident_word("a") || self.is_ident_word("an"))
                    && matches!(self.peek_at(1), Token::Identifier(_))
                    && self.is_ident_word_at(self.skip_type_params_offset(2), "has")
                {
                    match self.parse_prose_struct_def(doc_comment) {
                        Ok(mut sd) => { sd.is_private = is_private; struct_defs.push(sd); }
                        Err(e) => break 'item Some(e),
                    }
                } else if (self.is_ident_word("a") || self.is_ident_word("an"))
                    && matches!(self.peek_at(1), Token::Identifier(_))
                    && {
                        let off = self.skip_type_params_offset(2);
                        self.is_ident_word_at(off, "can") && self.is_word_at(off + 1, "to")
                    }
                {
                    // `A Payment can be Cash, or Card with digits (Number).` ("be" lexes as Token::To)
                    match self.parse_prose_enum_def(doc_comment) {
                        Ok(mut ed) => { ed.is_private = is_private; enum_defs.push(ed); }
                        Err(e) => break 'item Some(e),
                    }
                } else if self.is_word("to") && self.peek_at(1) != &Token::LeftParen {
                    match self.parse_prose_to_def(false, doc_comment) {
                        Ok(ProseTopDef::Func(mut func)) => {
                            func.is_private = is_private;
                            func.is_total = func.is_total || is_total_prefix;
                            func.is_ghost = is_ghost_prefix;
                            func.is_nogc = func.is_nogc || is_nogc_prefix;
                            functions.push(func);
                        }
                        Ok(ProseTopDef::Method(mut md)) => {
                            md.is_total = md.is_total || is_total_prefix;
                            md.is_nogc = md.is_nogc || is_nogc_prefix;
                            method_defs.push(md);
                        }
                        Err(e) => break 'item Some(e),
                    }
                } else if self.peek() == &Token::Define {
                    if self.pos + 1 < self.tokens.len() && self.tokens[self.pos + 1].0 == Token::Structure {
                        match self.parse_struct_def(doc_comment) {
                            Ok(mut sd) => { sd.is_private = is_private; struct_defs.push(sd); }
                            Err(e) => break 'item Some(e),
                        }
                    } else if self.pos + 1 < self.tokens.len() && self.tokens[self.pos + 1].0 == Token::Choice {
                        match self.parse_enum_def(doc_comment) {
                            Ok(mut ed) => { ed.is_private = is_private; enum_defs.push(ed); }
                            Err(e) => break 'item Some(e),
                        }
                    } else if self.pos + 1 < self.tokens.len() && self.tokens[self.pos + 1].0 == Token::Trait {
                        match self.parse_trait_def(doc_comment) {
                            Ok(td) => trait_defs.push(td),
                            Err(e) => break 'item Some(e),
                        }
                    } else if self.pos + 1 < self.tokens.len() {
                        let is_name_token = matches!(&self.tokens[self.pos + 1].0,
                            Token::Identifier(_) | Token::Choice | Token::Field |
                            Token::Variant | Token::Structure | Token::Check |
                            Token::Trait | Token::Implement |
                            Token::Define | Token::Repeat | Token::Display |
                            Token::Break | Token::Continue | Token::Each |
                            Token::Multiply | Token::Returning
                        );
                        if is_name_token {
                            let is_method = self.pos + 2 < self.tokens.len() && self.tokens[self.pos + 2].0 == Token::On;
                            if is_method {
                                match self.parse_method_def(doc_comment) {
                                    Ok(mut md) => {
                                        md.is_total = md.is_total || is_total_prefix;
                                        md.is_nogc = md.is_nogc || is_nogc_prefix;
                                        method_defs.push(md);
                                    }
                                    Err(e) => break 'item Some(e),
                                }
                            } else {
                                match self.parse_function(false, doc_comment) {
                                    Ok(mut func) => {
                                        func.is_private = is_private;
                                        func.is_total = func.is_total || is_total_prefix;
                                        func.is_ghost = is_ghost_prefix;
                                        func.is_nogc = func.is_nogc || is_nogc_prefix;
                                        functions.push(func);
                                    }
                                    Err(e) => break 'item Some(e),
                                }
                            }
                        } else {
                            match self.parse_function(false, doc_comment) {
                                Ok(mut func) => {
                                    func.is_private = is_private;
                                    func.is_total = func.is_total || is_total_prefix;
                                    func.is_ghost = is_ghost_prefix;
                                    func.is_nogc = func.is_nogc || is_nogc_prefix;
                                    functions.push(func);
                                }
                                Err(e) => break 'item Some(e),
                            }
                        }
                    } else {
                        match self.parse_function(false, doc_comment) {
                            Ok(mut func) => {
                                func.is_private = is_private;
                                func.is_total = func.is_total || is_total_prefix;
                                func.is_ghost = is_ghost_prefix;
                                func.is_nogc = func.is_nogc || is_nogc_prefix;
                                functions.push(func);
                            }
                            Err(e) => break 'item Some(e),
                        }
                    }
                } else if self.peek() == &Token::Implement {
                    match self.parse_trait_impl() {
                        Ok(ti) => trait_impls.push(ti),
                        Err(e) => break 'item Some(e),
                    }
                } else if self.peek() == &Token::Set && !saw_top_level_exec {
                    let mut stmts = Vec::new();
                    match self.parse_statement_into(&mut stmts, false) {
                        Ok(()) => {
                            for stmt in stmts {
                                if matches!(stmt.node, StmtNode::Set(_, _, _)) {
                                    top_level_constants.push(stmt);
                                } else {
                                    saw_top_level_exec = true;
                                    script_stmts.push(stmt);
                                }
                            }
                        }
                        Err(e) => break 'item Some(e),
                    }
                } else if self.can_start_prose_stmt() {
                    saw_top_level_exec = true;
                    match self.parse_statement_into(&mut script_stmts, false) {
                        Ok(()) => {}
                        Err(e) => break 'item Some(e),
                    }
                } else {
                    let msg = if self.is_prose_closer() {
                        format!(
                            "Found {} outside of any open block — check if a 'To', 'If', 'Repeat', 'For', or 'Check' block above was already closed (or missing its opening '.').",
                            Self::describe_token(self.peek())
                        )
                    } else if self.peek() == &Token::Else || self.is_ident_word("otherwise") {
                        "Found 'Otherwise' / 'Else' without a matching 'If', 'Unless', or 'Check' right before it.".to_string()
                    } else {
                        format!(
                            "I didn't expect {} here at the top level of the file.",
                            Self::describe_token(self.peek())
                        )
                    };
                    break 'item Some(ParseError {
                        message: msg,
                        span: self.peek_span(),
                    });
                }
                None
            };

            if let Some(e) = err {
                self.errors.push(e);
                self.recover_to_next_top_level();
            }
        }

        if !self.errors.is_empty() {
            return Err(std::mem::take(&mut self.errors));
        }

        // Implicit top-level script: synthesize `main` when executable prose statements
        // appear at top level and no explicit `main` / `To start` was declared.
        if !script_stmts.is_empty() && !functions.iter().any(|f| f.name == "main") {
            let ends_with_return = script_stmts.last().is_some_and(|s| matches!(s.node, StmtNode::Return(_)));
            if !ends_with_return {
                script_stmts.push(Stmt::new(StmtNode::Return(Expr::new(ExprNode::Integer(0)))));
            }
            functions.push(Function {
                name: "main".to_string(),
                type_params: Vec::new(),
                params: Vec::new(),
                mut_borrow_params: Vec::new(),
                return_type: None,
                body: script_stmts,
                is_async: false,
                is_private: false,
                is_total: false,
                is_ghost: false,
                is_nogc: false,
                doc_comment: None,
            });
        }

        Ok(Program { imports, externals, functions, struct_defs, enum_defs, method_defs, trait_defs, trait_impls, top_level_constants })
    }

    /// Parse `A Pastry has a name (Text), a price (Number), and a stock (Number).`
    /// Also supports generic `A Box<T> has value (T).` and `A Box of T has value (T).`
    fn parse_prose_struct_def(&mut self, doc_comment: Option<String>) -> Result<StructDef, ParseError> {
        self.advance(); // consume "A" / "An"
        let (name, _) = self.expect_identifier()?;
        let type_params = self.parse_optional_type_params(true)?;
        self.advance(); // consume "has"
        let mut fields = Vec::new();
        loop {
            if (self.is_ident_word("a") || self.is_ident_word("an") || self.is_ident_word("the"))
                && matches!(self.peek_at(1), Token::Identifier(_))
            {
                self.advance();
            }
            let (field_name, _) = self.expect_identifier()?;
            let field_type = if self.peek() == &Token::LeftParen {
                self.advance(); // '('
                let ty = self.parse_type_annotation()?;
                self.expect(Token::RightParen)?;
                ty
            } else if self.peek() == &Token::As {
                self.advance();
                self.parse_type_annotation()?
            } else {
                TypeAnnotation::Int
            };
            let default_val = if self.peek() == &Token::Is || self.is_ident_word("default") {
                self.advance();
                Some(self.parse_expr(Precedence::Lowest)?)
            } else {
                None
            };
            fields.push((field_name, field_type, default_val));
            if self.peek() == &Token::Comma {
                self.advance();
                if self.peek() == &Token::And {
                    self.advance();
                }
            } else if self.peek() == &Token::And {
                self.advance();
            } else {
                break;
            }
        }
        if self.peek() == &Token::Period {
            self.advance();
        }
        self.skip_newlines();
        Ok(StructDef { name, type_params, fields, is_private: false, doc_comment })
    }

    /// Parse `A Payment can be Cash, or Card with digits (Number).`
    /// Also supports generic `A Option<T> can be Some with value (T) or None.`
    fn parse_prose_enum_def(&mut self, doc_comment: Option<String>) -> Result<EnumDef, ParseError> {
        self.advance(); // consume "A" / "An"
        let (name, _) = self.expect_identifier()?;
        let type_params = self.parse_optional_type_params(true)?;
        self.advance(); // consume "can"
        self.advance(); // consume "be" (Token::To)
        let mut variants = Vec::new();
        loop {
            if (self.is_ident_word("a") || self.is_ident_word("an"))
                && matches!(self.peek_at(1), Token::Identifier(_))
            {
                self.advance();
            }
            let (variant_name, _) = self.expect_identifier()?;
            let mut fields = Vec::new();
            if self.peek() == &Token::With {
                self.advance();
                loop {
                    if (self.is_ident_word("a") || self.is_ident_word("an") || self.is_ident_word("the"))
                        && matches!(self.peek_at(1), Token::Identifier(_))
                    {
                        self.advance();
                    }
                    let (fname, _) = self.expect_identifier()?;
                    let ftype = if self.peek() == &Token::LeftParen {
                        self.advance();
                        let ty = self.parse_type_annotation()?;
                        self.expect(Token::RightParen)?;
                        ty
                    } else if self.peek() == &Token::As {
                        self.advance();
                        self.parse_type_annotation()?
                    } else {
                        TypeAnnotation::Int
                    };
                    fields.push((fname, ftype));
                    if self.peek() == &Token::And {
                        self.advance();
                    } else {
                        break;
                    }
                }
            }
            variants.push((variant_name, fields));
            if self.peek() == &Token::Comma {
                self.advance();
                if self.is_ident_word("or") {
                    self.advance();
                }
            } else if self.is_ident_word("or") {
                self.advance();
            } else {
                break;
            }
        }
        if self.peek() == &Token::Period {
            self.advance();
        }
        self.skip_newlines();
        Ok(EnumDef { name, type_params, variants, is_private: false, doc_comment })
    }

    /// Parse `To start...`, `To <method> on [a] <Struct>...`, or `To <fn>[<T>] [with|of|for] <params> [returning <Type>][, | . | :] ...`
    fn parse_prose_to_def(&mut self, is_async: bool, doc_comment: Option<String>) -> Result<ProseTopDef, ParseError> {
        self.advance(); // consume "To"
        let (raw_name, _) = self.expect_identifier()?;
        let type_params = self.parse_optional_type_params(false)?;

        // Check for method: `To restock on [a|an|the] Pastry ...`
        let method_struct = if self.peek() == &Token::On {
            self.advance(); // consume "on"
            if (self.is_ident_word("a") || self.is_ident_word("an") || self.is_ident_word("the"))
                && matches!(self.peek_at(1), Token::Identifier(_))
            {
                self.advance();
            }
            let (sname, _) = self.expect_identifier()?;
            Some(sname)
        } else {
            None
        };

        let name = if !self.in_method && method_struct.is_none() && raw_name.eq_ignore_ascii_case("start") {
            "main".to_string()
        } else {
            raw_name
        };

        let mut params = Vec::new();
        let mut mut_borrow_params = Vec::new();
        // Optional lead-in preposition: `with`, `of`, `for` (or bare parameter right after fn name)
        let has_prep = matches!(self.peek(), Token::With | Token::Of | Token::For);
        if has_prep {
            self.advance();
        }
        let has_param = has_prep
            || (!matches!(
                self.peek(),
                Token::Returning | Token::Colon | Token::Comma | Token::Period | Token::Newline | Token::BlankLine | Token::EOF
            ) && !self.is_ident_word("giving"));
        if has_param {
            loop {
                if (self.is_ident_word("a") || self.is_ident_word("an") || self.is_ident_word("the"))
                    && matches!(self.peek_at(1), Token::Identifier(_) | Token::Borrow)
                {
                    self.advance();
                }
                let mut is_borrow = false;
                let mut is_mut_borrow = false;
                if (self.is_ident_word("mut") || self.is_ident_word("mutable"))
                    && self.peek_at(1) == &Token::Borrow
                {
                    self.advance();
                    self.advance();
                    is_borrow = true;
                    is_mut_borrow = true;
                } else if self.peek() == &Token::Borrow {
                    self.advance();
                    is_borrow = true;
                }
                let (pname, _) = self.expect_identifier()?;
                if is_mut_borrow {
                    mut_borrow_params.push(pname.clone());
                }
                let ptype = if self.peek() == &Token::LeftParen {
                    self.advance();
                    let ty = self.parse_type_annotation()?;
                    self.expect(Token::RightParen)?;
                    Some(ty)
                } else if self.peek() == &Token::As {
                    self.advance();
                    Some(self.parse_type_annotation()?)
                } else {
                    None
                };
                params.push((pname, is_borrow, ptype));
                if self.peek() == &Token::And {
                    self.advance();
                } else if self.peek() == &Token::Comma
                    && (self.peek_at(1) == &Token::And
                        || ((self.is_ident_word_at(1, "a")
                            || self.is_ident_word_at(1, "an")
                            || self.is_ident_word_at(1, "the"))
                            && matches!(self.peek_at(2), Token::Identifier(_) | Token::Borrow))
                        || matches!(self.peek_at(2), Token::LeftParen | Token::As))
                {
                    self.advance();
                    if self.peek() == &Token::And {
                        self.advance();
                    }
                } else {
                    break;
                }
            }
        }

        let mut return_type = None;
        if self.peek() == &Token::Returning || self.is_ident_word("giving") {
            self.advance();
            if (self.is_ident_word("a") || self.is_ident_word("an"))
                && matches!(self.peek_at(1), Token::Identifier(_))
            {
                self.advance();
            }
            return_type = Some(self.parse_type_annotation()?);
        }

        let prev_in_method = self.in_method;
        let prev_total = self.cur_fn_total;
        let prev_nogc = self.cur_fn_nogc;
        self.in_method = prev_in_method || method_struct.is_some();
        self.cur_fn_total = false;
        self.cur_fn_nogc = false;
        let body_res = self.parse_clause_body(true, false);
        let is_total = self.cur_fn_total;
        let is_nogc = self.cur_fn_nogc;
        self.in_method = prev_in_method;
        self.cur_fn_total = prev_total;
        self.cur_fn_nogc = prev_nogc;
        let body = body_res?;
        if let Some(struct_name) = method_struct {
            Ok(ProseTopDef::Method(MethodDef { name, struct_name, params, mut_borrow_params, return_type, body, is_total, is_nogc, doc_comment }))
        } else {
            Ok(ProseTopDef::Func(Function { name, type_params, params, mut_borrow_params, return_type, body, is_async, is_private: false, is_total, is_ghost: false, is_nogc, doc_comment }))
        }
    }

    fn parse_external_def(&mut self, is_trusted: bool) -> Result<crate::ast::ExternalFunction, ParseError> {
        self.advance(); // consume "external"
        self.expect(Token::Define)?;
        let (name, _) = self.expect_identifier()?;
        let mut params = Vec::new();
        let mut mut_borrow_params = Vec::new();
        if self.peek() == &Token::With {
            self.advance(); // consume "with"
            let mut is_borrow = false;
            let mut is_mut_borrow = false;
            if (self.is_ident_word("mut") || self.is_ident_word("mutable"))
                && self.peek_at(1) == &Token::Borrow
            {
                self.advance();
                self.advance();
                is_borrow = true;
                is_mut_borrow = true;
            } else if self.peek() == &Token::Borrow {
                self.advance();
                is_borrow = true;
            }
            let (first_param, _) = self.expect_identifier()?;
            if is_mut_borrow {
                mut_borrow_params.push(first_param.clone());
            }
            let mut first_type = None;
            if self.peek() == &Token::As {
                self.advance(); // consume "as"
                first_type = Some(self.parse_type_annotation()?);
            }
            params.push((first_param, is_borrow, first_type));
            while self.peek() == &Token::And {
                self.advance(); // consume "and"
                let mut next_is_borrow = false;
                let mut next_is_mut = false;
                if (self.is_ident_word("mut") || self.is_ident_word("mutable"))
                    && self.peek_at(1) == &Token::Borrow
                {
                    self.advance();
                    self.advance();
                    next_is_borrow = true;
                    next_is_mut = true;
                } else if self.peek() == &Token::Borrow {
                    self.advance();
                    next_is_borrow = true;
                }
                let (next_param, _) = self.expect_identifier()?;
                if next_is_mut {
                    mut_borrow_params.push(next_param.clone());
                }
                let mut next_type = None;
                if self.peek() == &Token::As {
                    self.advance(); // consume "as"
                    next_type = Some(self.parse_type_annotation()?);
                }
                params.push((next_param, next_is_borrow, next_type));
            }
        }
        let mut return_type = None;
        if self.peek() == &Token::Returning {
            self.advance(); // consume "returning"
            return_type = Some(self.parse_type_annotation()?);
        }
        let mut contracts = Vec::new();
        if self.peek() == &Token::Colon {
            self.advance();
            self.skip_newlines();
            if self.peek() == &Token::Indent {
                let block = self.parse_block()?;
                for st in block {
                    if matches!(st.node, StmtNode::Requires(_) | StmtNode::Ensures(_)) {
                        contracts.push(st);
                    }
                }
            }
        } else {
            if self.peek() == &Token::Period {
                self.advance();
            }
            self.skip_newlines();
        }
        while self.is_ident_word("requires")
            || self.is_ident_word("ensures")
            || self.is_ident_word("guarantees")
            || (self.is_ident_word("it")
                && (self.is_ident_word_at(1, "requires")
                    || self.is_ident_word_at(1, "ensures")
                    || self.is_ident_word_at(1, "guarantees")))
        {
            self.parse_statement_into(&mut contracts, false)?;
            self.skip_newlines();
        }
        Ok(crate::ast::ExternalFunction { name, params, mut_borrow_params, return_type, is_trusted, contracts })
    }

    fn parse_struct_def(&mut self, doc_comment: Option<String>) -> Result<StructDef, ParseError> {
        self.expect(Token::Define)?;
        self.expect(Token::Structure)?;
        let (name, _) = self.expect_identifier()?;

        // Parse optional type parameters: `<T, U>` or `of T and U`
        let type_params = self.parse_optional_type_params(true)?;

        self.expect(Token::Colon)?;
        self.skip_newlines();

        // Parse the indented block of field declarations
        self.expect(Token::Indent)?;

        let mut fields = Vec::new();
        while self.peek() != &Token::Dedent && self.peek() != &Token::EOF {
            if matches!(self.peek(), Token::Newline | Token::BlankLine) {
                self.advance();
                continue;
            }

            // Expect: field <name> as <Type>
            self.expect(Token::Field)?;
            let (field_name, _) = self.expect_identifier()?;
            self.expect(Token::As)?;
            let field_type = self.parse_type_annotation()?;
            // Parse optional default value: is <expr>
            let default_val = if self.peek() == &Token::Is {
                self.advance(); // consume 'is'
                Some(self.parse_expr(Precedence::Lowest)?)
            } else {
                None
            };
            fields.push((field_name, field_type, default_val));
            self.skip_newlines();
        }

        if self.peek() == &Token::Dedent {
            self.advance();
        }

        Ok(StructDef { name, type_params, fields, is_private: false, doc_comment })
    }

    fn parse_enum_def(&mut self, doc_comment: Option<String>) -> Result<EnumDef, ParseError> {
        self.expect(Token::Define)?;
        self.expect(Token::Choice)?;
        let (name, _) = self.expect_identifier()?;

        // Parse optional type parameters: `<T, E>` or `of T and E`
        let type_params = self.parse_optional_type_params(true)?;

        self.expect(Token::Colon)?;
        self.skip_newlines();

        self.expect(Token::Indent)?;

        let mut variants = Vec::new();
        while self.peek() != &Token::Dedent && self.peek() != &Token::EOF {
            if matches!(self.peek(), Token::Newline | Token::BlankLine) {
                self.advance();
                continue;
            }

            // Expect: variant <Name> with <field> as <Type> and <field> as <Type> ...
            // Or:     variant <Name>
            self.expect(Token::Variant)?;
            let (variant_name, _) = self.expect_identifier()?;

            let mut fields = Vec::new();
            if self.peek() == &Token::With {
                self.advance(); // consume "with"
                let (field_name, _) = self.expect_identifier()?;
                self.expect(Token::As)?;
                let field_type = self.parse_type_annotation()?;
                fields.push((field_name, field_type));

                while self.peek() == &Token::And {
                    self.advance(); // consume "and"
                    let (next_field, _) = self.expect_identifier()?;
                    self.expect(Token::As)?;
                    let next_type = self.parse_type_annotation()?;
                    fields.push((next_field, next_type));
                }
            }

            variants.push((variant_name, fields));
            self.skip_newlines();
        }

        if self.peek() == &Token::Dedent {
            self.advance();
        }

        Ok(EnumDef { name, type_params, variants, is_private: false, doc_comment })
    }

    fn parse_function(&mut self, is_async: bool, doc_comment: Option<String>) -> Result<Function, ParseError> {
        self.expect(Token::Define)?;
        let (name, _name_span) = self.expect_identifier()?;
        let type_params = self.parse_optional_type_params(false)?;
        
        let mut params = Vec::new();
        let mut mut_borrow_params = Vec::new();
        if self.peek() == &Token::With {
            self.advance(); // consume "with"
            let mut is_borrow = false;
            let mut is_mut = false;
            if (self.is_ident_word("mut") || self.is_ident_word("mutable"))
                && self.peek_at(1) == &Token::Borrow
            {
                self.advance();
                self.advance();
                is_borrow = true;
                is_mut = true;
            } else if self.peek() == &Token::Borrow {
                self.advance();
                is_borrow = true;
            }
            let (first_param, _) = self.expect_identifier()?;
            if is_mut {
                mut_borrow_params.push(first_param.clone());
            }
            let mut first_type = None;
            if self.peek() == &Token::As {
                self.advance(); // consume "as"
                first_type = Some(self.parse_type_annotation()?);
            }
            params.push((first_param, is_borrow, first_type));
            
            while self.peek() == &Token::And {
                self.advance(); // consume "and"
                let mut next_is_borrow = false;
                let mut next_is_mut = false;
                if (self.is_ident_word("mut") || self.is_ident_word("mutable"))
                    && self.peek_at(1) == &Token::Borrow
                {
                    self.advance();
                    self.advance();
                    next_is_borrow = true;
                    next_is_mut = true;
                } else if self.peek() == &Token::Borrow {
                    self.advance();
                    next_is_borrow = true;
                }
                let (next_param, _) = self.expect_identifier()?;
                if next_is_mut {
                    mut_borrow_params.push(next_param.clone());
                }
                let mut next_type = None;
                if self.peek() == &Token::As {
                    self.advance(); // consume "as"
                    next_type = Some(self.parse_type_annotation()?);
                }
                params.push((next_param, next_is_borrow, next_type));
            }
        }

        // Detect wrong argument order: "define foo with x on Type:" should be
        // "define foo on Type with x:"
        if self.peek() == &Token::On {
            return Err(ParseError {
                message: format!(
                    "Wrong argument order in method definition. \
                     Use: define {} on <Type> with <params>:",
                    name
                ),
                span: self.peek_span(),
            });
        }

        let mut return_type = None;
        if self.peek() == &Token::Returning {
            self.advance(); // consume "returning"
            return_type = Some(self.parse_type_annotation()?);
        }

        let prev_total = self.cur_fn_total;
        let prev_nogc = self.cur_fn_nogc;
        self.cur_fn_total = false;
        self.cur_fn_nogc = false;
        let body_res = self.parse_clause_body(true, false);
        let is_total = self.cur_fn_total;
        let is_nogc = self.cur_fn_nogc;
        self.cur_fn_total = prev_total;
        self.cur_fn_nogc = prev_nogc;
        let body = body_res?;

        Ok(Function { name, type_params, params, mut_borrow_params, return_type, body, is_async, is_private: false, is_total, is_ghost: false, is_nogc, doc_comment })
    }

    fn parse_method_def(&mut self, doc_comment: Option<String>) -> Result<MethodDef, ParseError> {
        self.expect(Token::Define)?;
        let (name, _) = self.expect_identifier()?;
        self.expect(Token::On)?;
        let (struct_name, _) = self.expect_identifier()?;

        let mut params = Vec::new();
        let mut mut_borrow_params = Vec::new();
        if self.peek() == &Token::With {
            self.advance(); // consume "with"
            let mut is_borrow = false;
            let mut is_mut = false;
            if (self.is_ident_word("mut") || self.is_ident_word("mutable"))
                && self.peek_at(1) == &Token::Borrow
            {
                self.advance();
                self.advance();
                is_borrow = true;
                is_mut = true;
            } else if self.peek() == &Token::Borrow {
                self.advance();
                is_borrow = true;
            }
            let (first_param, _) = self.expect_identifier()?;
            if is_mut {
                mut_borrow_params.push(first_param.clone());
            }
            let mut first_type = None;
            if self.peek() == &Token::As {
                self.advance();
                first_type = Some(self.parse_type_annotation()?);
            }
            params.push((first_param, is_borrow, first_type));
            while self.peek() == &Token::And {
                self.advance();
                let mut next_is_borrow = false;
                let mut next_is_mut = false;
                if (self.is_ident_word("mut") || self.is_ident_word("mutable"))
                    && self.peek_at(1) == &Token::Borrow
                {
                    self.advance();
                    self.advance();
                    next_is_borrow = true;
                    next_is_mut = true;
                } else if self.peek() == &Token::Borrow {
                    self.advance();
                    next_is_borrow = true;
                }
                let (next_param, _) = self.expect_identifier()?;
                if next_is_mut {
                    mut_borrow_params.push(next_param.clone());
                }
                let mut next_type = None;
                if self.peek() == &Token::As {
                    self.advance();
                    next_type = Some(self.parse_type_annotation()?);
                }
                params.push((next_param, next_is_borrow, next_type));
            }
        }

        let mut return_type = None;
        if self.peek() == &Token::Returning {
            self.advance();
            return_type = Some(self.parse_type_annotation()?);
        }

        let prev_in_method = self.in_method;
        let prev_total = self.cur_fn_total;
        let prev_nogc = self.cur_fn_nogc;
        self.in_method = true;
        self.cur_fn_total = false;
        self.cur_fn_nogc = false;
        let body_res = self.parse_clause_body(true, false);
        let is_total = self.cur_fn_total;
        let is_nogc = self.cur_fn_nogc;
        self.in_method = prev_in_method;
        self.cur_fn_total = prev_total;
        self.cur_fn_nogc = prev_nogc;
        let body = body_res?;
        Ok(MethodDef { name, struct_name, params, mut_borrow_params, return_type, body, is_total, is_nogc, doc_comment })
    }

    fn parse_trait_def(&mut self, doc_comment: Option<String>) -> Result<TraitDef, ParseError> {
        self.expect(Token::Define)?;
        self.expect(Token::Trait)?;
        let (name, _) = self.expect_identifier()?;
        self.expect(Token::Colon)?;
        self.skip_newlines();

        self.expect(Token::Indent)?;
        let mut associated_types = Vec::new();
        let mut method_signatures = Vec::new();

        while self.peek() != &Token::Dedent && self.peek() != &Token::EOF {
            if matches!(self.peek(), Token::Newline | Token::BlankLine) {
                self.advance();
                continue;
            }

            if self.is_ident_word("type") {
                self.advance();
                let (assoc_name, _) = self.expect_identifier()?;
                if matches!(self.peek(), Token::Period | Token::Colon) {
                    self.advance();
                }
                associated_types.push(assoc_name);
                self.skip_newlines();
                continue;
            }

            if self.peek() == &Token::Define || self.is_word("to") {
                self.advance();
            } else {
                self.expect(Token::Define)?;
            }
            let (method_name, _) = self.expect_identifier()?;

            let mut params = Vec::new();
            if self.peek() == &Token::With {
                self.advance();
                // Parse params (skip "self" as it's implicit)
                let (first_param, _) = self.expect_identifier()?;
                if first_param != "self" {
                    let mut first_type = None;
                    if self.peek() == &Token::As {
                        self.advance();
                        first_type = Some(self.parse_type_annotation()?);
                    }
                    params.push((first_param, false, first_type));
                }
                while self.peek() == &Token::And {
                    self.advance();
                    let (next_param, _) = self.expect_identifier()?;
                    let mut next_type = None;
                    if self.peek() == &Token::As {
                        self.advance();
                        next_type = Some(self.parse_type_annotation()?);
                    }
                    params.push((next_param, false, next_type));
                }
            }

            let mut return_type = None;
            if self.peek() == &Token::Returning {
                self.advance();
                return_type = Some(self.parse_type_annotation()?);
            }

            if matches!(self.peek(), Token::Period | Token::Colon) {
                self.advance();
            }
            method_signatures.push((method_name, params, return_type));
            self.skip_newlines();
        }

        if self.peek() == &Token::Dedent {
            self.advance();
        }

        Ok(TraitDef { name, associated_types, method_signatures, doc_comment })
    }

    fn parse_trait_impl(&mut self) -> Result<TraitImpl, ParseError> {
        self.expect(Token::Implement)?;
        let (trait_name, _) = self.expect_identifier()?;
        self.expect(Token::For)?;
        let (for_type, _) = self.expect_identifier()?;
        self.expect(Token::Colon)?;
        self.skip_newlines();

        self.expect(Token::Indent)?;
        let mut associated_types = Vec::new();
        let mut methods = Vec::new();

        let prev_in_method = self.in_method;
        self.in_method = true;
        while self.peek() != &Token::Dedent && self.peek() != &Token::EOF {
            if matches!(self.peek(), Token::Newline | Token::BlankLine) {
                self.advance();
                continue;
            }

            if self.is_ident_word("type") {
                self.advance();
                let (assoc_name, _) = self.expect_identifier()?;
                if matches!(self.peek(), Token::Is | Token::As | Token::Equals) {
                    self.advance();
                }
                let assoc_ty = self.parse_type_annotation()?;
                if self.peek() == &Token::Period {
                    self.advance();
                }
                associated_types.push((assoc_name, assoc_ty));
                self.skip_newlines();
                continue;
            }

            let func = if self.is_word("to") {
                match self.parse_prose_to_def(false, None) {
                    Ok(ProseTopDef::Func(f)) => f,
                    Ok(ProseTopDef::Method(m)) => Function {
                        name: m.name,
                        type_params: Vec::new(),
                        params: m.params,
                        mut_borrow_params: m.mut_borrow_params,
                        return_type: m.return_type,
                        body: m.body,
                        is_async: false,
                        is_private: false,
                        is_total: m.is_total,
                        is_ghost: false,
                        is_nogc: m.is_nogc,
                        doc_comment: m.doc_comment,
                    },
                    Err(e) => {
                        self.in_method = prev_in_method;
                        return Err(e);
                    }
                }
            } else {
                match self.parse_function(false, None) {
                    Ok(f) => f,
                    Err(e) => {
                        self.in_method = prev_in_method;
                        return Err(e);
                    }
                }
            };
            methods.push(func);
        }
        self.in_method = prev_in_method;

        if self.peek() == &Token::Dedent {
            self.advance();
        }

        Ok(TraitImpl { trait_name, for_type, associated_types, methods })
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, ParseError> {
        self.expect(Token::Indent)?;
        
        let mut statements = Vec::new();
        while self.peek() != &Token::Dedent && self.peek() != &Token::EOF {
            if matches!(self.peek(), Token::Newline | Token::BlankLine | Token::Period) {
                self.advance();
                continue;
            }
            match self.parse_statement_into(&mut statements, false) {
                Ok(()) => {}
                Err(e) => {
                    self.errors.push(e);
                    self.recover_to_next_statement();
                }
            }
        }

        if self.peek() == &Token::Dedent {
            self.advance();
        } else {
            return Err(ParseError {
                message: "Expected end of block (dedent)".to_string(),
                span: self.peek_span(),
            });
        }

        Ok(statements)
    }

    /// Parse an Inform 7–style inline or semicolon-chained clause after `,`:
    /// `<stmt> [; <stmt> | then <stmt> ...] [.]`
    fn parse_inline_prose_body(&mut self) -> Result<Vec<Stmt>, ParseError> {
        let mut stmts = Vec::new();
        self.skip_single_newlines();
        self.parse_statement_into(&mut stmts, true)?;
        loop {
            if self.peek() == &Token::Semicolon || self.is_ident_word("then") {
                self.advance();
                self.skip_single_newlines();
                if matches!(self.peek(), Token::Period | Token::Newline | Token::BlankLine | Token::EOF | Token::Dedent) {
                    break;
                }
                self.parse_statement_into(&mut stmts, true)?;
            } else {
                break;
            }
        }
        if self.peek() == &Token::Period {
            self.advance();
        }
        if self.peek() == &Token::Newline {
            self.advance();
        }
        Ok(stmts)
    }

    fn is_top_level_decl_at(&self, idx: usize) -> bool {
        let tok = if idx < self.tokens.len() { &self.tokens[idx].0 } else { &Token::EOF };
        let tok1 = if idx + 1 < self.tokens.len() { &self.tokens[idx + 1].0 } else { &Token::EOF };
        let tok2 = if idx + 2 < self.tokens.len() { &self.tokens[idx + 2].0 } else { &Token::EOF };
        let tok3 = if idx + 3 < self.tokens.len() { &self.tokens[idx + 3].0 } else { &Token::EOF };
        if matches!(
            tok,
            Token::Define | Token::Async | Token::External | Token::Implement
            | Token::Import | Token::EOF | Token::Dedent
        ) {
            return true;
        }
        if Self::token_word(tok).is_some_and(|w| w.eq_ignore_ascii_case("to")) && tok1 != &Token::LeftParen {
            return true;
        }
        if matches!(tok, Token::Identifier(w) if w.eq_ignore_ascii_case("a") || w.eq_ignore_ascii_case("an"))
            && matches!(tok1, Token::Identifier(_))
        {
            if matches!(tok2, Token::Identifier(w) if w.eq_ignore_ascii_case("has")) {
                return true;
            }
            if matches!(tok2, Token::Identifier(w) if w.eq_ignore_ascii_case("can"))
                && Self::token_word(tok3).is_some_and(|w| w.eq_ignore_ascii_case("to"))
            {
                return true;
            }
        }
        if matches!(tok, Token::Identifier(w) if matches!(
            w.to_ascii_lowercase().as_str(),
            "total" | "ghost" | "lemma" | "nogc" | "no_gc" | "deterministic"
        )) && (matches!(tok1, Token::Define | Token::Async | Token::Private)
            || Self::token_word(tok1).is_some_and(|w| matches!(
                w.to_ascii_lowercase().as_str(),
                "to" | "total" | "ghost" | "lemma" | "nogc" | "no_gc" | "deterministic"
            )))
        {
            return true;
        }
        if matches!(tok, Token::Identifier(w) if w.eq_ignore_ascii_case("trusted"))
            && tok1 == &Token::External
        {
            return true;
        }
        if matches!(tok, Token::Identifier(w) if w.eq_ignore_ascii_case("use") || w.eq_ignore_ascii_case("include"))
            && matches!(tok1, Token::StringLiteral(_))
        {
            return true;
        }
        false
    }

    fn is_closer_at(&self, idx: usize) -> Option<usize> {
        let tok = if idx < self.tokens.len() { &self.tokens[idx].0 } else { &Token::EOF };
        let tok1 = if idx + 1 < self.tokens.len() { &self.tokens[idx + 1].0 } else { &Token::EOF };
        let tok2 = if idx + 2 < self.tokens.len() { &self.tokens[idx + 2].0 } else { &Token::EOF };
        if tok1 == &Token::LeftParen {
            return None;
        }
        let is_term = |t: &Token| matches!(t, Token::Period | Token::Newline | Token::BlankLine | Token::EOF | Token::Dedent);
        if matches!(tok, Token::Identifier(w) if w.eq_ignore_ascii_case("done")) && is_term(tok1) {
            return Some(1);
        }
        if matches!(tok, Token::Identifier(w) if w.eq_ignore_ascii_case("end")) {
            if is_term(tok1) {
                return Some(1);
            }
            if Self::token_word(tok1).is_some_and(|w| {
                matches!(
                    w.to_ascii_lowercase().as_str(),
                    "if" | "while" | "until" | "repeat" | "loop" | "for" | "check"
                    | "when" | "unless" | "function" | "procedure" | "method"
                )
            }) {
                return Some(2);
            }
        }
        if matches!(tok, Token::Identifier(w) if w.eq_ignore_ascii_case("that"))
            && Self::token_word(tok1).is_some_and(|w| w.eq_ignore_ascii_case("is"))
            && matches!(tok2, Token::Identifier(w) if w.eq_ignore_ascii_case("all"))
        {
            return Some(3);
        }
        None
    }

    /// Look ahead past a `BlankLine` inside a `To ... .` definition to see whether
    /// an explicit `Done.` / `End.` / `That is all.` closes this rule before the next
    /// top-level declaration. Allows readable blank lines inside multi-paragraph `To`
    /// rules while preserving Inform 7 blank-line termination for concise paragraph rules.
    fn has_explicit_closer_ahead(&self) -> bool {
        let mut idx = self.pos + 1;
        while idx < self.tokens.len()
            && matches!(self.tokens[idx].0, Token::Newline | Token::BlankLine | Token::Period)
        {
            idx += 1;
        }
        if self.is_top_level_decl_at(idx) {
            return false;
        }
        let mut depth: i32 = 0;
        let mut at_stmt = true;
        while idx < self.tokens.len() {
            let tok = &self.tokens[idx].0;
            if matches!(tok, Token::Newline | Token::BlankLine | Token::Period | Token::Semicolon) {
                at_stmt = true;
                idx += 1;
                continue;
            }
            if at_stmt {
                if self.is_top_level_decl_at(idx) {
                    return false;
                }
                if let Some(len) = self.is_closer_at(idx) {
                    if depth == 0 {
                        return true;
                    }
                    depth -= 1;
                    idx += len;
                    at_stmt = false;
                    continue;
                }
                let starts_flat = matches!(
                    tok,
                    Token::If | Token::While | Token::Repeat | Token::For | Token::Check
                ) || matches!(
                    tok,
                    Token::Identifier(w)
                    if matches!(w.to_ascii_lowercase().as_str(), "unless" | "until" | "loop")
                );
                if starts_flat {
                    let mut j = idx + 1;
                    while j < self.tokens.len()
                        && !matches!(
                            self.tokens[j].0,
                            Token::Period | Token::Comma | Token::Colon | Token::Newline | Token::BlankLine | Token::EOF
                        )
                    {
                        j += 1;
                    }
                    if j < self.tokens.len() && self.tokens[j].0 == Token::Period {
                        depth += 1;
                    }
                    idx = j + 1;
                    at_stmt = true;
                    continue;
                }
                at_stmt = false;
            }
            idx += 1;
        }
        false
    }

    /// Parse a flat (non-indented) multi-sentence prose block ended by `Done.` / `End.` /
    /// `That is all.`, or (when `stop_at_otherwise`) `Otherwise`/`Else`, or (when
    /// `stop_at_blank_line`) an empty paragraph line when no explicit closer follows.
    fn parse_flat_block(&mut self, stop_at_blank_line: bool, stop_at_otherwise: bool) -> Result<Vec<Stmt>, ParseError> {
        let mut stmts = Vec::new();
        loop {
            while self.peek() == &Token::Newline || self.peek() == &Token::Period {
                self.advance();
            }
            if matches!(self.peek(), Token::EOF | Token::Dedent) {
                break;
            }
            if self.peek() == &Token::BlankLine {
                if stop_at_blank_line && !self.has_explicit_closer_ahead() {
                    self.advance(); // consume paragraph-ending blank line
                    break;
                } else {
                    self.advance();
                    continue;
                }
            }
            if stop_at_otherwise && (self.peek() == &Token::Else || self.is_ident_word("otherwise")) {
                break;
            }
            if self.is_prose_closer() {
                self.consume_prose_closer();
                break;
            }
            self.parse_statement_into(&mut stmts, false)?;
        }
        Ok(stmts)
    }

    /// Unified body parser supporting:
    ///   - `: <indent block>` (classic ErnosPlain)
    ///   - `: <inline stmt>` or `: <flat prose block>`
    ///   - `, <inline / semicolon prose clause>.` (Inform 7 style)
    ///   - `. <flat multi-sentence prose block> Done.` / blank line (Inform 7 paragraph style)
    fn parse_clause_body(&mut self, is_top_level_def: bool, stop_at_otherwise: bool) -> Result<Vec<Stmt>, ParseError> {
        match self.peek() {
            Token::Colon => {
                self.advance(); // consume ':'
                if self.peek() == &Token::Newline || self.peek() == &Token::BlankLine {
                    self.skip_newlines();
                    if self.peek() == &Token::Indent {
                        self.parse_block()
                    } else {
                        self.parse_flat_block(is_top_level_def, stop_at_otherwise)
                    }
                } else {
                    self.parse_inline_prose_body()
                }
            }
            Token::Comma => {
                self.advance(); // consume ','
                self.parse_inline_prose_body()
            }
            Token::Period => {
                self.advance(); // consume '.'
                self.skip_single_newlines();
                self.parse_flat_block(is_top_level_def, stop_at_otherwise)
            }
            other => Err(ParseError {
                message: format!(
                    "Expected ':', ',', or '.' to begin this block, but found {}",
                    Self::describe_token(other)
                ),
                span: self.peek_span(),
            }),
        }
    }

    fn parse_prose_arg_list(&mut self) -> Result<Vec<Expr>, ParseError> {
        let mut args = Vec::new();
        if self.peek() == &Token::With {
            self.advance();
            let prev_in_cond = self.in_condition;
            self.in_condition = false;
            let arg_prec = if prev_in_cond { Precedence::Comparison } else { Precedence::Lowest };
            args.push(self.parse_expr(arg_prec)?);
            loop {
                if self.peek() == &Token::Comma {
                    if prev_in_cond
                        || self.is_ident_word_at(1, "then")
                        || (self.peek_at(1) == &Token::And && self.is_ident_word_at(2, "then"))
                    {
                        break;
                    }
                    self.advance();
                    if self.peek() == &Token::And {
                        self.advance();
                    }
                    args.push(self.parse_expr(arg_prec)?);
                } else if self.peek() == &Token::And {
                    if self.is_ident_word_at(1, "then") {
                        break;
                    }
                    self.advance();
                    args.push(self.parse_expr(arg_prec)?);
                } else {
                    break;
                }
            }
            self.in_condition = prev_in_cond;
        }
        Ok(args)
    }

    fn parse_if_tail(&mut self, cond: Expr, inline_mode: bool) -> Result<Stmt, ParseError> {
        let then_branch = self.parse_clause_body(false, true)?;
        let mut else_branch = None;
        if !inline_mode {
            // Allow an adjacent Otherwise/Else after a single newline (not across a blank line)
            let saved_pos = self.pos;
            if self.peek() == &Token::Newline {
                self.advance();
            }
            if self.peek() == &Token::Else || self.is_ident_word("otherwise") {
                self.advance(); // consume "else" / "otherwise"
                if self.peek() == &Token::If || self.is_ident_word("if") {
                    self.advance();
                    let prev_in_condition = self.in_condition;
                    self.in_condition = true;
                    let elif_cond = self.parse_expr(Precedence::Lowest)?;
                    self.in_condition = prev_in_condition;
                    let elif_stmt = self.parse_if_tail(elif_cond, false)?;
                    else_branch = Some(vec![elif_stmt]);
                } else if self.is_ident_word("unless") {
                    self.advance();
                    let prev_in_condition = self.in_condition;
                    self.in_condition = true;
                    let ucond = self.parse_expr(Precedence::Lowest)?;
                    self.in_condition = prev_in_condition;
                    let neg = Expr::with_span(ExprNode::UnaryNot(Box::new(ucond)), self.peek_span());
                    let elif_stmt = self.parse_if_tail(neg, false)?;
                    else_branch = Some(vec![elif_stmt]);
                } else {
                    else_branch = Some(self.parse_clause_body(false, false)?);
                }
            } else {
                self.pos = saved_pos;
            }
        }
        Ok(Stmt::new(StmtNode::If(cond, then_branch, else_branch)))
    }

    fn parse_repeat_count_loop(&mut self, count_expr: Expr, body: Vec<Stmt>, out: &mut Vec<Stmt>, span: Span) {
        let counter = self.fresh_temp("rep");
        let limit = self.fresh_temp("lim");
        out.push(Stmt::new(StmtNode::Set(
            counter.clone(),
            Expr::with_span(ExprNode::Integer(0), span),
            Some(TypeAnnotation::Int),
        )));
        out.push(Stmt::new(StmtNode::Set(
            limit.clone(),
            count_expr,
            Some(TypeAnnotation::Int),
        )));
        let cond = Expr::with_span(
            ExprNode::Comparison(
                Box::new(Expr::with_span(ExprNode::Identifier(counter.clone()), span)),
                CompOp::LessThan,
                Box::new(Expr::with_span(ExprNode::Identifier(limit), span)),
            ),
            span,
        );
        let inc = Stmt::new(StmtNode::Set(
            counter.clone(),
            Expr::with_span(
                ExprNode::Binary(
                    Box::new(Expr::with_span(ExprNode::Identifier(counter), span)),
                    Op::Add,
                    Box::new(Expr::with_span(ExprNode::Integer(1), span)),
                ),
                span,
            ),
            None,
        ));
        let mut loop_body = Vec::with_capacity(body.len() + 1);
        loop_body.push(inc);
        loop_body.extend(body);
        out.push(Stmt::new(StmtNode::RepeatWhile(cond, loop_body)));
    }

    fn parse_for_range_loop(&mut self, loop_var: String, start_expr: Expr, end_expr: Expr, body: Vec<Stmt>, out: &mut Vec<Stmt>, span: Span) {
        let idx_var = self.fresh_temp("fi");
        let end_var = self.fresh_temp("fe");
        let init_idx = Expr::with_span(
            ExprNode::Binary(
                Box::new(start_expr),
                Op::Sub,
                Box::new(Expr::with_span(ExprNode::Integer(1), span)),
            ),
            span,
        );
        out.push(Stmt::new(StmtNode::Set(idx_var.clone(), init_idx, Some(TypeAnnotation::Int))));
        out.push(Stmt::new(StmtNode::Set(end_var.clone(), end_expr, Some(TypeAnnotation::Int))));
        let cond = Expr::with_span(
            ExprNode::Comparison(
                Box::new(Expr::with_span(ExprNode::Identifier(idx_var.clone()), span)),
                CompOp::LessThan,
                Box::new(Expr::with_span(ExprNode::Identifier(end_var), span)),
            ),
            span,
        );
        let inc = Stmt::new(StmtNode::Set(
            idx_var.clone(),
            Expr::with_span(
                ExprNode::Binary(
                    Box::new(Expr::with_span(ExprNode::Identifier(idx_var.clone()), span)),
                    Op::Add,
                    Box::new(Expr::with_span(ExprNode::Integer(1), span)),
                ),
                span,
            ),
            None,
        ));
        let bind = Stmt::new(StmtNode::Set(
            loop_var,
            Expr::with_span(ExprNode::Identifier(idx_var), span),
            None,
        ));
        let mut loop_body = Vec::with_capacity(body.len() + 2);
        loop_body.push(inc);
        loop_body.push(bind);
        loop_body.extend(body);
        out.push(Stmt::new(StmtNode::RepeatWhile(cond, loop_body)));
    }

    fn parse_single_match_pattern(&mut self) -> Result<String, ParseError> {
        if (self.is_ident_word("a") || self.is_ident_word("an"))
            && matches!(self.peek_at(1), Token::Identifier(s) if s.chars().next().map(|c| c.is_uppercase()).unwrap_or(false))
        {
            self.advance();
        }
        match self.peek().clone() {
            Token::StringLiteral(s) => {
                self.advance();
                Ok(s)
            }
            Token::Integer(n) => {
                self.advance();
                Ok(n.to_string())
            }
            Token::Minus => {
                if let Token::Integer(n) = self.peek_at(1).clone() {
                    self.advance();
                    self.advance();
                    Ok(format!("-{}", n))
                } else {
                    let (name, _) = self.expect_identifier()?;
                    Ok(name)
                }
            }
            Token::True => {
                self.advance();
                Ok("1".to_string())
            }
            Token::False => {
                self.advance();
                Ok("0".to_string())
            }
            _ => {
                let (name, _) = self.expect_identifier()?;
                if name.eq_ignore_ascii_case("yes") {
                    Ok("1".to_string())
                } else if name.eq_ignore_ascii_case("no") {
                    Ok("0".to_string())
                } else {
                    Ok(name)
                }
            }
        }
    }

    fn parse_match_pattern(&mut self) -> Result<String, ParseError> {
        let mut pat = self.parse_single_match_pattern()?;
        while self.peek() == &Token::LogicalOr || self.is_ident_word("or") {
            self.advance();
            let next = self.parse_single_match_pattern()?;
            pat.push('\x1f');
            pat.push_str(&next);
        }
        Ok(pat)
    }

    fn parse_optional_match_guard(&mut self) -> Result<Option<Expr>, ParseError> {
        if self.peek() == &Token::If || self.is_ident_word("where") {
            self.advance();
            let prev_in_condition = self.in_condition;
            self.in_condition = true;
            let guard = self.parse_expr(Precedence::Lowest)?;
            self.in_condition = prev_in_condition;
            Ok(Some(guard))
        } else {
            Ok(None)
        }
    }

    fn parse_check_stmt(&mut self) -> Result<Stmt, ParseError> {
        let match_expr = self.parse_expr(Precedence::Lowest)?;
        let mut arms = Vec::new();

        if self.peek() == &Token::Colon {
            self.advance();
            self.skip_newlines();
            self.expect(Token::Indent)?;
            while self.peek() != &Token::Dedent && self.peek() != &Token::EOF {
                if matches!(self.peek(), Token::Newline | Token::BlankLine) {
                    self.advance();
                    continue;
                }
                if self.peek() == &Token::Else || self.is_ident_word("otherwise") {
                    self.advance();
                    let body = self.parse_clause_body(false, false)?;
                    arms.push(("_".to_string(), Vec::new(), body));
                    continue;
                }
                if self.peek() == &Token::If || self.is_ident_word("when") {
                    self.advance();
                } else {
                    self.expect(Token::If)?;
                }
                let variant_name = self.parse_match_pattern()?;
                let mut bindings = Vec::new();
                if self.peek() == &Token::With {
                    self.advance();
                    let (first_bind, _) = self.expect_identifier()?;
                    bindings.push(first_bind);
                    while self.peek() == &Token::And {
                        self.advance();
                        let (next_bind, _) = self.expect_identifier()?;
                        bindings.push(next_bind);
                    }
                }
                let guard = self.parse_optional_match_guard()?;
                let mut body = self.parse_clause_body(false, false)?;
                if let Some(g) = guard {
                    let g_span = g.span;
                    body.insert(0, Stmt::with_span(StmtNode::MatchGuard(g), g_span));
                }
                arms.push((variant_name, bindings, body));
            }
            if self.peek() == &Token::Dedent {
                self.advance();
            }
        } else if self.peek() == &Token::Period {
            // Flat prose match: `Check payment. When Cash, ... When Card with d, ... Otherwise, ... Done.`
            self.advance(); // consume '.'
            loop {
                while matches!(self.peek(), Token::Newline | Token::BlankLine | Token::Period) {
                    self.advance();
                }
                if matches!(self.peek(), Token::EOF | Token::Dedent) {
                    break;
                }
                if self.is_prose_closer() {
                    self.consume_prose_closer();
                    break;
                }
                if self.peek() == &Token::Else || self.is_ident_word("otherwise") {
                    self.advance();
                    let body = self.parse_clause_body(false, false)?;
                    arms.push(("_".to_string(), Vec::new(), body));
                    continue;
                }
                if self.peek() == &Token::If || self.is_ident_word("when") {
                    self.advance();
                    let variant_name = self.parse_match_pattern()?;
                    let mut bindings = Vec::new();
                    if self.peek() == &Token::With {
                        self.advance();
                        let (first_bind, _) = self.expect_identifier()?;
                        bindings.push(first_bind);
                        while self.peek() == &Token::And {
                            self.advance();
                            let (next_bind, _) = self.expect_identifier()?;
                            bindings.push(next_bind);
                        }
                    }
                    let guard = self.parse_optional_match_guard()?;
                    let mut body = self.parse_clause_body(false, false)?;
                    if let Some(g) = guard {
                        let g_span = g.span;
                        body.insert(0, Stmt::with_span(StmtNode::MatchGuard(g), g_span));
                    }
                    arms.push((variant_name, bindings, body));
                } else {
                    break;
                }
            }
        } else {
            return Err(ParseError {
                message: format!("Expected ':' or '.' after check expression, found {:?}", self.peek()),
                span: self.peek_span(),
            });
        }

        Ok(Stmt::new(StmtNode::Match(match_expr, arms)))
    }

    fn parse_statement_into(&mut self, out: &mut Vec<Stmt>, inline_mode: bool) -> Result<(), ParseError> {
        let (tok, span) = self.advance();
        match tok {
            Token::Set => {
                let target = self.parse_lvalue()?;
                let mut type_ann = None;
                if matches!(target, LValue::Var(_)) {
                    if self.peek() == &Token::As {
                        self.advance();
                        type_ann = Some(self.parse_type_annotation()?);
                    } else if self.peek() == &Token::LeftParen {
                        self.advance();
                        type_ann = Some(self.parse_type_annotation()?);
                        self.expect(Token::RightParen)?;
                    }
                }
                self.expect(Token::To)?;
                let expr = self.parse_expr(Precedence::Lowest)?;
                // Optional trailing `as Type`
                if type_ann.is_none() && matches!(target, LValue::Var(_)) && self.peek() == &Token::As {
                    self.advance();
                    type_ann = Some(self.parse_type_annotation()?);
                }
                self.consume_stmt_end(inline_mode);
                out.push(Self::lvalue_assign(target, expr, type_ann));
                Ok(())
            }
            Token::If => {
                let prev_in_condition = self.in_condition;
                self.in_condition = true;
                let cond = self.parse_expr(Precedence::Lowest)?;
                self.in_condition = prev_in_condition;
                let stmt = self.parse_if_tail(cond, inline_mode)?;
                out.push(stmt);
                Ok(())
            }
            Token::Repeat => {
                if self.peek() == &Token::While {
                    self.advance();
                    let prev_in_condition = self.in_condition;
                    self.in_condition = true;
                    let cond = self.parse_expr(Precedence::Lowest)?;
                    self.in_condition = prev_in_condition;
                    let body = self.parse_clause_body(false, false)?;
                    out.push(Stmt::new(StmtNode::RepeatWhile(cond, body)));
                    Ok(())
                } else {
                    // `Repeat <N> times, ...` / `Repeat <N> times.` / `Repeat <N> times:`
                    let count_expr = self.parse_expr(Precedence::Lowest)?;
                    if self.is_ident_word("times") || self.peek() == &Token::Multiply {
                        self.advance();
                    }
                    let body = self.parse_clause_body(false, false)?;
                    self.parse_repeat_count_loop(count_expr, body, out, span);
                    Ok(())
                }
            }
            Token::While => {
                let prev_in_condition = self.in_condition;
                self.in_condition = true;
                let cond = self.parse_expr(Precedence::Lowest)?;
                self.in_condition = prev_in_condition;
                let body = self.parse_clause_body(false, false)?;
                out.push(Stmt::new(StmtNode::RepeatWhile(cond, body)));
                Ok(())
            }
            Token::Return => {
                let expr = self.parse_expr(Precedence::Lowest)?;
                self.consume_stmt_end(inline_mode);
                out.push(Stmt::new(StmtNode::Return(expr)));
                Ok(())
            }
            Token::Display => {
                let expr = self.parse_expr(Precedence::Lowest)?;
                self.consume_stmt_end(inline_mode);
                out.push(Stmt::new(StmtNode::Display(expr)));
                Ok(())
            }
            Token::Spawn => {
                let (func_name, _) = self.expect_identifier()?;
                let args = if self.peek() == &Token::LeftParen {
                    self.advance();
                    let mut a = Vec::new();
                    if self.peek() != &Token::RightParen {
                        a.push(self.parse_expr(Precedence::Lowest)?);
                        while self.peek() == &Token::And || self.peek() == &Token::Comma {
                            self.advance();
                            a.push(self.parse_expr(Precedence::Lowest)?);
                        }
                    }
                    self.expect(Token::RightParen)?;
                    a
                } else {
                    self.parse_prose_arg_list()?
                };
                self.consume_stmt_end(inline_mode);
                out.push(Stmt::new(StmtNode::Spawn(func_name, args)));
                Ok(())
            }
            Token::Send => {
                let val = self.parse_expr(Precedence::Lowest)?;
                self.expect(Token::To)?;
                let chan = self.parse_expr(Precedence::Lowest)?;
                self.consume_stmt_end(inline_mode);
                out.push(Stmt::new(StmtNode::Send(chan, Box::new(val))));
                Ok(())
            }
            Token::Check => {
                let stmt = self.parse_check_stmt()?;
                out.push(stmt);
                Ok(())
            }
            Token::For => {
                // "for each <var> in <expr>..." or "for each <var> from <start> to <end>..."
                self.expect(Token::Each)?;
                let (loop_var, _) = self.expect_identifier()?;
                if self.peek() == &Token::From {
                    self.advance();
                    let start_expr = self.parse_expr(Precedence::Lowest)?;
                    self.expect(Token::To)?;
                    let end_expr = self.parse_expr(Precedence::Lowest)?;
                    let body = self.parse_clause_body(false, false)?;
                    self.parse_for_range_loop(loop_var, start_expr, end_expr, body, out, span);
                    Ok(())
                } else {
                    self.expect(Token::In)?;
                    let iterable = self.parse_expr(Precedence::Lowest)?;
                    let body = self.parse_clause_body(false, false)?;
                    out.push(Stmt::new(StmtNode::ForEach(loop_var, iterable, body)));
                    Ok(())
                }
            }
            Token::Break => {
                self.consume_stmt_end(inline_mode);
                out.push(Stmt::new(StmtNode::Break));
                Ok(())
            }
            Token::Continue => {
                self.consume_stmt_end(inline_mode);
                out.push(Stmt::new(StmtNode::Continue));
                Ok(())
            }
            Token::Identifier(name) => {
                let lower = name.to_ascii_lowercase();
                let is_call_like = self.peek() == &Token::LeftParen
                    || self.peek() == &Token::Dot
                    || self.peek() == &Token::Possessive;

                if !is_call_like {
                    match lower.as_str() {
                        "say" | "show" | "print" => {
                            let expr = self.parse_expr(Precedence::Lowest)?;
                            self.consume_stmt_end(inline_mode);
                            out.push(Stmt::new(StmtNode::Display(expr)));
                            return Ok(());
                        }
                        "let" => {
                            let target = self.parse_lvalue()?;
                            let mut type_ann = None;
                            if matches!(target, LValue::Var(_)) {
                                if self.peek() == &Token::As {
                                    self.advance();
                                    type_ann = Some(self.parse_type_annotation()?);
                                } else if self.peek() == &Token::LeftParen {
                                    self.advance();
                                    type_ann = Some(self.parse_type_annotation()?);
                                    self.expect(Token::RightParen)?;
                                }
                            }
                            self.expect(Token::To)?;
                            let expr = self.parse_expr(Precedence::Lowest)?;
                            self.consume_stmt_end(inline_mode);
                            out.push(Self::lvalue_assign(target, expr, type_ann));
                            return Ok(());
                        }
                        "remember" => {
                            let target = self.parse_lvalue()?;
                            if matches!(self.peek(), Token::As | Token::Is | Token::To) {
                                self.advance();
                            } else {
                                return Err(ParseError {
                                    message: format!("Expected 'as', 'is', or 'to' in Remember statement, found {:?}", self.peek()),
                                    span: self.peek_span(),
                                });
                            }
                            let expr = self.parse_expr(Precedence::Lowest)?;
                            self.consume_stmt_end(inline_mode);
                            out.push(Self::lvalue_assign(target, expr, None));
                            return Ok(());
                        }
                        "change" => {
                            let target = self.parse_lvalue()?;
                            self.expect(Token::To)?;
                            let expr = self.parse_expr(Precedence::Lowest)?;
                            self.consume_stmt_end(inline_mode);
                            out.push(Self::lvalue_assign(target, expr, None));
                            return Ok(());
                        }
                        "put" => {
                            let expr = self.parse_expr(Precedence::Lowest)?;
                            if self.is_ident_word("into") || self.peek() == &Token::In || self.peek() == &Token::To {
                                self.advance();
                            } else {
                                return Err(ParseError {
                                    message: "Expected 'into' after value in Put statement".to_string(),
                                    span: self.peek_span(),
                                });
                            }
                            // `Put x into the list items.` -> append_list
                            if (self.is_ident_word("the") && self.is_ident_word_at(1, "list"))
                                || self.is_ident_word("list")
                            {
                                if self.is_ident_word("the") { self.advance(); }
                                self.advance(); // consume "list"
                                let list_expr = self.parse_expr(Precedence::Lowest)?;
                                self.consume_stmt_end(inline_mode);
                                out.push(Stmt::new(StmtNode::ExprStmt(Expr::with_span(
                                    ExprNode::Call("append_list".to_string(), vec![list_expr, expr]),
                                    span,
                                ))));
                                return Ok(());
                            }
                            let target = self.parse_lvalue()?;
                            self.consume_stmt_end(inline_mode);
                            out.push(Self::lvalue_assign(target, expr, None));
                            return Ok(());
                        }
                        "add" => {
                            let val = self.parse_expr(Precedence::Lowest)?;
                            self.expect(Token::To)?;
                            // `Add item to the list basket.` -> append_list(basket, item)
                            if (self.is_ident_word("the") && self.is_ident_word_at(1, "list"))
                                || self.is_ident_word("list")
                            {
                                if self.is_ident_word("the") { self.advance(); }
                                self.advance(); // consume "list"
                                let list_expr = self.parse_expr(Precedence::Lowest)?;
                                self.consume_stmt_end(inline_mode);
                                out.push(Stmt::new(StmtNode::ExprStmt(Expr::with_span(
                                    ExprNode::Call("append_list".to_string(), vec![list_expr, val]),
                                    span,
                                ))));
                                return Ok(());
                            }
                            let target = self.parse_lvalue()?;
                            let cur = Self::lvalue_to_expr(&target, span);
                            let rhs = Expr::with_span(ExprNode::Binary(Box::new(cur), Op::Add, Box::new(val)), span);
                            self.consume_stmt_end(inline_mode);
                            out.push(Self::lvalue_assign(target, rhs, None));
                            return Ok(());
                        }
                        "increase" => {
                            let target = self.parse_lvalue()?;
                            if self.is_ident_word("by") {
                                self.advance();
                            } else {
                                return Err(ParseError {
                                    message: "Expected 'by' in Increase statement".to_string(),
                                    span: self.peek_span(),
                                });
                            }
                            let val = self.parse_expr(Precedence::Lowest)?;
                            let cur = Self::lvalue_to_expr(&target, span);
                            let rhs = Expr::with_span(ExprNode::Binary(Box::new(cur), Op::Add, Box::new(val)), span);
                            self.consume_stmt_end(inline_mode);
                            out.push(Self::lvalue_assign(target, rhs, None));
                            return Ok(());
                        }
                        "subtract" => {
                            let val = self.parse_expr(Precedence::Lowest)?;
                            self.expect(Token::From)?;
                            let target = self.parse_lvalue()?;
                            let cur = Self::lvalue_to_expr(&target, span);
                            let rhs = Expr::with_span(ExprNode::Binary(Box::new(cur), Op::Sub, Box::new(val)), span);
                            self.consume_stmt_end(inline_mode);
                            out.push(Self::lvalue_assign(target, rhs, None));
                            return Ok(());
                        }
                        "decrease" => {
                            let target = self.parse_lvalue()?;
                            if self.is_ident_word("by") {
                                self.advance();
                            } else {
                                return Err(ParseError {
                                    message: "Expected 'by' in Decrease statement".to_string(),
                                    span: self.peek_span(),
                                });
                            }
                            let val = self.parse_expr(Precedence::Lowest)?;
                            let cur = Self::lvalue_to_expr(&target, span);
                            let rhs = Expr::with_span(ExprNode::Binary(Box::new(cur), Op::Sub, Box::new(val)), span);
                            self.consume_stmt_end(inline_mode);
                            out.push(Self::lvalue_assign(target, rhs, None));
                            return Ok(());
                        }
                        "multiply" => {
                            let target = self.parse_lvalue()?;
                            if self.is_ident_word("by") {
                                self.advance();
                            } else {
                                return Err(ParseError {
                                    message: "Expected 'by' in Multiply statement".to_string(),
                                    span: self.peek_span(),
                                });
                            }
                            let val = self.parse_expr(Precedence::Lowest)?;
                            let cur = Self::lvalue_to_expr(&target, span);
                            let rhs = Expr::with_span(ExprNode::Binary(Box::new(cur), Op::Mul, Box::new(val)), span);
                            self.consume_stmt_end(inline_mode);
                            out.push(Self::lvalue_assign(target, rhs, None));
                            return Ok(());
                        }
                        "divide" => {
                            let target = self.parse_lvalue()?;
                            if self.is_ident_word("by") {
                                self.advance();
                            } else {
                                return Err(ParseError {
                                    message: "Expected 'by' in Divide statement".to_string(),
                                    span: self.peek_span(),
                                });
                            }
                            let val = self.parse_expr(Precedence::Lowest)?;
                            let cur = Self::lvalue_to_expr(&target, span);
                            let rhs = Expr::with_span(ExprNode::Binary(Box::new(cur), Op::Div, Box::new(val)), span);
                            self.consume_stmt_end(inline_mode);
                            out.push(Self::lvalue_assign(target, rhs, None));
                            return Ok(());
                        }
                        "append" | "push" | "insert" => {
                            let val = self.parse_expr(Precedence::Lowest)?;
                            if self.peek() == &Token::To || self.is_ident_word("into") || self.is_ident_word("onto") || self.peek() == &Token::In {
                                self.advance();
                            } else {
                                return Err(ParseError {
                                    message: "Expected 'to' or 'into' in Append/Push/Insert statement".to_string(),
                                    span: self.peek_span(),
                                });
                            }
                            let list_expr = self.parse_expr(Precedence::Lowest)?;
                            self.consume_stmt_end(inline_mode);
                            out.push(Stmt::new(StmtNode::ExprStmt(Expr::with_span(
                                ExprNode::Call("append_list".to_string(), vec![list_expr, val]),
                                span,
                            ))));
                            return Ok(());
                        }
                        "remove" => {
                            // `Remove the last [item|element] from <list>.` or `Remove [item|index] <idx> from <list>.`
                            if self.is_ident_word("the") && self.is_ident_word_at(1, "last") {
                                self.advance();
                                self.advance();
                                if self.is_ident_word("item") || self.is_ident_word("element") {
                                    self.advance();
                                }
                                self.expect(Token::From)?;
                                let list_expr = self.parse_expr(Precedence::Lowest)?;
                                self.consume_stmt_end(inline_mode);
                                out.push(Stmt::new(StmtNode::ExprStmt(Expr::with_span(
                                    ExprNode::Call("pop_list".to_string(), vec![list_expr]),
                                    span,
                                ))));
                                return Ok(());
                            }
                            if self.is_ident_word("the") {
                                self.advance();
                            }
                            if self.is_ident_word("item") || self.is_ident_word("element") || self.is_ident_word("index") {
                                self.advance();
                            }
                            let idx_expr = self.parse_expr(Precedence::Lowest)?;
                            if self.peek() == &Token::From || self.peek() == &Token::In {
                                self.advance();
                            } else {
                                self.expect(Token::From)?;
                            }
                            let list_expr = self.parse_expr(Precedence::Lowest)?;
                            self.consume_stmt_end(inline_mode);
                            out.push(Stmt::new(StmtNode::ExprStmt(Expr::with_span(
                                ExprNode::Call("remove_list".to_string(), vec![list_expr, idx_expr]),
                                span,
                            ))));
                            return Ok(());
                        }
                        "write" | "save" => {
                            let content = self.parse_expr(Precedence::Lowest)?;
                            if self.peek() == &Token::To {
                                self.advance();
                                if self.is_ident_word("the") { self.advance(); }
                                if self.is_ident_word("file") { self.advance(); }
                                let path = self.parse_expr(Precedence::Lowest)?;
                                self.consume_stmt_end(inline_mode);
                                out.push(Stmt::new(StmtNode::ExprStmt(Expr::with_span(
                                    ExprNode::Call("write_file_content".to_string(), vec![path, content]),
                                    span,
                                ))));
                                return Ok(());
                            }
                            // `Write "hello".` -> Display
                            self.consume_stmt_end(inline_mode);
                            out.push(Stmt::new(StmtNode::Display(content)));
                            return Ok(());
                        }
                        "call" | "run" => {
                            let (fn_name, _) = self.expect_identifier()?;
                            let args = self.parse_prose_arg_list()?;
                            self.consume_stmt_end(inline_mode);
                            out.push(Stmt::new(StmtNode::ExprStmt(Expr::with_span(
                                ExprNode::Call(fn_name, args),
                                span,
                            ))));
                            return Ok(());
                        }
                        "ask" => {
                            // `Ask <obj> to <method> [with <args>].`
                            let obj = self.parse_expr(Precedence::Call)?;
                            self.expect(Token::To)?;
                            let (method_name, _) = self.expect_identifier()?;
                            let args = self.parse_prose_arg_list()?;
                            self.consume_stmt_end(inline_mode);
                            out.push(Stmt::new(StmtNode::ExprStmt(Expr::with_span(
                                ExprNode::MethodCall(Box::new(obj), method_name, args),
                                span,
                            ))));
                            return Ok(());
                        }
                        "unless" => {
                            let prev_in_condition = self.in_condition;
                            self.in_condition = true;
                            let cond = self.parse_expr(Precedence::Lowest)?;
                            self.in_condition = prev_in_condition;
                            let neg = Expr::with_span(ExprNode::UnaryNot(Box::new(cond)), span);
                            let stmt = self.parse_if_tail(neg, inline_mode)?;
                            out.push(stmt);
                            return Ok(());
                        }
                        "until" => {
                            let prev_in_condition = self.in_condition;
                            self.in_condition = true;
                            let cond = self.parse_expr(Precedence::Lowest)?;
                            self.in_condition = prev_in_condition;
                            let neg = Expr::with_span(ExprNode::UnaryNot(Box::new(cond)), span);
                            let body = self.parse_clause_body(false, false)?;
                            out.push(Stmt::new(StmtNode::RepeatWhile(neg, body)));
                            return Ok(());
                        }
                        "when" => {
                            // `When <expr> is <Pat> [with <b1>], <body...>.`
                            let match_expr = self.parse_expr(Precedence::Comparison)?;
                            self.expect(Token::Is)?;
                            let pat = self.parse_match_pattern()?;
                            let mut bindings = Vec::new();
                            if self.peek() == &Token::With {
                                self.advance();
                                let (b1, _) = self.expect_identifier()?;
                                bindings.push(b1);
                                while self.peek() == &Token::And {
                                    self.advance();
                                    let (bn, _) = self.expect_identifier()?;
                                    bindings.push(bn);
                                }
                            }
                            let guard = self.parse_optional_match_guard()?;
                            let mut body = self.parse_clause_body(false, false)?;
                            if let Some(g) = guard {
                                let g_span = g.span;
                                body.insert(0, Stmt::with_span(StmtNode::MatchGuard(g), g_span));
                            }
                            out.push(Stmt::new(StmtNode::Match(match_expr, vec![(pat, bindings, body)])));
                            return Ok(());
                        }
                        "give" if self.is_ident_word("back") => {
                            self.advance(); // consume "back"
                            let expr = self.parse_expr(Precedence::Lowest)?;
                            self.consume_stmt_end(inline_mode);
                            out.push(Stmt::new(StmtNode::Return(expr)));
                            return Ok(());
                        }
                        "stop" => {
                            self.consume_stmt_end(inline_mode);
                            out.push(Stmt::new(StmtNode::Break));
                            return Ok(());
                        }
                        "skip" => {
                            self.consume_stmt_end(inline_mode);
                            out.push(Stmt::new(StmtNode::Continue));
                            return Ok(());
                        }
                        "requires" | "require" => {
                            if self.is_ident_word("that") {
                                self.advance();
                            }
                            let prev_in_cond = self.in_condition;
                            let prev_in_contract = self.in_contract;
                            self.in_condition = true;
                            self.in_contract = true;
                            let cond_res = self.parse_expr(Precedence::Lowest);
                            self.in_condition = prev_in_cond;
                            self.in_contract = prev_in_contract;
                            let cond = cond_res?;
                            self.consume_stmt_end(inline_mode);
                            out.push(Stmt::with_span(StmtNode::Requires(cond), span));
                            return Ok(());
                        }
                        "ensures" | "ensure" | "guarantees" | "guarantee" => {
                            if self.is_ident_word("that") {
                                self.advance();
                            }
                            let prev_in_cond = self.in_condition;
                            let prev_in_contract = self.in_contract;
                            self.in_condition = true;
                            self.in_contract = true;
                            let cond_res = self.parse_expr(Precedence::Lowest);
                            self.in_condition = prev_in_cond;
                            self.in_contract = prev_in_contract;
                            let cond = cond_res?;
                            self.consume_stmt_end(inline_mode);
                            out.push(Stmt::with_span(StmtNode::Ensures(cond), span));
                            return Ok(());
                        }
                        "invariant" | "maintaining" | "maintains" => {
                            if self.is_ident_word("that") {
                                self.advance();
                            }
                            let prev_in_cond = self.in_condition;
                            let prev_in_contract = self.in_contract;
                            self.in_condition = true;
                            self.in_contract = true;
                            let cond_res = self.parse_expr(Precedence::Lowest);
                            self.in_condition = prev_in_cond;
                            self.in_contract = prev_in_contract;
                            let cond = cond_res?;
                            self.consume_stmt_end(inline_mode);
                            out.push(Stmt::with_span(StmtNode::Invariant(cond), span));
                            return Ok(());
                        }
                        "decreases" | "decreasing" => {
                            let prev_in_contract = self.in_contract;
                            self.in_contract = true;
                            let expr_res = self.parse_expr(Precedence::Lowest);
                            self.in_contract = prev_in_contract;
                            let expr = expr_res?;
                            self.consume_stmt_end(inline_mode);
                            out.push(Stmt::with_span(StmtNode::Decreases(expr), span));
                            return Ok(());
                        }
                        "assert" | "prove" => {
                            if self.is_ident_word("that") {
                                self.advance();
                            }
                            let prev_in_cond = self.in_condition;
                            let prev_in_contract = self.in_contract;
                            self.in_condition = true;
                            self.in_contract = true;
                            let cond_res = self.parse_expr(Precedence::Lowest);
                            self.in_condition = prev_in_cond;
                            self.in_contract = prev_in_contract;
                            let cond = cond_res?;
                            self.consume_stmt_end(inline_mode);
                            out.push(Stmt::with_span(StmtNode::Assert(cond), span));
                            return Ok(());
                        }
                        "ghost" if self.peek() == &Token::Set || self.is_ident_word("let") || self.is_ident_word("keep") => {
                            let is_let = self.is_ident_word("let");
                            self.advance(); // consume set/let/keep
                            let (vname, _) = self.expect_identifier()?;
                            let mut type_ann = None;
                            if self.peek() == &Token::As {
                                self.advance();
                                type_ann = Some(self.parse_type_annotation()?);
                            } else if self.peek() == &Token::LeftParen {
                                self.advance();
                                type_ann = Some(self.parse_type_annotation()?);
                                self.expect(Token::RightParen)?;
                            }
                            if self.peek() == &Token::To || (is_let && self.peek() == &Token::Is) {
                                self.advance();
                            } else {
                                self.expect(Token::To)?;
                            }
                            let prev_in_contract = self.in_contract;
                            self.in_contract = true;
                            let expr_res = self.parse_expr(Precedence::Lowest);
                            self.in_contract = prev_in_contract;
                            let expr = expr_res?;
                            self.consume_stmt_end(inline_mode);
                            out.push(Stmt::with_span(StmtNode::GhostSet(vname, expr, type_ann), span));
                            return Ok(());
                        }
                        "by" if matches!(self.peek(), Token::Identifier(_)) => {
                            let (lemma_name, _) = self.expect_identifier()?;
                            let mut args = Vec::new();
                            if self.peek() == &Token::LeftParen {
                                self.advance();
                                self.call_depth += 1;
                                if self.peek() != &Token::RightParen {
                                    args.push(self.parse_expr(Precedence::Lowest)?);
                                    while matches!(self.peek(), Token::And | Token::Comma) {
                                        self.advance();
                                        if self.peek() == &Token::And {
                                            self.advance();
                                        }
                                        if self.peek() == &Token::RightParen {
                                            break;
                                        }
                                        args.push(self.parse_expr(Precedence::Lowest)?);
                                    }
                                }
                                self.call_depth -= 1;
                                self.expect(Token::RightParen)?;
                            } else {
                                args = self.parse_prose_arg_list()?;
                            }
                            self.consume_stmt_end(inline_mode);
                            out.push(Stmt::with_span(StmtNode::UseLemma(lemma_name, args), span));
                            return Ok(());
                        }
                        "without" if self.is_ident_word("gc") => {
                            self.advance();
                            self.cur_fn_nogc = true;
                            self.consume_stmt_end(inline_mode);
                            return Ok(());
                        }
                        "no" if self.is_ident_word("gc") => {
                            self.advance();
                            self.cur_fn_nogc = true;
                            self.consume_stmt_end(inline_mode);
                            return Ok(());
                        }
                        "always" if self.is_ident_word("finishes") || self.is_ident_word("terminates") => {
                            self.advance();
                            self.cur_fn_total = true;
                            self.consume_stmt_end(inline_mode);
                            return Ok(());
                        }
                        "never" if self.is_ident_word("crashes") || self.is_ident_word("panics") => {
                            self.advance();
                            self.cur_fn_total = true;
                            self.consume_stmt_end(inline_mode);
                            return Ok(());
                        }
                        "it" if self.is_ident_word("requires")
                            || self.is_ident_word("ensures")
                            || self.is_ident_word("guarantees")
                            || self.is_ident_word("maintains")
                            || self.is_ident_word("decreases")
                            || (self.is_ident_word("always") && (self.is_ident_word_at(1, "finishes") || self.is_ident_word_at(1, "terminates")))
                            || (self.is_ident_word("never") && (self.is_ident_word_at(1, "crashes") || self.is_ident_word_at(1, "panics"))) =>
                        {
                            // Fluid prose lead-in: `It requires ...`, `It guarantees ...`, `It always finishes.`
                            return self.parse_statement_into(out, inline_mode);
                        }
                        "loop" => {
                            if self.peek() == &Token::While {
                                self.advance();
                                let prev_in_condition = self.in_condition;
                                self.in_condition = true;
                                let cond = self.parse_expr(Precedence::Lowest)?;
                                self.in_condition = prev_in_condition;
                                let body = self.parse_clause_body(false, false)?;
                                out.push(Stmt::new(StmtNode::RepeatWhile(cond, body)));
                            } else {
                                let count_expr = self.parse_expr(Precedence::Lowest)?;
                                if self.is_ident_word("times") || self.peek() == &Token::Multiply {
                                    self.advance();
                                }
                                let body = self.parse_clause_body(false, false)?;
                                self.parse_repeat_count_loop(count_expr, body, out, span);
                            }
                            return Ok(());
                        }
                        _ => {}
                    }
                }

                // Fallback expression statement (e.g., obj.method(args) or fn(args))
                self.pos -= 1;
                let expr = self.parse_expr(Precedence::Lowest)?;
                self.consume_stmt_end(inline_mode);
                out.push(Stmt::new(StmtNode::ExprStmt(expr)));
                Ok(())
            }
            Token::Given if self.is_ident_word("that") => {
                self.advance(); // consume "that"
                let prev_in_cond = self.in_condition;
                let prev_in_contract = self.in_contract;
                self.in_condition = true;
                self.in_contract = true;
                let cond_res = self.parse_expr(Precedence::Lowest);
                self.in_condition = prev_in_cond;
                self.in_contract = prev_in_contract;
                let cond = cond_res?;
                self.consume_stmt_end(inline_mode);
                out.push(Stmt::with_span(StmtNode::Requires(cond), span));
                Ok(())
            }
            Token::Choice | Token::Field | Token::Variant | Token::Structure
            | Token::Trait | Token::Range
                if matches!(self.peek(), Token::Dot | Token::Possessive | Token::LeftParen) =>
            {
                self.pos -= 1;
                let expr = self.parse_expr(Precedence::Lowest)?;
                self.consume_stmt_end(inline_mode);
                out.push(Stmt::new(StmtNode::ExprStmt(expr)));
                Ok(())
            }
            Token::Receive => Err(ParseError {
                message: "'receive' is an expression, not a statement. \
                          Use: set <name> to receive from <channel>".to_string(),
                span,
            }),
            other => Err(ParseError {
                message: format!(
                    "I didn't expect {} at the start of a sentence.",
                    Self::describe_token(&other)
                ),
                span,
            }),
        }
    }

    fn looks_like_inline_field_at(&self, offset: usize) -> bool {
        let name_tok = self.peek_at(offset);
        let is_name = match name_tok {
            Token::Identifier(w) => {
                let lw = w.to_ascii_lowercase();
                if matches!(
                    lw.as_str(),
                    "then" | "and" | "or" | "say" | "show" | "print" | "let"
                    | "remember" | "change" | "put" | "add" | "increase" | "subtract"
                    | "decrease" | "multiply" | "divide" | "append" | "push" | "insert"
                    | "remove" | "write" | "save" | "call" | "run" | "ask" | "unless"
                    | "until" | "when" | "give" | "stop" | "skip" | "loop" | "otherwise"
                    | "done" | "end"
                ) {
                    false
                } else if (lw == "a" || lw == "an")
                    && (self.is_ident_word_at(offset + 1, "new")
                        || self.is_ident_word_at(offset + 1, "empty")
                        || self.is_ident_word_at(offset + 1, "list"))
                {
                    false
                } else {
                    true
                }
            }
            Token::Choice | Token::Field | Token::Variant | Token::Range
            | Token::Trait | Token::Structure | Token::Check => true,
            _ => false,
        };
        if !is_name {
            return false;
        }
        match self.peek_at(offset + 1) {
            Token::Is | Token::As | Token::To
            | Token::Integer(_) | Token::Float(_) | Token::StringLiteral(_)
            | Token::InterpStringParts(_) | Token::True | Token::False
            | Token::LeftBracket | Token::LeftBrace | Token::LeftParen | Token::Minus | Token::Not
            | Token::Create | Token::Channel | Token::Receive | Token::Borrow => true,
            Token::Identifier(v) => !matches!(
                v.to_ascii_lowercase().as_str(),
                "and" | "or" | "then" | "contains" | "joined" | "times"
            ),
            _ => false,
        }
    }

    fn parse_inline_struct_create(&mut self, struct_name: String, span: Span) -> Result<Expr, ParseError> {
        // Allow optional generic args: `a new Box<Int> with value is 42`
        if self.peek() == &Token::LessThan {
            self.advance();
            let _first = self.parse_type_annotation()?;
            while self.peek() == &Token::Comma || self.peek() == &Token::And {
                self.advance();
                let _next = self.parse_type_annotation()?;
            }
            self.expect(Token::GreaterThan)?;
        }
        let mut field_inits = Vec::new();
        if self.peek() == &Token::With {
            self.advance(); // consume "with"
            let prev_in_cond = self.in_condition;
            self.in_condition = false;
            loop {
                let (field_name, _) = self.expect_identifier()?;
                if matches!(self.peek(), Token::Is | Token::As | Token::To) {
                    self.advance();
                }
                let value = self.parse_expr(Precedence::Lowest)?;
                field_inits.push((field_name, value));

                if self.peek() == &Token::Comma {
                    if self.peek_at(1) == &Token::And && self.looks_like_inline_field_at(2) {
                        self.advance(); // ','
                        self.advance(); // 'and'
                        continue;
                    } else if self.looks_like_inline_field_at(1) {
                        self.advance(); // ','
                        continue;
                    }
                    break;
                } else if self.peek() == &Token::And && self.looks_like_inline_field_at(1) {
                    self.advance(); // 'and'
                    continue;
                } else {
                    break;
                }
            }
            self.in_condition = prev_in_cond;
        }
        Ok(Expr::with_span(ExprNode::StructCreate(struct_name, field_inits), span))
    }

    fn try_parse_is_predicate(&mut self, left: Expr, negated: bool, span: Span) -> Result<Option<Expr>, ParseError> {
        let word = match self.peek() {
            Token::Identifier(w) => w.to_ascii_lowercase(),
            _ => return Ok(None),
        };
        let next_is_op = matches!(
            self.peek_at(1),
            Token::LeftParen | Token::Dot | Token::Possessive
            | Token::Plus | Token::Minus | Token::Multiply | Token::Divide | Token::Modulo
        );
        if next_is_op {
            return Ok(None);
        }
        match word.as_str() {
            "empty" => {
                self.advance();
                let len_call = Expr::with_span(ExprNode::Call("ep_len".to_string(), vec![left]), span);
                let zero = Expr::with_span(ExprNode::Integer(0), span);
                let op = if negated { CompOp::NotEquals } else { CompOp::Equals };
                Ok(Some(Expr::with_span(ExprNode::Comparison(Box::new(len_call), op, Box::new(zero)), span)))
            }
            "even" => {
                self.advance();
                let two = Expr::with_span(ExprNode::Integer(2), span);
                let rem = Expr::with_span(ExprNode::Binary(Box::new(left), Op::Mod, Box::new(two)), span);
                let zero = Expr::with_span(ExprNode::Integer(0), span);
                let op = if negated { CompOp::NotEquals } else { CompOp::Equals };
                Ok(Some(Expr::with_span(ExprNode::Comparison(Box::new(rem), op, Box::new(zero)), span)))
            }
            "odd" => {
                self.advance();
                let two = Expr::with_span(ExprNode::Integer(2), span);
                let rem = Expr::with_span(ExprNode::Binary(Box::new(left), Op::Mod, Box::new(two)), span);
                let zero = Expr::with_span(ExprNode::Integer(0), span);
                let op = if negated { CompOp::Equals } else { CompOp::NotEquals };
                Ok(Some(Expr::with_span(ExprNode::Comparison(Box::new(rem), op, Box::new(zero)), span)))
            }
            "positive" => {
                self.advance();
                let zero = Expr::with_span(ExprNode::Integer(0), span);
                let op = if negated { CompOp::LessEqual } else { CompOp::GreaterThan };
                Ok(Some(Expr::with_span(ExprNode::Comparison(Box::new(left), op, Box::new(zero)), span)))
            }
            "negative" => {
                self.advance();
                let zero = Expr::with_span(ExprNode::Integer(0), span);
                let op = if negated { CompOp::GreaterEqual } else { CompOp::LessThan };
                Ok(Some(Expr::with_span(ExprNode::Comparison(Box::new(left), op, Box::new(zero)), span)))
            }
            "zero" => {
                self.advance();
                let zero = Expr::with_span(ExprNode::Integer(0), span);
                let op = if negated { CompOp::NotEquals } else { CompOp::Equals };
                Ok(Some(Expr::with_span(ExprNode::Comparison(Box::new(left), op, Box::new(zero)), span)))
            }
            "above" | "over" => {
                let next_is_term = matches!(
                    self.peek_at(1),
                    Token::Comma | Token::Period | Token::Colon | Token::Semicolon
                    | Token::Newline | Token::BlankLine | Token::EOF | Token::Dedent
                    | Token::And | Token::LogicalAnd | Token::LogicalOr | Token::RightParen
                );
                if next_is_term {
                    return Ok(None);
                }
                self.advance();
                let right = self.parse_expr(Precedence::Comparison)?;
                let op = if negated { CompOp::LessEqual } else { CompOp::GreaterThan };
                Ok(Some(Expr::with_span(ExprNode::Comparison(Box::new(left), op, Box::new(right)), span)))
            }
            "below" | "under" => {
                let next_is_term = matches!(
                    self.peek_at(1),
                    Token::Comma | Token::Period | Token::Colon | Token::Semicolon
                    | Token::Newline | Token::BlankLine | Token::EOF | Token::Dedent
                    | Token::And | Token::LogicalAnd | Token::LogicalOr | Token::RightParen
                );
                if next_is_term {
                    return Ok(None);
                }
                self.advance();
                let right = self.parse_expr(Precedence::Comparison)?;
                let op = if negated { CompOp::GreaterEqual } else { CompOp::LessThan };
                Ok(Some(Expr::with_span(ExprNode::Comparison(Box::new(left), op, Box::new(right)), span)))
            }
            _ => Ok(None),
        }
    }

    fn parse_prefix(&mut self) -> Result<Expr, ParseError> {
        let (prefix_tok, span) = self.advance();
        match prefix_tok {
            Token::Integer(val) => Ok(Expr::with_span(ExprNode::Integer(val), span)),
            Token::Float(val) => Ok(Expr::with_span(ExprNode::FloatLiteral(val), span)),
            Token::True => Ok(Expr::with_span(ExprNode::BoolLiteral(true), span)),
            Token::False => Ok(Expr::with_span(ExprNode::BoolLiteral(false), span)),
            Token::StringLiteral(s) => Ok(Expr::with_span(ExprNode::StringLiteral(s), span)),
            Token::LeftBracket => {
                // List literal: [expr, expr, ...]
                let mut elements = Vec::new();
                if self.peek() != &Token::RightBracket {
                    elements.push(self.parse_expr(Precedence::Lowest)?);
                    while self.peek() == &Token::Comma {
                        self.advance(); // consume ','
                        if self.peek() == &Token::RightBracket {
                            break; // Allow trailing comma
                        }
                        elements.push(self.parse_expr(Precedence::Lowest)?);
                    }
                }
                self.expect(Token::RightBracket)?;
                Ok(Expr::with_span(ExprNode::ListLiteral(elements), span))
            }
            Token::LeftBrace => {
                // Map literal: {"a": 1, "b": 2} or {}
                let mut entries = Vec::new();
                while matches!(self.peek(), Token::Newline | Token::BlankLine | Token::Indent | Token::Dedent) {
                    self.advance();
                }
                if self.peek() != &Token::RightBrace {
                    loop {
                        while matches!(self.peek(), Token::Newline | Token::BlankLine | Token::Indent | Token::Dedent) {
                            self.advance();
                        }
                        if self.peek() == &Token::RightBrace {
                            break;
                        }
                        let key = self.parse_expr(Precedence::Lowest)?;
                        if self.peek() == &Token::Colon || self.peek() == &Token::Is {
                            self.advance();
                        } else {
                            self.expect(Token::Colon)?;
                        }
                        let val = self.parse_expr(Precedence::Lowest)?;
                        entries.push((key, val));
                        while matches!(self.peek(), Token::Newline | Token::BlankLine | Token::Indent | Token::Dedent) {
                            self.advance();
                        }
                        if self.peek() == &Token::Comma {
                            self.advance();
                        } else {
                            break;
                        }
                    }
                }
                while matches!(self.peek(), Token::Newline | Token::BlankLine | Token::Indent | Token::Dedent) {
                    self.advance();
                }
                self.expect(Token::RightBrace)?;
                Ok(Expr::with_span(ExprNode::MapLiteral(entries), span))
            }
            Token::InterpStringParts(parts) => {
                // Desugar "hello {name}!" into concat(concat("hello " and name) and "!")
                let mut exprs: Vec<Expr> = Vec::new();
                for (literal, expr_src) in &parts {
                    if !literal.is_empty() {
                        exprs.push(Expr::with_span(ExprNode::StringLiteral(literal.clone()), span));
                    }
                    if !expr_src.is_empty() {
                        let mut mini_lexer = crate::lexer::Lexer::new(expr_src);
                        let mini_tokens = mini_lexer.tokenize().map_err(|e| ParseError {
                            message: format!("Error in interpolated expression '{{{}}}': {}", expr_src, e.message),
                            span,
                        })?;
                        let mut mini_parser = Parser::new(mini_tokens);
                        let expr_node = mini_parser.parse_expr(Precedence::Lowest)?;
                        let wrapped = Expr::with_span(
                            ExprNode::Call("ep_auto_to_string".to_string(), vec![expr_node]),
                            span,
                        );
                        exprs.push(wrapped);
                    }
                }
                if exprs.is_empty() {
                    Ok(Expr::with_span(ExprNode::StringLiteral(String::new()), span))
                } else if exprs.len() == 1 {
                    Ok(exprs.pop().unwrap())
                } else {
                    let mut result = exprs.remove(0);
                    for part in exprs {
                        result = Expr::with_span(
                            ExprNode::Call("concat".to_string(), vec![result, part]),
                            span,
                        );
                    }
                    Ok(result)
                }
            }
            Token::Question => {
                // Typed hole: `?` or `???`
                while self.peek() == &Token::Question {
                    self.advance();
                }
                Ok(Expr::with_span(ExprNode::Hole(None), span))
            }
            Token::To if self.peek() == &Token::To && self.is_ident_word_at(1, "decided") => {
                // Plain English typed hole: `to be decided` ("be" lexes as Token::To)
                self.advance(); // "be"
                self.advance(); // "decided"
                Ok(Expr::with_span(ExprNode::Hole(None), span))
            }
            Token::Channel => Ok(Expr::with_span(ExprNode::Channel, span)),
            Token::Receive => {
                self.expect(Token::From)?;
                let chan = self.parse_expr(Precedence::Lowest)?;
                Ok(Expr::with_span(ExprNode::Receive(Box::new(chan)), span))
            }
            Token::Not => {
                let inner = self.parse_expr(Precedence::Product)?;
                Ok(Expr::with_span(ExprNode::UnaryNot(Box::new(inner)), span))
            }
            Token::Minus => {
                let inner = self.parse_expr(Precedence::Product)?;
                Ok(Expr::with_span(ExprNode::UnaryNeg(Box::new(inner)), span))
            }
            Token::Await => {
                let inner = self.parse_expr(Precedence::Lowest)?;
                Ok(Expr::with_span(ExprNode::Await(Box::new(inner)), span))
            }
            Token::Try => {
                let inner = self.parse_expr(Precedence::Lowest)?;
                Ok(Expr::with_span(ExprNode::TryExpr(Box::new(inner)), span))
            }
            Token::Given => {
                // given x and y: (newline indent body dedent) OR given x, give back x * 2.
                let mut params = Vec::new();
                let (first_param, _) = self.expect_identifier()?;
                params.push(first_param);
                while self.peek() == &Token::And
                    || (self.peek() == &Token::Comma && matches!(self.peek_at(1), Token::Identifier(_))
                        && matches!(self.peek_at(2), Token::Comma | Token::And | Token::Colon))
                {
                    self.advance();
                    if self.peek() == &Token::And {
                        self.advance();
                    }
                    let (next_param, _) = self.expect_identifier()?;
                    params.push(next_param);
                }
                let body = if self.peek() == &Token::Comma {
                    self.advance(); // consume ','
                    self.parse_inline_prose_body()?
                } else {
                    self.expect(Token::Colon)?;
                    if self.peek() == &Token::Return {
                        self.advance(); // consume "return"
                        let ret = self.parse_expr(Precedence::Lowest)?;
                        vec![Stmt::new(StmtNode::Return(ret))]
                    } else if self.is_ident_word("give") && self.is_ident_word_at(1, "back") {
                        self.advance();
                        self.advance();
                        let ret = self.parse_expr(Precedence::Lowest)?;
                        vec![Stmt::new(StmtNode::Return(ret))]
                    } else {
                        self.skip_newlines();
                        self.parse_block()?
                    }
                };
                Ok(Expr::with_span(ExprNode::Closure(params, body), span))
            }
            Token::Borrow => {
                let target = self.parse_expr(Precedence::Lowest)?;
                Ok(Expr::with_span(ExprNode::Borrow(Box::new(target)), span))
            }
            Token::Create => {
                // Classic: "create StructName:" / "create StructName of T:"
                // Prose:   "create [a|an] StructName [with f1 v1, f2 v2]"
                if (self.is_ident_word("a") || self.is_ident_word("an"))
                    && matches!(self.peek_at(1), Token::Identifier(_))
                {
                    self.advance(); // consume article
                }
                let (struct_name, _) = self.expect_identifier()?;

                // Parse optional generic type args: `<Int, Str>` or `of Int and Str`
                if self.peek() == &Token::LessThan {
                    self.advance();
                    let _first = self.parse_type_annotation()?;
                    while self.peek() == &Token::Comma || self.peek() == &Token::And {
                        self.advance();
                        let _next = self.parse_type_annotation()?;
                    }
                    self.expect(Token::GreaterThan)?;
                } else if self.peek() == &Token::Of {
                    self.advance(); // consume "of"
                    let _first = self.parse_type_annotation()?;
                    while self.peek() == &Token::And {
                        self.advance();
                        let _next = self.parse_type_annotation()?;
                    }
                }

                if self.peek() == &Token::Colon {
                    self.advance(); // consume ":"
                    self.skip_newlines();

                    // Parse the indented block of field initializers
                    self.expect(Token::Indent)?;
                    let mut field_inits = Vec::new();
                    while self.peek() != &Token::Dedent && self.peek() != &Token::EOF {
                        if matches!(self.peek(), Token::Newline | Token::BlankLine) {
                            self.advance();
                            continue;
                        }

                        // Expect: <field_name> is <expr>
                        let (field_name, _) = self.expect_identifier()?;
                        self.expect(Token::Is)?;
                        let value = self.parse_expr(Precedence::Lowest)?;
                        field_inits.push((field_name, value));

                        if matches!(self.peek(), Token::Newline | Token::BlankLine) {
                            self.advance();
                        }
                    }
                    if self.peek() == &Token::Dedent {
                        self.advance();
                    }

                    Ok(Expr::with_span(ExprNode::StructCreate(struct_name, field_inits), span))
                } else {
                    self.parse_inline_struct_create(struct_name, span)
                }
            }
            Token::Identifier(name) => {
                // Typed hole with optional hint: `todo("msg")` / `todo()`
                if name.eq_ignore_ascii_case("todo") && self.peek() == &Token::LeftParen {
                    self.advance(); // consume '('
                    let hint = if let Token::StringLiteral(s) = self.peek().clone() {
                        self.advance();
                        Some(s)
                    } else {
                        None
                    };
                    self.expect(Token::RightParen)?;
                    return Ok(Expr::with_span(ExprNode::Hole(hint), span));
                }
                // Postcondition entry-state capture: `old(expr)` (inside contracts only)
                if self.in_contract && name.eq_ignore_ascii_case("old") && self.peek() == &Token::LeftParen {
                    self.advance(); // consume '('
                    let inner = self.parse_expr(Precedence::Lowest)?;
                    self.expect(Token::RightParen)?;
                    return Ok(Expr::with_span(ExprNode::Old(Box::new(inner)), span));
                }
                // Contextual fluid-prose prefix phrases (never match when followed by '(')
                if self.peek() != &Token::LeftParen {
                    let lower = name.to_ascii_lowercase();
                    match lower.as_str() {
                        "todo" => return Ok(Expr::with_span(ExprNode::Hole(None), span)),
                        "forall" if matches!(self.peek(), Token::Identifier(_)) => {
                            return self.parse_quantifier_expr(true, span);
                        }
                        "exists" if matches!(self.peek(), Token::Identifier(_)) => {
                            return self.parse_quantifier_expr(false, span);
                        }
                        "there" if self.is_ident_word("exists") => {
                            self.advance(); // consume "exists"
                            return self.parse_quantifier_expr(false, span);
                        }
                        "every" if self.in_contract
                            && (self.is_ident_word("item")
                                || self.is_ident_word("element")
                                || (matches!(self.peek(), Token::Identifier(_))
                                    && matches!(self.peek_at(1), Token::In | Token::From))) =>
                        {
                            if self.is_ident_word("item") || self.is_ident_word("element") {
                                self.advance();
                            }
                            return self.parse_quantifier_expr(true, span);
                        }
                        "some" if self.in_contract
                            && (matches!(self.peek(), Token::Identifier(_))
                                && (self.is_ident_word("item") || self.is_ident_word("element") || self.peek_at(1) == &Token::In || self.peek_at(1) == &Token::From)) =>
                        {
                            if self.is_ident_word("item") || self.is_ident_word("element") {
                                self.advance();
                            }
                            return self.parse_quantifier_expr(false, span);
                        }
                        "old" if self.in_contract => {
                            let inner = self.parse_expr(Precedence::Call)?;
                            return Ok(Expr::with_span(ExprNode::Old(Box::new(inner)), span));
                        }
                        "mut" | "mutable" if self.peek() == &Token::Borrow => {
                            self.advance(); // consume "borrow"
                            let target = self.parse_expr(Precedence::Lowest)?;
                            return Ok(Expr::with_span(ExprNode::MutBorrow(Box::new(target)), span));
                        }
                        "yes" => return Ok(Expr::with_span(ExprNode::BoolLiteral(true), span)),
                        "no" => return Ok(Expr::with_span(ExprNode::BoolLiteral(false), span)),
                        "me" if self.in_method => {
                            return Ok(Expr::with_span(ExprNode::Identifier("self".to_string()), span));
                        }
                        "my" if self.in_method => {
                            let next_is_field = match self.peek() {
                                Token::Identifier(w) => !matches!(
                                    w.to_ascii_lowercase().as_str(),
                                    "or" | "contains" | "joined" | "then" | "times"
                                ),
                                _ => false,
                            };
                            if next_is_field {
                                let (field_name, _) = self.expect_identifier()?;
                                let self_expr = Expr::with_span(ExprNode::Identifier("self".to_string()), span);
                                return Ok(Expr::with_span(
                                    ExprNode::FieldAccess(Box::new(self_expr), field_name),
                                    span,
                                ));
                            }
                        }
                        "a" | "an" => {
                            if self.is_ident_word("new") {
                                self.advance(); // consume "new"
                                if self.is_ident_word("list") {
                                    self.advance();
                                    return Ok(Expr::with_span(ExprNode::Call("create_list".to_string(), vec![]), span));
                                } else if self.is_ident_word("map")
                                    || self.is_ident_word("table")
                                    || self.is_ident_word("dictionary")
                                {
                                    self.advance();
                                    return Ok(Expr::with_span(ExprNode::Call("create_map".to_string(), vec![]), span));
                                } else {
                                    let (struct_name, _) = self.expect_identifier()?;
                                    return self.parse_inline_struct_create(struct_name, span);
                                }
                            } else if self.is_ident_word("empty") {
                                if self.is_ident_word_at(1, "list") {
                                    self.advance();
                                    self.advance();
                                    return Ok(Expr::with_span(ExprNode::Call("create_list".to_string(), vec![]), span));
                                } else if self.is_ident_word_at(1, "map")
                                    || self.is_ident_word_at(1, "table")
                                    || self.is_ident_word_at(1, "dictionary")
                                {
                                    self.advance();
                                    self.advance();
                                    return Ok(Expr::with_span(ExprNode::Call("create_map".to_string(), vec![]), span));
                                }
                            } else if self.is_ident_word("list") && self.peek_at(1) == &Token::Of {
                                self.advance(); // "list"
                                self.advance(); // "of"
                                let prev_in_cond = self.in_condition;
                                self.in_condition = false;
                                let mut elems = Vec::new();
                                elems.push(self.parse_expr(Precedence::Lowest)?);
                                loop {
                                    if self.peek() == &Token::Comma {
                                        if self.is_ident_word_at(1, "then")
                                            || (self.peek_at(1) == &Token::And && self.is_ident_word_at(2, "then"))
                                        {
                                            break;
                                        }
                                        self.advance();
                                        if self.peek() == &Token::And {
                                            self.advance();
                                        }
                                        elems.push(self.parse_expr(Precedence::Lowest)?);
                                    } else if self.peek() == &Token::And && !self.is_ident_word_at(1, "then") {
                                        self.advance();
                                        elems.push(self.parse_expr(Precedence::Lowest)?);
                                    } else {
                                        break;
                                    }
                                }
                                self.in_condition = prev_in_cond;
                                return Ok(Expr::with_span(ExprNode::ListLiteral(elems), span));
                            } else if let Token::Identifier(v) = self.peek().clone() {
                                if v.chars().next().is_some_and(|c| c.is_uppercase() || (!c.is_ascii() && !c.is_lowercase()))
                                    && self.peek_at(1) != &Token::LeftParen
                                {
                                    self.advance(); // consume variant name
                                    if self.peek() == &Token::With {
                                        self.advance();
                                        let mut args = Vec::new();
                                        args.push(self.parse_expr(Precedence::Lowest)?);
                                        while self.peek() == &Token::And {
                                            self.advance();
                                            args.push(self.parse_expr(Precedence::Lowest)?);
                                        }
                                        return Ok(Expr::with_span(ExprNode::EnumCreate(String::new(), v, args), span));
                                    } else {
                                        return Ok(Expr::with_span(ExprNode::Identifier(v), span));
                                    }
                                }
                            }
                        }
                        "the" => {
                            if (self.is_ident_word("length")
                                || self.is_ident_word("count")
                                || self.is_ident_word("size"))
                                && self.peek_at(1) == &Token::Of
                            {
                                self.advance();
                                self.advance();
                                let target = self.parse_expr(Precedence::Call)?;
                                return Ok(Expr::with_span(ExprNode::Call("ep_len".to_string(), vec![target]), span));
                            }
                            if self.is_ident_word("number")
                                && self.peek_at(1) == &Token::Of
                                && self.is_ident_word_at(2, "items")
                                && matches!(self.peek_at(3), Token::In | Token::Of)
                            {
                                self.advance();
                                self.advance();
                                self.advance();
                                self.advance();
                                let target = self.parse_expr(Precedence::Call)?;
                                return Ok(Expr::with_span(ExprNode::Call("ep_len".to_string(), vec![target]), span));
                            }
                            if self.is_ident_word("first")
                                && (matches!(self.peek_at(1), Token::Of | Token::In)
                                    || ((self.is_ident_word_at(1, "item") || self.is_ident_word_at(1, "element"))
                                        && matches!(self.peek_at(2), Token::Of | Token::In)))
                            {
                                self.advance(); // "first"
                                if self.is_ident_word("item") || self.is_ident_word("element") {
                                    self.advance();
                                }
                                self.advance(); // "of" / "in"
                                let list = self.parse_expr(Precedence::Call)?;
                                let zero = Expr::with_span(ExprNode::Integer(0), span);
                                return Ok(Expr::with_span(ExprNode::Call("get_list".to_string(), vec![list, zero]), span));
                            }
                            if self.is_ident_word("last")
                                && (matches!(self.peek_at(1), Token::Of | Token::In)
                                    || ((self.is_ident_word_at(1, "item") || self.is_ident_word_at(1, "element"))
                                        && matches!(self.peek_at(2), Token::Of | Token::In)))
                            {
                                self.advance(); // "last"
                                if self.is_ident_word("item") || self.is_ident_word("element") {
                                    self.advance();
                                }
                                self.advance(); // "of" / "in"
                                let list = self.parse_expr(Precedence::Call)?;
                                return Ok(Expr::with_span(ExprNode::Call("ep_list_last".to_string(), vec![list]), span));
                            }
                            if self.is_ident_word("item") && !matches!(self.peek_at(1), Token::Of | Token::In) {
                                let saved = self.pos;
                                self.advance(); // "item"
                                if let Ok(idx) = self.parse_expr(Precedence::Call) {
                                    if matches!(self.peek(), Token::Of | Token::In) {
                                        self.advance();
                                        let list = self.parse_expr(Precedence::Call)?;
                                        return Ok(Expr::with_span(ExprNode::Call("get_list".to_string(), vec![list, idx]), span));
                                    }
                                }
                                self.pos = saved;
                            }
                            if self.is_ident_word("contents") && self.peek_at(1) == &Token::Of {
                                self.advance(); // "contents"
                                self.advance(); // "of"
                                if self.is_ident_word("the") {
                                    self.advance();
                                }
                                if self.is_ident_word("file") {
                                    self.advance();
                                }
                                let path = self.parse_expr(Precedence::Call)?;
                                return Ok(Expr::with_span(ExprNode::Call("read_file_content".to_string(), vec![path]), span));
                            }
                            if self.is_ident_word("file") {
                                let next_is_path = match self.peek_at(1) {
                                    Token::StringLiteral(_) | Token::InterpStringParts(_) | Token::LeftParen => true,
                                    Token::Identifier(w) => !matches!(
                                        w.to_ascii_lowercase().as_str(),
                                        "or" | "and" | "contains" | "joined" | "then" | "times"
                                    ),
                                    _ => false,
                                };
                                if next_is_path {
                                    self.advance(); // "file"
                                    let path = self.parse_expr(Precedence::Call)?;
                                    return Ok(Expr::with_span(ExprNode::Call("read_file_content".to_string(), vec![path]), span));
                                }
                            }
                            if self.is_ident_word("uppercase") && self.peek_at(1) == &Token::Of {
                                self.advance();
                                self.advance();
                                let val = self.parse_expr(Precedence::Call)?;
                                return Ok(Expr::with_span(ExprNode::Call("string_upper".to_string(), vec![val]), span));
                            }
                            if self.is_ident_word("lowercase") && self.peek_at(1) == &Token::Of {
                                self.advance();
                                self.advance();
                                let val = self.parse_expr(Precedence::Call)?;
                                return Ok(Expr::with_span(ExprNode::Call("string_lower".to_string(), vec![val]), span));
                            }
                            if self.is_ident_word("trimmed") {
                                let has_of = self.peek_at(1) == &Token::Of;
                                let has_arg = has_of || matches!(
                                    self.peek_at(1),
                                    Token::StringLiteral(_) | Token::InterpStringParts(_) | Token::LeftParen | Token::Identifier(_)
                                );
                                if has_arg {
                                    self.advance();
                                    if self.peek() == &Token::Of {
                                        self.advance();
                                    }
                                    let val = self.parse_expr(Precedence::Call)?;
                                    return Ok(Expr::with_span(ExprNode::Call("string_trim".to_string(), vec![val]), span));
                                }
                            }
                            // `the <field> of <obj>`
                            if matches!(self.peek(), Token::Identifier(_))
                                && !self.is_ident_word("a")
                                && !self.is_ident_word("an")
                                && self.peek_at(1) == &Token::Of
                            {
                                let (field_name, _) = self.expect_identifier()?;
                                self.advance(); // consume "of"
                                let obj = self.parse_expr(Precedence::Call)?;
                                return Ok(Expr::with_span(ExprNode::FieldAccess(Box::new(obj), field_name), span));
                            }
                            // Optional article before another expression (e.g. `the croissant's price`)
                            let drop_article = match self.peek() {
                                Token::Identifier(w) => !matches!(
                                    w.to_ascii_lowercase().as_str(),
                                    "or" | "contains" | "joined" | "then" | "times"
                                ),
                                Token::Create | Token::Channel | Token::Receive | Token::Borrow | Token::Range => true,
                                _ => false,
                            };
                            if drop_article {
                                return self.parse_prefix();
                            }
                        }
                        "length" | "count" | "size" if self.peek() == &Token::Of => {
                            self.advance();
                            let target = self.parse_expr(Precedence::Call)?;
                            return Ok(Expr::with_span(ExprNode::Call("ep_len".to_string(), vec![target]), span));
                        }
                        "first" if matches!(self.peek(), Token::Of | Token::In)
                            || ((self.is_ident_word("item") || self.is_ident_word("element"))
                                && matches!(self.peek_at(1), Token::Of | Token::In)) =>
                        {
                            if self.is_ident_word("item") || self.is_ident_word("element") {
                                self.advance();
                            }
                            self.advance(); // "of" / "in"
                            let list = self.parse_expr(Precedence::Call)?;
                            let zero = Expr::with_span(ExprNode::Integer(0), span);
                            return Ok(Expr::with_span(ExprNode::Call("get_list".to_string(), vec![list, zero]), span));
                        }
                        "last" if matches!(self.peek(), Token::Of | Token::In)
                            || ((self.is_ident_word("item") || self.is_ident_word("element"))
                                && matches!(self.peek_at(1), Token::Of | Token::In)) =>
                        {
                            if self.is_ident_word("item") || self.is_ident_word("element") {
                                self.advance();
                            }
                            self.advance(); // "of" / "in"
                            let list = self.parse_expr(Precedence::Call)?;
                            return Ok(Expr::with_span(ExprNode::Call("ep_list_last".to_string(), vec![list]), span));
                        }
                        "item" if matches!(self.peek(), Token::Integer(_) | Token::Identifier(_))
                            && matches!(self.peek_at(1), Token::Of | Token::In) =>
                        {
                            let idx = self.parse_expr(Precedence::Call)?;
                            self.advance(); // "of" / "in"
                            let list = self.parse_expr(Precedence::Call)?;
                            return Ok(Expr::with_span(ExprNode::Call("get_list".to_string(), vec![list, idx]), span));
                        }
                        "read" => {
                            if self.is_ident_word("the") && self.is_ident_word_at(1, "file") {
                                self.advance();
                                self.advance();
                                let path = self.parse_expr(Precedence::Call)?;
                                return Ok(Expr::with_span(ExprNode::Call("read_file_content".to_string(), vec![path]), span));
                            } else if self.is_ident_word("file") {
                                self.advance();
                                let path = self.parse_expr(Precedence::Call)?;
                                return Ok(Expr::with_span(ExprNode::Call("read_file_content".to_string(), vec![path]), span));
                            } else if self.is_ident_word("a") && self.is_ident_word_at(1, "line") {
                                self.advance();
                                self.advance();
                                return Ok(Expr::with_span(ExprNode::Call("read_line".to_string(), vec![]), span));
                            } else if self.is_ident_word("a") && self.is_ident_word_at(1, "number") {
                                self.advance();
                                self.advance();
                                return Ok(Expr::with_span(ExprNode::Call("read_int".to_string(), vec![]), span));
                            }
                        }
                        "uppercase" if self.peek() == &Token::Of => {
                            self.advance();
                            let val = self.parse_expr(Precedence::Call)?;
                            return Ok(Expr::with_span(ExprNode::Call("string_upper".to_string(), vec![val]), span));
                        }
                        "lowercase" if self.peek() == &Token::Of => {
                            self.advance();
                            let val = self.parse_expr(Precedence::Call)?;
                            return Ok(Expr::with_span(ExprNode::Call("string_lower".to_string(), vec![val]), span));
                        }
                        "trimmed" if self.peek() == &Token::Of => {
                            self.advance();
                            let val = self.parse_expr(Precedence::Call)?;
                            return Ok(Expr::with_span(ExprNode::Call("string_trim".to_string(), vec![val]), span));
                        }
                        "call" => {
                            let next_is_fn = match self.peek() {
                                Token::Identifier(w) => !matches!(
                                    w.to_ascii_lowercase().as_str(),
                                    "or" | "contains" | "joined" | "then" | "times"
                                ),
                                _ => false,
                            };
                            if next_is_fn {
                                let (fn_name, _) = self.expect_identifier()?;
                                let args = self.parse_prose_arg_list()?;
                                return Ok(Expr::with_span(ExprNode::Call(fn_name, args), span));
                            }
                        }
                        "ask" => {
                            let is_ask_method = (matches!(self.peek(), Token::Identifier(_))
                                && self.peek_at(1) == &Token::To)
                                || ((self.is_ident_word("the") || (self.in_method && self.is_ident_word("my")))
                                    && matches!(self.peek_at(1), Token::Identifier(_))
                                    && self.peek_at(2) == &Token::To);
                            if is_ask_method {
                                let obj = self.parse_expr(Precedence::Call)?;
                                self.expect(Token::To)?;
                                let (method_name, _) = self.expect_identifier()?;
                                let args = self.parse_prose_arg_list()?;
                                return Ok(Expr::with_span(
                                    ExprNode::MethodCall(Box::new(obj), method_name, args),
                                    span,
                                ));
                            }
                        }
                        _ => {}
                    }
                }

                // Check if this is an enum variant creation: Name with args
                if self.peek() == &Token::With {
                    if name.chars().next().map(|c| c.is_uppercase() || (!c.is_ascii() && !c.is_lowercase())).unwrap_or(false) {
                        self.advance(); // consume "with"
                        let mut args = Vec::new();
                        args.push(self.parse_expr(Precedence::Lowest)?);
                        while self.peek() == &Token::And {
                            self.advance();
                            args.push(self.parse_expr(Precedence::Lowest)?);
                        }
                        Ok(Expr::with_span(ExprNode::EnumCreate(String::new(), name, args), span))
                    } else {
                        Ok(Expr::with_span(ExprNode::Identifier(name), span))
                    }
                } else if self.peek() == &Token::LeftParen {
                    self.advance(); // consume "("
                    self.call_depth += 1;
                    let mut args = Vec::new();
                    if self.peek() != &Token::RightParen {
                        args.push(self.parse_expr(Precedence::Lowest)?);
                        while matches!(self.peek(), Token::And | Token::Comma) {
                            self.advance();
                            if self.peek() == &Token::And {
                                self.advance();
                            }
                            if self.peek() == &Token::RightParen {
                                break;
                            }
                            args.push(self.parse_expr(Precedence::Lowest)?);
                        }
                    }
                    self.call_depth -= 1;
                    self.expect(Token::RightParen)?;
                    Ok(Expr::with_span(ExprNode::Call(name, args), span))
                } else {
                    Ok(Expr::with_span(ExprNode::Identifier(name), span))
                }
            }
            Token::LeftParen => {
                let expr = self.parse_expr(Precedence::Lowest)?;
                self.expect(Token::RightParen)?;
                Ok(expr)
            }
            Token::Range => {
                if self.peek() == &Token::LeftParen {
                    // range(start and end) or range(start, end) or range(end)
                    self.advance(); // consume '('
                    self.call_depth += 1;
                    let mut args = Vec::new();
                    if self.peek() != &Token::RightParen {
                        args.push(self.parse_expr(Precedence::Lowest)?);
                        while matches!(self.peek(), Token::And | Token::Comma) {
                            self.advance();
                            args.push(self.parse_expr(Precedence::Lowest)?);
                        }
                    }
                    self.call_depth -= 1;
                    self.expect(Token::RightParen)?;
                    Ok(Expr::with_span(ExprNode::Call("range".to_string(), args), span))
                } else {
                    // Variable named `range` (matches `ep_parser.ep`)
                    Ok(Expr::with_span(ExprNode::Identifier("range".to_string()), span))
                }
            }
            Token::For if self.peek() == &Token::Each => {
                self.advance(); // consume "every"/"each"
                if self.is_ident_word("item") || self.is_ident_word("element") {
                    self.advance();
                }
                self.parse_quantifier_expr(true, span)
            }
            Token::Each
                if self.in_contract
                    && (self.is_ident_word("item")
                        || self.is_ident_word("element")
                        || (matches!(self.peek(), Token::Identifier(_))
                            && matches!(self.peek_at(1), Token::In | Token::From))) =>
            {
                if self.is_ident_word("item") || self.is_ident_word("element") {
                    self.advance();
                }
                self.parse_quantifier_expr(true, span)
            }
            // Allow keywords as variable names in expression position
            ref kw @ (Token::Choice | Token::Field | Token::Variant | Token::Structure |
            Token::Check | Token::Trait | Token::Implement |
            Token::Define | Token::Repeat | Token::Display | Token::Break | Token::Continue |
            Token::Each | Token::Returning) => {
                let name = match kw {
                    Token::Choice => "choice", Token::Field => "field",
                    Token::Variant => "variant", Token::Structure => "structure",
                    Token::Check => "check",
                    Token::Trait => "trait", Token::Implement => "implement",
                    Token::Define => "describe", Token::Repeat => "loop",
                    Token::Display => "show",
                    Token::Break => "stop", Token::Continue => "skip",
                    Token::Each => "every", Token::Returning => "returns",
                    _ => unreachable!(),
                };
                Ok(Expr::with_span(ExprNode::Identifier(name.to_string()), span))
            }
            other => Err(ParseError {
                message: format!("Expected a value or expression, but found {}", Self::describe_token(&other)),
                span,
            }),
        }
    }

    /// Parse quantifier expressions in both classic and Fluid Prose forms:
    ///   - `forall i in lo..hi: P`
    ///   - `forall x in xs: P`
    ///   - `for every i from lo to hi, P`
    ///   - `every [item] x in xs satisfies P`
    ///   - `exists i in lo..hi: P` / `there exists i from lo to hi where P`
    ///   - `some [item] x in xs satisfies P`
    fn parse_quantifier_expr(&mut self, is_forall: bool, span: Span) -> Result<Expr, ParseError> {
        let (var, _) = self.expect_identifier()?;
        let domain = if self.peek() == &Token::From {
            self.advance(); // consume "from"
            let lo = self.parse_expr(Precedence::Comparison)?;
            self.expect(Token::To)?;
            let hi = self.parse_expr(Precedence::Comparison)?;
            QuantDomain::Range(Box::new(lo), Box::new(hi))
        } else {
            self.expect(Token::In)?;
            let first = self.parse_expr(Precedence::Comparison)?;
            if self.peek() == &Token::DotDot {
                self.advance(); // consume ".."
                let hi = self.parse_expr(Precedence::Comparison)?;
                QuantDomain::Range(Box::new(first), Box::new(hi))
            } else if self.peek() == &Token::To {
                self.advance(); // consume "to"
                let hi = self.parse_expr(Precedence::Comparison)?;
                QuantDomain::Range(Box::new(first), Box::new(hi))
            } else {
                QuantDomain::List(Box::new(first))
            }
        };
        // Separator before predicate: `:`, `,`, `satisfies`, `where`, `such that`, `holds`
        if matches!(self.peek(), Token::Colon | Token::Comma) {
            self.advance();
        } else if self.is_ident_word("satisfies") || self.is_ident_word("where") || self.is_ident_word("holds") {
            self.advance();
        } else if self.is_ident_word("such") && self.is_ident_word_at(1, "that") {
            self.advance();
            self.advance();
        }
        let prev_in_cond = self.in_condition;
        let prev_in_contract = self.in_contract;
        self.in_condition = true;
        self.in_contract = true;
        let body_res = self.parse_expr(Precedence::Lowest);
        self.in_condition = prev_in_cond;
        self.in_contract = prev_in_contract;
        let body = body_res?;
        let node = if is_forall {
            ExprNode::ForAll { var, domain, body: Box::new(body) }
        } else {
            ExprNode::Exists { var, domain, body: Box::new(body) }
        };
        Ok(Expr::with_span(node, span))
    }

    fn parse_expr(&mut self, precedence: Precedence) -> Result<Expr, ParseError> {
        let mut left = self.parse_prefix()?;
        let span = left.span;

        while precedence < self.token_precedence(self.peek()) {
            let next_tok = self.peek().clone();

            // Check infix operators
            match next_tok {
                Token::Dot => {
                    self.advance(); // consume "."
                    let (field_or_method, _) = self.expect_identifier()?;
                    if self.peek() == &Token::LeftParen {
                        self.advance(); // consume "("
                        self.call_depth += 1;
                        let mut args = Vec::new();
                        if self.peek() != &Token::RightParen {
                            args.push(self.parse_expr(Precedence::Lowest)?);
                            while matches!(self.peek(), Token::And | Token::Comma) {
                                self.advance();
                                if self.peek() == &Token::And {
                                    self.advance();
                                }
                                if self.peek() == &Token::RightParen {
                                    break;
                                }
                                args.push(self.parse_expr(Precedence::Lowest)?);
                            }
                        }
                        self.call_depth -= 1;
                        self.expect(Token::RightParen)?;
                        left = Expr::with_span(ExprNode::MethodCall(Box::new(left), field_or_method, args), span);
                    } else {
                        left = Expr::with_span(ExprNode::FieldAccess(Box::new(left), field_or_method), span);
                    }
                }
                Token::Possessive => {
                    self.advance(); // consume "'s"
                    let (field, _) = self.expect_identifier()?;
                    left = Expr::with_span(ExprNode::FieldAccess(Box::new(left), field), span);
                }
                Token::Plus | Token::Minus | Token::Multiply | Token::Divide | Token::Modulo => {
                    let op_tok = self.advance().0;
                    let op = match op_tok {
                        Token::Plus => Op::Add,
                        Token::Minus => Op::Sub,
                        Token::Multiply => Op::Mul,
                        Token::Divide => Op::Div,
                        Token::Modulo => Op::Mod,
                        _ => unreachable!(),
                    };
                    let right = self.parse_expr(self.token_precedence(&op_tok))?;
                    left = Expr::with_span(ExprNode::Binary(Box::new(left), op, Box::new(right)), span);
                }
                Token::Identifier(ref w) if w.eq_ignore_ascii_case("joined") && self.peek_at(1) == &Token::With => {
                    self.advance(); // "joined"
                    self.advance(); // "with"
                    let right = self.parse_expr(Precedence::Sum)?;
                    left = Expr::with_span(ExprNode::Call("ep_join_text".to_string(), vec![left, right]), span);
                }
                Token::LessThan | Token::GreaterThan | Token::LessEqual | Token::GreaterEqual | Token::Equals | Token::NotEquals => {
                    let op_tok = self.advance().0;
                    let op = match op_tok {
                        Token::LessThan => CompOp::LessThan,
                        Token::GreaterThan => CompOp::GreaterThan,
                        Token::LessEqual => CompOp::LessEqual,
                        Token::GreaterEqual => CompOp::GreaterEqual,
                        Token::Equals => CompOp::Equals,
                        Token::NotEquals => CompOp::NotEquals,
                        _ => unreachable!(),
                    };
                    let right = self.parse_expr(self.token_precedence(&op_tok))?;
                    left = Expr::with_span(ExprNode::Comparison(Box::new(left), op, Box::new(right)), span);
                }
                Token::Is => {
                    self.advance(); // consume "is"
                    let negated = if self.peek() == &Token::Not {
                        self.advance();
                        true
                    } else {
                        false
                    };
                    if let Some(pred) = self.try_parse_is_predicate(left.clone(), negated, span)? {
                        left = pred;
                    } else {
                        let right = self.parse_expr(Precedence::Comparison)?;
                        let op = if negated { CompOp::NotEquals } else { CompOp::Equals };
                        left = Expr::with_span(ExprNode::Comparison(Box::new(left), op, Box::new(right)), span);
                    }
                }
                Token::Identifier(ref w) if w.eq_ignore_ascii_case("contains") => {
                    self.advance(); // consume "contains"
                    let right = self.parse_expr(Precedence::Comparison)?;
                    left = Expr::with_span(ExprNode::Call("string_contains".to_string(), vec![left, right]), span);
                }
                Token::LogicalAnd | Token::LogicalOr => {
                    let op_tok = self.advance().0;
                    let op = match op_tok {
                        Token::LogicalAnd => LogicalOp::And,
                        Token::LogicalOr => LogicalOp::Or,
                        _ => unreachable!(),
                    };
                    let right = self.parse_expr(self.token_precedence(&op_tok))?;
                    left = Expr::with_span(ExprNode::Logical(Box::new(left), op, Box::new(right)), span);
                }
                // Context-aware 'and' in conditions: treat as logical AND
                Token::And if self.in_condition && self.call_depth == 0 => {
                    self.advance(); // consume 'and'
                    let right = self.parse_expr(Precedence::LogicalAnd)?;
                    left = Expr::with_span(ExprNode::Logical(Box::new(left), LogicalOp::And, Box::new(right)), span);
                }
                // Context-aware 'or' in conditions: treat as logical OR
                Token::Identifier(ref w) if w.eq_ignore_ascii_case("or") && self.in_condition && self.call_depth == 0 => {
                    self.advance(); // consume 'or'
                    let right = self.parse_expr(Precedence::LogicalOr)?;
                    left = Expr::with_span(ExprNode::Logical(Box::new(left), LogicalOp::Or, Box::new(right)), span);
                }
                _ => break,
            }
        }

        Ok(left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;

    fn parse_helper(src: &str) -> Program {
        let mut lexer = Lexer::new(src);
        let tokens = lexer.tokenize().unwrap();
        let mut parser = Parser::new(tokens);
        parser.parse_program().unwrap()
    }

    #[test]
    fn test_parse_math_precedence() {
        let program = parse_helper(
            "define main:\n    set x to 1 plus 2 multiplied by 3 minus 4 divided by 2\n    return x"
        );
        assert_eq!(program.functions.len(), 1);
        let main_func = &program.functions[0];
        assert_eq!(main_func.name, "main");
        assert_eq!(main_func.params.len(), 0);
        assert_eq!(main_func.body.len(), 2);

        // check set statement: x = (1 + (2 * 3)) - (4 / 2)
        if let Stmt { node: StmtNode::Set(var, expr, _type_ann), .. } = &main_func.body[0]  {
            assert_eq!(var, "x");
            // Check that multiplication and division have higher precedence than plus and minus
            assert!(matches!(expr.node, ExprNode::Binary(_, Op::Sub, _)));
        } else {
            panic!("Expected Set statement");
        }
    }

    #[test]
    fn test_parse_function_params() {
        let program = parse_helper(
            "define add with a and b:\n    return a plus b"
        );
        assert_eq!(program.functions.len(), 1);
        let func = &program.functions[0];
        assert_eq!(func.name, "add");
        assert_eq!(func.params, vec![("a".to_string(), false, None), ("b".to_string(), false, None)]);
    }

    #[test]
    fn test_parse_if_else() {
        let program = parse_helper(
            "define main:\n    if 5 is less than 10:\n        display \"yes\"\n    else:\n        display \"no\""
        );
        let main_func = &program.functions[0];
        assert_eq!(main_func.body.len(), 1);
        if let Stmt { node: StmtNode::If(cond, then_b, else_b), .. } = &main_func.body[0] {
            assert!(matches!(cond.node, ExprNode::Comparison(_, CompOp::LessThan, _)));
            assert_eq!(then_b.len(), 1);
            assert_eq!(else_b.as_ref().unwrap().len(), 1);
        } else {
            panic!("Expected If statement");
        }
    }

    #[test]
    fn test_parse_repeat_while() {
        let program = parse_helper(
            "define main:\n    repeat while x is less than 10:\n        set x to x plus 1"
        );
        let main_func = &program.functions[0];
        assert_eq!(main_func.body.len(), 1);
        if let Stmt { node: StmtNode::RepeatWhile(cond, body), .. } = &main_func.body[0]  {
            assert!(matches!(cond.node, ExprNode::Comparison(_, CompOp::LessThan, _)));
            assert_eq!(body.len(), 1);
            assert!(matches!(body[0].node, StmtNode::Set(_, _, _)));
        } else {
            panic!("Expected RepeatWhile statement");
        }
    }

    #[test]
    fn test_parse_logical() {
        let program = parse_helper(
            "define main:\n    if x equals 10 and also y equals 20:\n        display x"
        );
        let main_func = &program.functions[0];
        assert_eq!(main_func.body.len(), 1);
        if let Stmt { node: StmtNode::If(cond, then_b, _), .. } = &main_func.body[0]  {
            assert!(matches!(cond.node, ExprNode::Logical(_, LogicalOp::And, _)));
            assert_eq!(then_b.len(), 1);
        } else {
            panic!("Expected If statement");
        }
    }

    #[test]
    fn test_parse_shorthand_while() {
        let program = parse_helper(
            "define main:\n    while x < 10:\n        set x to x + 1"
        );
        let main_func = &program.functions[0];
        assert_eq!(main_func.body.len(), 1);
        if let Stmt { node: StmtNode::RepeatWhile(cond, body), .. } = &main_func.body[0]  {
            assert!(matches!(cond.node, ExprNode::Comparison(_, CompOp::LessThan, _)));
            assert_eq!(body.len(), 1);
        } else {
            panic!("Expected RepeatWhile statement");
        }
    }

    #[test]
    fn test_parse_struct_definition() {
        let program = parse_helper(
            "define structure User:\n    field name as Str\n    field age as Int"
        );
        assert_eq!(program.struct_defs.len(), 1);
        let sd = &program.struct_defs[0];
        assert_eq!(sd.name, "User");
        assert_eq!(sd.fields.len(), 2);
        assert_eq!(sd.fields[0].0, "name");
        assert_eq!(sd.fields[0].1, TypeAnnotation::Str);
        assert_eq!(sd.fields[1].0, "age");
        assert_eq!(sd.fields[1].1, TypeAnnotation::Int);
    }

    #[test]
    fn test_parse_struct_create_and_field_access() {
        let program = parse_helper(
            "define main:\n    set user to create User:\n        name is \"Alice\"\n        age is 30\n    display user.name\n    return 0"
        );
        let main_func = &program.functions[0];
        assert_eq!(main_func.body.len(), 3);

        // First statement: set user to create User: ...
        if let Stmt { node: StmtNode::Set(name, expr, _type_ann), .. } = &main_func.body[0] {
            assert_eq!(name, "user");
            if let ExprNode::StructCreate(sname, fields) = &expr.node {
                assert_eq!(sname, "User");
                assert_eq!(fields.len(), 2);
                assert_eq!(fields[0].0, "name");
                assert_eq!(fields[1].0, "age");
            } else {
                panic!("Expected StructCreate");
            }
        } else {
            panic!("Expected Set with StructCreate");
        }

        // Second statement: display user.name
        if let Stmt { node: StmtNode::Display(expr), .. } = &main_func.body[1] {
            if let ExprNode::FieldAccess(obj, field) = &expr.node {
                assert!(matches!(obj.node, ExprNode::Identifier(ref n) if n == "user"));
                assert_eq!(field, "name");
            } else {
                panic!("Expected FieldAccess");
            }
        } else {
            panic!("Expected Display with FieldAccess");
        }
    }

    #[test]
    fn test_parse_field_set() {
        let program = parse_helper(
            "define main:\n    set user.score to 100\n    return 0"
        );
        let main_func = &program.functions[0];

        if let Stmt { node: StmtNode::FieldSet(obj, field, val), .. } = &main_func.body[0] {
            assert!(matches!(obj.node, ExprNode::Identifier(ref n) if n == "user"));
            assert_eq!(field, "score");
            assert!(matches!(val.node, ExprNode::Integer(100)));
        } else {
            panic!("Expected FieldSet statement");
        }
    }

    #[test]
    fn test_parse_typed_params() {
        let program = parse_helper(
            "define add with a as Int and b as Int:\n    return a plus b"
        );
        assert_eq!(program.functions.len(), 1);
        let func = &program.functions[0];
        assert_eq!(func.name, "add");
        assert_eq!(func.params, vec![
            ("a".to_string(), false, Some(TypeAnnotation::Int)),
            ("b".to_string(), false, Some(TypeAnnotation::Int)),
        ]);
        assert_eq!(func.return_type, None);
    }

    #[test]
    fn test_parse_return_type() {
        let program = parse_helper(
            "define add with a as Int and b as Int returning Int:\n    return a plus b"
        );
        let func = &program.functions[0];
        assert_eq!(func.name, "add");
        assert_eq!(func.return_type, Some(TypeAnnotation::Int));
        assert_eq!(func.params, vec![
            ("a".to_string(), false, Some(TypeAnnotation::Int)),
            ("b".to_string(), false, Some(TypeAnnotation::Int)),
        ]);
    }

    #[test]
    fn test_parse_typed_set() {
        let program = parse_helper(
            "define main:\n    set x as Int to 42\n    display x\n    return 0"
        );
        let main_func = &program.functions[0];
        assert_eq!(main_func.body.len(), 3);

        if let Stmt { node: StmtNode::Set(var, expr, type_ann), .. } = &main_func.body[0] {
            assert_eq!(var, "x");
            assert!(matches!(expr.node, ExprNode::Integer(42)));
            assert_eq!(*type_ann, Some(TypeAnnotation::Int));
        } else {
            panic!("Expected Set statement with type annotation");
        }
    }

    #[test]
    fn test_parse_mixed_typed_untyped_params() {
        let program = parse_helper(
            "define process with name as Str and count:\n    display name\n    return count"
        );
        let func = &program.functions[0];
        assert_eq!(func.params, vec![
            ("name".to_string(), false, Some(TypeAnnotation::Str)),
            ("count".to_string(), false, None),
        ]);
    }

    #[test]
    fn test_parse_returning_dynstr() {
        let program = parse_helper(
            "define greet with name as Str returning DynStr:\n    return name"
        );
        let func = &program.functions[0];
        assert_eq!(func.return_type, Some(TypeAnnotation::DynStr));
        assert_eq!(func.params, vec![
            ("name".to_string(), false, Some(TypeAnnotation::Str)),
        ]);
    }

    #[test]
    fn test_parse_no_params_with_return_type() {
        let program = parse_helper(
            "define get_value returning Int:\n    return 42"
        );
        let func = &program.functions[0];
        assert_eq!(func.name, "get_value");
        assert_eq!(func.params.len(), 0);
        assert_eq!(func.return_type, Some(TypeAnnotation::Int));
    }

    #[test]
    fn test_parse_struct_typed_param() {
        let program = parse_helper(
            "define show_user with user as User:\n    display user\n    return 0"
        );
        let func = &program.functions[0];
        assert_eq!(func.params, vec![
            ("user".to_string(), false, Some(TypeAnnotation::UserDefined("User".to_string()))),
        ]);
    }

    #[test]
    fn test_parse_fluid_prose_struct_enum_method_and_implicit_main() {
        let src = r#"
A Pastry has a name as Text, a price as Number, and stock as Number.
A Payment can be Cash, or Card with last_four as Text.

To sell on a Pastry with qty as Number returning Number.
If self's stock is below qty, give back 0.
Decrease self's stock by qty.
Give back qty * the price of self.
Done.

Remember croissant is a new Pastry with name "Croissant", price 350, and stock 5.
Let total be ask croissant to sell with 2.
Say total.
"#;
        let program = parse_helper(src);
        assert_eq!(program.struct_defs.len(), 1);
        assert_eq!(program.struct_defs[0].name, "Pastry");
        assert_eq!(program.struct_defs[0].fields.len(), 3);
        assert_eq!(program.enum_defs.len(), 1);
        assert_eq!(program.enum_defs[0].name, "Payment");
        assert_eq!(program.enum_defs[0].variants.len(), 2);
        assert_eq!(program.method_defs.len(), 1);
        assert_eq!(program.method_defs[0].struct_name, "Pastry");
        assert_eq!(program.method_defs[0].name, "sell");
        // Implicit main synthesized from top-level prose statements
        assert_eq!(program.functions.len(), 1);
        assert_eq!(program.functions[0].name, "main");
        assert!(program.functions[0].body.len() >= 2);
    }

    #[test]
    fn test_parse_fluid_prose_loops_conditions_and_predicates() {
        let src = r#"
Let items be a list of 1, 2, and 3.
If items is not empty and the length of items is odd, say "odd".
Otherwise, say "even".
Unless the first item of items is zero, add 10 to total.
Repeat 3 times, increase total by 1.
For each n from 1 to 4, say n.
"#;
        let program = parse_helper(src);
        assert_eq!(program.functions.len(), 1);
        assert_eq!(program.functions[0].name, "main");
    }

    #[test]
    fn test_parse_fluid_prose_check_and_blank_line_paragraph() {
        let src = r#"
To greet with name as Text.
Say "Hello " joined with name.

Check x.
When 1, say "one".
Otherwise, say "other".
Done.
"#;
        let program = parse_helper(src);
        assert_eq!(program.functions.len(), 2);
        assert_eq!(program.functions[0].name, "greet");
        assert_eq!(program.functions[0].body.len(), 1);
        assert_eq!(program.functions[1].name, "main");
        assert_eq!(program.functions[1].body.len(), 2);
        assert!(matches!(program.functions[1].body[0].node, StmtNode::Match(_, _)));
        assert!(matches!(program.functions[1].body[1].node, StmtNode::Return(_)));
    }

    #[test]
    fn test_backwards_compat_prose_words_as_variables() {
        let src = r#"
define main:
    set a to 1
    set the to 2
    set add to 3
    set count to 4
    set done to 5
    set end to 6
    set say to 7
    set item to 8
    display a + the + add + count + done + end + say + item
    return 0
"#;
        let program = parse_helper(src);
        assert_eq!(program.functions.len(), 1);
        assert_eq!(program.functions[0].name, "main");
        assert_eq!(program.functions[0].body.len(), 10);
    }

    #[test]
    fn test_fluid_prose_v1_1_my_me_list_write_cond_args_and_blank_lines() {
        let src = r#"
A Bag has a gold as Number and a slots as List.

To has_slot on a Bag with idx as Number returning Number.
If the item idx of my slots is positive, give back 1.
Give back 0.
Done.

To upgrade on a Bag with idx as Number.
Increase my gold by 10.

If ask me to has_slot with idx is 1 and my gold is at least 10.
Change the item idx of my slots to 99.
Change the first item of my slots to 7.
Done.
Done.

Let b be a new Bag with gold 5, slots a list of 1, 2, 3.
Ask b to upgrade with 1.
"#;
        let program = parse_helper(src);
        assert_eq!(program.struct_defs.len(), 1);
        assert_eq!(program.method_defs.len(), 2);
        assert_eq!(program.method_defs[1].name, "upgrade");
        // Both statements across the internal blank line belong to `upgrade`!
        assert_eq!(program.method_defs[1].body.len(), 2);
        assert_eq!(program.functions.len(), 1);
        assert_eq!(program.functions[0].name, "main");
    }

    #[test]
    fn test_plain_english_parser_error_on_stray_done() {
        let mut lexer = Lexer::new("Say \"hi\".\nDone.\n");
        let tokens = lexer.tokenize().unwrap();
        let mut parser = Parser::new(tokens);
        let err = parser.parse_program().unwrap_err();
        assert!(err[0].message.contains("outside of any open block"), "Got: {}", err[0].message);
    }
}
