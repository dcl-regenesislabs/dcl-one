//! A script read: its functions, and every name in it with what the name is bound to.

use std::collections::HashSet;

use oxc::{
    allocator::Allocator,
    ast::ast::*,
    ast_visit::{walk, walk_mut, Visit, VisitMut},
    codegen::{Codegen, CodegenOptions},
    parser::{ParseOptions, Parser},
    semantic::{Scoping, SemanticBuilder},
    span::{GetSpan, SourceType},
    syntax::{
        scope::{ScopeFlags, ScopeId},
        symbol::SymbolId,
    },
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Form {
    Declaration,
    Expression,
    Arrow,
}

pub struct Found {
    pub start: u32,
    pub end: u32,
    pub scope: ScopeId,
    pub form: Form,
    pub is_async: bool,
    pub generator: bool,
    /// where its own name is written, when it has one
    pub id: Option<(u32, u32)>,
    /// where its block is, when its body is one
    pub block: Option<(u32, u32)>,
    /// where its argument is written, when it takes one and that is a plain name
    pub argument: Option<(u32, u32)>,
    /// the name it goes by: its own, or that of what it is given to
    pub name: Option<String>,
    /// the names of the functions and classes around it and its own, joined by `.`
    pub path: String,
    /// how many functions it is inside
    pub depth: u32,
    /// whether it is a method a class gives its objects, by a name written out
    pub of_a_class: bool,
}

impl Found {
    /// Whether this is one of the functions the bundler wraps a module in.
    pub fn wraps_a_module(&self) -> bool {
        self.name
            .as_ref()
            .is_some_and(|name| name.contains(['/', ':']))
            || ["__esm", "__commonJS"].iter().any(|wrapper| {
                self.path
                    .strip_prefix(wrapper)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
            })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bound {
    To(SymbolId),
    /// to nothing in the script
    Nothing,
    Label,
}

pub struct Name {
    pub start: u32,
    pub end: u32,
    pub bound: Bound,
    /// the name of a function expression, where it is given: one build keeps it and another
    /// drops it
    pub own_name: bool,
    /// written once for a property and its value both: `{ name }`
    pub shorthand: bool,
}

pub struct Read {
    pub functions: Vec<Found>,
    /// in the order they are written
    pub names: Vec<Name>,
    pub scoping: Scoping,
    /// line comments: where each starts, and its text
    pub comments: Vec<(u32, String)>,
}

impl Read {
    /// Whether a symbol is declared inside a function.
    pub fn inside(&self, symbol: SymbolId, function: &Found) -> bool {
        self.scoping
            .scope_ancestors(self.scoping.symbol_scope_id(symbol))
            .any(|scope| scope == function.scope)
    }

    /// Whether a symbol is declared at the top of the script.
    pub fn at_the_top(&self, symbol: SymbolId) -> bool {
        self.scoping
            .scope_parent_id(self.scoping.symbol_scope_id(symbol))
            .is_none()
    }

    /// The names written inside a function, its own included.
    pub fn names_in(&self, function: &Found) -> &[Name] {
        let from = self
            .names
            .partition_point(|name| name.start < function.start);
        let to = self.names.partition_point(|name| name.start < function.end);
        &self.names[from..to]
    }
}

fn options() -> ParseOptions {
    ParseOptions {
        allow_return_outside_function: true,
        // brackets are not syntax: the same tree comes of the code with them or without
        preserve_parens: false,
        ..ParseOptions::default()
    }
}

/// Read a script. With `reprint`, also print it again in one style, so that two builds of
/// the same code that differ in spacing, brackets or how a number is written print the same.
pub fn read(text: &str, reprint: bool) -> Result<(Read, Option<String>), String> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, text, SourceType::cjs())
        .with_options(options())
        .parse();
    if !parsed.diagnostics.is_empty() {
        let errors = parsed
            .diagnostics
            .iter()
            .take(3)
            .map(|error| error.to_string())
            .collect::<Vec<_>>();
        return Err(format!("does not parse: {}", errors.join("; ")));
    }
    let mut program = parsed.program;
    Unbracketed.visit_program(&mut program);
    let comments = program
        .comments
        .iter()
        .filter(|comment| comment.is_line())
        .map(|comment| {
            let content = comment.content_span();
            (
                comment.span.start,
                text[content.start as usize..content.end as usize].to_owned(),
            )
        })
        .collect();
    let semantic = SemanticBuilder::new().build(&program).semantic;
    let mut reader = Reader {
        scoping: semantic.scoping(),
        functions: Vec::new(),
        names: Vec::new(),
        around: Vec::new(),
        depth: 0,
        given: None,
        shorthand: HashSet::new(),
        own_name: None,
        method: None,
    };
    reader.visit_program(&program);
    let Reader {
        functions,
        mut names,
        ..
    } = reader;
    names.sort_by_key(|name| name.start);
    let reprinted = reprint.then(|| {
        Codegen::new()
            .with_options(CodegenOptions::minify())
            .build(&program)
            .code
    });
    let read = Read {
        functions,
        names,
        scoping: semantic.into_scoping(),
        comments,
    };
    Ok((read, reprinted))
}

/// The parser notes on a function whether brackets were written around it, and the printer
/// writes them again for one that has the note. Brackets are not syntax: the note goes.
struct Unbracketed;

impl<'a> VisitMut<'a> for Unbracketed {
    fn visit_function(&mut self, it: &mut Function<'a>, flags: ScopeFlags) {
        it.pife = false;
        walk_mut::walk_function(self, it, flags);
    }

    fn visit_arrow_function_expression(&mut self, it: &mut ArrowFunctionExpression<'a>) {
        it.pife = false;
        walk_mut::walk_arrow_function_expression(self, it);
    }
}

struct Reader<'s> {
    scoping: &'s Scoping,
    functions: Vec<Found>,
    names: Vec<Name>,
    /// the names of the functions and classes around where the reader is
    around: Vec<String>,
    /// how many functions the reader is inside
    depth: u32,
    /// the name the function or class starting at a place is given by what holds it
    given: Option<(u32, String)>,
    /// where a property is written in shorthand
    shorthand: HashSet<u32>,
    /// where the name of a function expression is written
    own_name: Option<u32>,
    /// where a method a class gives its objects starts
    method: Option<u32>,
}

