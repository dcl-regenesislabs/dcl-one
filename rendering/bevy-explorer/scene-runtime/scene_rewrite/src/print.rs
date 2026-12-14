//! What a function is, whatever its names are: its text with each name replaced by what
//! kind of name it is and how many of that kind came before it.
//!
//! A minifier renames what a function declares and what it uses of the script around it,
//! and nothing else: not a property, not a string, not a name bound to nothing in the
//! script. So a function prints the same before and after, given text in one style
//! (`read::read` with `reprint`).

use std::collections::HashMap;

use oxc::syntax::symbol::SymbolId;

use crate::read::{Bound, Form, Found, Read};

pub struct Print {
    pub text: String,
    /// what the function uses of the script around it, in the order it first uses them
    pub free: Vec<String>,
    /// of each of those, whether it is declared at the top of the script
    pub free_at_the_top: Vec<bool>,
    /// what the function declares, itself or in a function inside it, in the order it first
    /// names them
    pub inside: Vec<String>,
    /// names bound to nothing in the script
    pub unbound: Vec<String>,
}

// around a name's replacement: neither is written in code outside a string
pub const OPEN: char = '\u{1}';
pub const CLOSE: char = '\u{2}';

pub fn print(read: &Read, text: &str, function: &Found) -> Print {
    let mut out = String::with_capacity((function.end - function.start) as usize + 8);
    out.push(match function.form {
        Form::Declaration => 'D',
        Form::Expression => 'E',
        Form::Arrow => 'A',
    });
    if function.is_async {
        out.push('a');
    }
    if function.generator {
        out.push('*');
    }
    out.push(CLOSE);

    let mut inside: HashMap<SymbolId, usize> = HashMap::new();
    let mut declared = Vec::new();
    let mut outside: HashMap<SymbolId, usize> = HashMap::new();
    let mut free = Vec::new();
    let mut free_at_the_top = Vec::new();
    let mut unbound: Vec<String> = Vec::new();
    let mut at = function.start;
    for name in read.names_in(function) {
        out.push_str(&text[at as usize..name.start as usize]);
        at = name.end;
        let written = &text[name.start as usize..name.end as usize];
        let own = function.id.is_some_and(|(start, _)| start == name.start);
        if own || name.own_name {
            // `function name(` and `function(` are one
            let kept = out.trim_end_matches(' ').len();
            out.truncate(kept);
            continue;
        }
        if name.shorthand {
            out.push_str(written);
            out.push(':');
        }
        match name.bound {
            Bound::To(symbol) if read.inside(symbol, function) => {
                let next = inside.len();
                let index = *inside.entry(symbol).or_insert_with(|| {
                    declared.push(written.to_owned());
                    next
                });
                out.push_str(&format!("{OPEN}L{index}{CLOSE}"));
            }
            Bound::To(symbol) => {
                let next = outside.len();
                let index = *outside.entry(symbol).or_insert_with(|| {
                    free.push(written.to_owned());
                    free_at_the_top.push(read.at_the_top(symbol));
                    next
                });
                out.push_str(&format!("{OPEN}F{index}{CLOSE}"));
            }
            Bound::Nothing => {
                if !unbound.iter().any(|name| name == written) {
                    unbound.push(written.to_owned());
                }
                out.push_str(written);
            }
            Bound::Label => out.push_str(&format!("{OPEN}@{CLOSE}")),
        }
    }
    out.push_str(&text[at as usize..function.end as usize]);
    Print {
        text: out,
        free,
        free_at_the_top,
        inside: declared,
        unbound,
    }
}

#[cfg(test)]
mod tests {
    use crate::read::read;

    /// The prints of a script's functions, in the order they are written.
    fn prints(text: &str) -> Vec<super::Print> {
        let (_, reprinted) = read(text, true).unwrap();
        let reprinted = reprinted.unwrap();
        let (plain, _) = read(&reprinted, false).unwrap();
        plain
            .functions
            .iter()
            .map(|function| super::print(&plain, &reprinted, function))
            .collect()
    }