/// Where a function or class starts, when an expression is one and nothing else.
fn starts(expression: &Expression<'_>) -> Option<u32> {
    match expression {
        Expression::FunctionExpression(function) => Some(function.span.start),
        Expression::ArrowFunctionExpression(arrow) => Some(arrow.span.start),
        Expression::ClassExpression(class) => Some(class.span.start),
        _ => None,
    }
}

fn one_plain(parameters: &FormalParameters<'_>) -> Option<(u32, u32)> {
    match (parameters.items.as_slice(), &parameters.rest) {
        ([only], None) if only.initializer.is_none() => match &only.pattern {
            BindingPattern::BindingIdentifier(id) => Some((id.span.start, id.span.end)),
            _ => None,
        },
        _ => None,
    }
}

fn key_name(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(name) => Some(name.name.to_string()),
        PropertyKey::Identifier(name) => Some(name.name.to_string()),
        PropertyKey::StringLiteral(string) => string.value.as_str().map(str::to_owned),
        PropertyKey::NumericLiteral(number) => Some(number.value.to_string()),
        _ => None,
    }
}

impl Reader<'_> {
    fn name(&mut self, start: u32, end: u32, bound: Bound) {
        let shorthand = self.shorthand.contains(&start);
        let own_name = self.own_name == Some(start);
        if own_name {
            self.own_name = None;
        }
        self.names.push(Name {
            start,
            end,
            bound,
            own_name,
            shorthand,
        });
    }

    fn given_to(&mut self, start: u32) -> Option<String> {
        match self.given.take() {
            Some((at, name)) if at == start => Some(name),
            _ => None,
        }
    }

    /// Record a function, and answer whether its name was added to those around.
    fn function(&mut self, mut function: Found, own: Option<String>) -> bool {
        let given = self.given_to(function.start);
        function.name = match function.form {
            Form::Declaration => own.or(given),
            _ => given.or(own),
        };
        let name = function.name.clone();
        let wrapper = name.as_ref().is_some_and(|name| name.contains(['/', ':']));
        if !wrapper {
            self.around
                .push(name.clone().unwrap_or_else(|| "<anon>".to_owned()));
        }
        function.path = match (wrapper, name) {
            (true, Some(name)) => name,
            _ => self.around.join("."),
        };
        function.depth = self.depth;
        function.of_a_class = self.method.take_if(|at| *at == function.start).is_some();
        self.depth += 1;
        self.functions.push(function);
        !wrapper
    }
}