    fn first(text: &str) -> String {
        prints(text).remove(0).text
    }

    #[test]
    fn a_function_is_the_same_whatever_its_names_are() {
        let kept = "var count = 0, step = 2;
            function advance(amount, times) {
                for (let index = 0; index < times; index++) { count += amount * step; }
                return count;
            }";
        let minified = "var e=0,t=2;function n(r,o){for(let i=0;i<o;i++)e+=r*t;return e}";
        // the minifier takes the brackets off a block of one statement: not a renaming
        assert_ne!(first(kept), first(minified));
        let kept = kept.replace("{ count += amount * step; }", "count += amount * step;");
        assert_eq!(first(&kept), first(minified));
        assert_eq!(prints(&kept)[0].free, ["count", "step"]);
        assert_eq!(prints(minified)[0].free, ["e", "t"]);
    }

    #[test]
    fn spacing_brackets_and_how_a_literal_is_written_do_not_tell() {
        assert_eq!(
            first("function f(a) { return (a + 1) * 0x10 + 'x'.length; }"),
            first("function f(a){return(a+1)*16+\"x\".length}")
        );
        assert_eq!(
            first("var f = (a) => ((b) => a + b);"),
            first("var f=a=>b=>a+b")
        );
    }

    #[test]
    fn a_property_written_once_is_the_property_and_its_value() {
        assert_eq!(
            first("function f(engine) { return { engine, other: 1 }; }"),
            first("function f(e){return{engine:e,other:1}}")
        );
        assert_eq!(
            first("function f({ engine, schema = 1 }) { return engine + schema; }"),
            first("function f({engine:e,schema:t=1}){return e+t}")
        );
        assert_eq!(
            first("function f(o) { var engine, schema; ({ engine, schema = 1 } = o); return engine + schema; }"),
            first("function f(o){var e,t;({engine:e,schema:t=1}=o);return e+t}")
        );
        // and a property is not a name: this is another function
        assert_ne!(
            first("function f(e) { return { engine: e }; }"),
            first("function f(e) { return { motor: e }; }")
        );
    }

    #[test]
    fn a_label_is_any_label() {
        assert_eq!(
            first("function f(a) { outer: for (;;) for (;;) if (a) break outer; }"),
            first("function f(e){t:for(;;)for(;;)if(e)break t}")
        );
    }

    #[test]
    fn a_function_expression_has_a_name_or_has_none() {
        assert_eq!(
            first("var f = function named(a) { return a; };"),
            first("var f=function(e){return e}")
        );
        // one that calls itself by its name keeps the name
        assert_eq!(
            first("var f = function named(a) { return named(a - 1); };"),
            first("var f=function t(e){return t(e-1)}")
        );
        assert_ne!(
            first("function f(a) { return a; }"),
            first("var f = function (a) { return a; };")
        );
    }

    #[test]
    fn what_a_name_is_bound_to_tells() {
        // the script's own, something given to every script, the function's own
        let own = first("var x; function f() { return x; }");
        let given = first("function f() { return x; }");
        let inside = first("function f() { var x; return x; }");
        assert_ne!(own, given);
        assert_ne!(own, inside);
        // a name given to every script is not renamed, so it is part of the function
        assert_ne!(given, first("function f() { return y; }"));
        // which of the script's own is which tells too
        assert_ne!(
            first("var a, b; function f() { return a + b + a; }"),
            first("var a, b; function f() { return a + b + b; }")
        );
        // a function inside is printed with what it takes from the one around it as taken
        let inner = &prints("function f(a) { return function () { return a; }; }")[1];
        assert_eq!(inner.free, ["a"]);
    }

    #[test]
    fn what_kind_of_function_tells() {
        let all = prints(
            "var o = { a(x) { return x; }, async b(x) { return x; }, *c(x) { return x; } };",
        );
        assert_ne!(all[0].text, all[1].text);
        assert_ne!(all[0].text, all[2].text);
        assert_ne!(all[1].text, all[2].text);
    }
}