impl<'a> Visit<'a> for Reader<'_> {
    fn visit_binding_identifier(&mut self, it: &BindingIdentifier<'a>) {
        self.name(it.span.start, it.span.end, Bound::To(it.symbol_id()));
    }

    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        let bound = match self.scoping.get_reference(it.reference_id()).symbol_id() {
            Some(symbol) => Bound::To(symbol),
            None => Bound::Nothing,
        };
        self.name(it.span.start, it.span.end, bound);
    }

    fn visit_label_identifier(&mut self, it: &LabelIdentifier<'a>) {
        self.name(it.span.start, it.span.end, Bound::Label);
    }

    fn visit_object_property(&mut self, it: &ObjectProperty<'a>) {
        if it.shorthand {
            self.shorthand.insert(it.key.span().start);
        }
        if let (Some(start), Some(name)) = (starts(&it.value), key_name(&it.key)) {
            let name = match it.kind {
                PropertyKind::Get => format!("get {name}"),
                PropertyKind::Set => format!("set {name}"),
                PropertyKind::Init => name,
            };
            self.given = Some((start, name));
        }
        walk::walk_object_property(self, it);
    }

    fn visit_binding_property(&mut self, it: &BindingProperty<'a>) {
        if it.shorthand {
            self.shorthand.insert(it.key.span().start);
        }
        walk::walk_binding_property(self, it);
    }

    fn visit_assignment_target_property_identifier(
        &mut self,
        it: &AssignmentTargetPropertyIdentifier<'a>,
    ) {
        self.shorthand.insert(it.binding.span.start);
        walk::walk_assignment_target_property_identifier(self, it);
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if let (BindingPattern::BindingIdentifier(id), Some(start)) =
            (&it.id, it.init.as_ref().and_then(starts))
        {
            self.given = Some((start, id.name.to_string()));
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_method_definition(&mut self, it: &MethodDefinition<'a>) {
        if let Some(name) = key_name(&it.key) {
            let name = match it.kind {
                MethodDefinitionKind::Get => format!("get {name}"),
                MethodDefinitionKind::Set => format!("set {name}"),
                _ => name,
            };
            self.given = Some((it.value.span.start, name));
            if it.kind == MethodDefinitionKind::Method && !it.r#static && !it.computed {
                self.method = Some(it.value.span.start);
            }
        }
        walk::walk_method_definition(self, it);
    }

    fn visit_property_definition(&mut self, it: &PropertyDefinition<'a>) {
        if let (Some(start), Some(name)) = (it.value.as_ref().and_then(starts), key_name(&it.key)) {
            self.given = Some((start, name));
        }
        walk::walk_property_definition(self, it);
    }

    fn visit_assignment_expression(&mut self, it: &AssignmentExpression<'a>) {
        if let Some(start) = starts(&it.right) {
            let name = match &it.left {
                AssignmentTarget::AssignmentTargetIdentifier(id) => Some(id.name.to_string()),
                AssignmentTarget::StaticMemberExpression(member) => {
                    Some(member.property.name.to_string())
                }
                _ => None,
            };
            if let Some(name) = name {
                self.given = Some((start, name));
            }
        }
        walk::walk_assignment_expression(self, it);
    }

    fn visit_return_statement(&mut self, it: &ReturnStatement<'a>) {
        if let Some(argument) = &it.argument {
            let name = match argument {
                Expression::FunctionExpression(function) => Some(match &function.id {
                    Some(id) => format!("return {}", id.name),
                    None => "return".to_owned(),
                }),
                Expression::ArrowFunctionExpression(_) => Some("return".to_owned()),
                _ => None,
            };
            if let (Some(start), Some(name)) = (starts(argument), name) {
                self.given = Some((start, name));
            }
        }
        walk::walk_return_statement(self, it);
    }

    fn visit_class(&mut self, it: &Class<'a>) {
        let given = self.given_to(it.span.start);
        let name = it
            .id
            .as_ref()
            .map(|id| id.name.to_string())
            .or(given)
            .unwrap_or_else(|| "<class>".to_owned());
        self.around.push(name);
        walk::walk_class(self, it);
        self.around.pop();
    }

    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        let form = if it.is_declaration() {
            Form::Declaration
        } else {
            Form::Expression
        };
        if let (Form::Expression, Some(id)) = (form, &it.id) {
            self.own_name = Some(id.span.start);
        }
        let function = Found {
            start: it.span.start,
            end: it.span.end,
            scope: it.scope_id(),
            form,
            is_async: it.r#async,
            generator: it.generator,
            id: it.id.as_ref().map(|id| (id.span.start, id.span.end)),
            block: it
                .body
                .as_ref()
                .map(|body| (body.span.start, body.span.end)),
            argument: one_plain(&it.params),
            name: None,
            path: String::new(),
            depth: 0,
            of_a_class: false,
        };
        let own = it.id.as_ref().map(|id| id.name.to_string());
        let added = self.function(function, own);
        walk::walk_function(self, it, flags);
        self.depth -= 1;
        if added {
            self.around.pop();
        }
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        let function = Found {
            start: it.span.start,
            end: it.span.end,
            scope: it.scope_id(),
            form: Form::Arrow,
            is_async: it.r#async,
            generator: false,
            id: None,
            block: match &it.body {
                ArrowFunctionBody::FunctionBody(body) => Some((body.span.start, body.span.end)),
                _ => None,
            },
            argument: one_plain(&it.params),
            name: None,
            path: String::new(),
            depth: 0,
            of_a_class: false,
        };
        let added = self.function(function, None);
        walk::walk_arrow_function_expression(self, it);
        self.depth -= 1;
        if added {
            self.around.pop();
        }
    }
}
