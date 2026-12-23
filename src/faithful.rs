//! **The text the store is sent means what the author wrote** (ledger #5237).
//!
//! [`crate::sparql::bind`] substitutes parameters into the parsed algebra and sends the
//! store what spargebra prints from it. spargebra 0.4.9's printer
//! (`impl Display for GraphPattern` and `SparqlGraphRootPattern` in its `src/algebra.rs`)
//! does not always print what it was given. Compared arm by arm with the SPARQL 1.1
//! grammar, these are the places where it writes a child without the braces the grammar
//! needs, and what the store then reads instead:
//!
//! | Printed as | A child of this shape | Is read as |
//! |---|---|---|
//! | `Join`: `{left} {right}` | a `Filter` on the left | the FILTER of the whole group |
//! | `Join`: `{left} {right}` | a `Join` on the right with an `OPTIONAL`, `MINUS`, `BIND` or `FILTER` in it | joined in a different order, or the FILTER widened |
//! | `LeftJoin`, `Minus`, `Extend`: `{left} …` | a `Filter` on the left | a FILTER over the OPTIONAL, MINUS or BIND too |
//! | `LeftJoin`: `OPTIONAL {{ {right} }}` | a `Filter` that is the whole right | the OPTIONAL's join condition, which sees the left's variables |
//! | a sub-select: one `SELECT` for a chain of modifiers | a sub-select's DISTINCT, REDUCED, ORDER BY, LIMIT, OFFSET or projection directly under another select's | modifiers of the outer select |
//! | a select's `(expr AS ?x)`, folded only when no folded expression uses `?x` | an `Extend` it writes as a `BIND` over a filtered child | a FILTER over the BIND too |
//! | `Add`, `Subtract`, `Multiply`, `Divide`: `{a} op {b}`; `+{e}`, `-{e}`, `!{e}` | an operand that binds more loosely (or equally, on the right) | `(?v + ?w) / 2` as `?v + ?w / 2`, `10 - (?v - 1)` as `10 - ?v - 1` |
//! | an update's `WITH <g>` (`using.named: None`): `USING <g>` | any `GRAPH` block in the `WHERE` | no named graph at all |
//!
//! The other arms brace what they hold (`UNION`, `GRAPH`, `MINUS {…}`, `EXISTS {…}`,
//! `SERVICE`, a group's `WHERE {…}`), and a `BIND` or `OPTIONAL` on the left of a join
//! already reads as written (the grammar is left-associative).
//!
//! [`repair`] rewrites the algebra so the printer brackets each of those: joins are made
//! left-deep (join is associative, so a `Join` is never the right of one), and a child the
//! printer would leave bare is replaced by `Join { left: Bgp [], right: child }`, the join of
//! the empty group (the identity of join), which the printer writes in braces. It recurses
//! through every pattern, including those inside `EXISTS`, `GRAPH`, `UNION`, `MINUS`,
//! `OPTIONAL`, `SERVICE` and sub-selects, at any depth.
//!
//! [`faithful`] is the net below it: the printed text is parsed again and compared with the
//! algebra it was printed from, after [`normalize`] on both. A difference refuses the run.
//!
//! ★ **Bounded**: both walks recurse once per algebra node, as the parser that built the
//! algebra did, so they run on the stack [`crate::limits::on_sparql_stack`] already sized for
//! the text; [`repair`] adds at most two nodes for each node it visits.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use spargebra::algebra::{AggregateExpression, Expression, GraphPattern, OrderExpression};
use spargebra::term::Variable;
use spargebra::{GraphUpdateOperation, Query, Update};

// ---------------------------------------------------------------------------------------
// The repair
// ---------------------------------------------------------------------------------------

/// Rewrite `query` so spargebra prints what it means.
pub(crate) fn repair_query(query: &mut Query) {
    match query {
        Query::Select { pattern, .. }
        | Query::Ask { pattern, .. }
        | Query::Construct { pattern, .. }
        | Query::Describe { pattern, .. } => chain(pattern),
    }
}

/// `WITH <g>` parses as a dataset whose default graph is `<g>` and whose named graphs are
/// left open (`named: None`, every named graph). The printer writes it as `USING <g>`, which
/// reads back as NO named graph, so a `GRAPH <g> { … }` inside the WHERE (a `FILTER NOT
/// EXISTS` that protects a row, say) matched nothing and the update deleted too much. Call
/// this before the intended algebra is taken, so the repair and the net both see it.
///
/// Pinning the named graphs to the default graph is exact here: an update script names one
/// graph, which the store's scoped door makes its whole dataset.
pub(crate) fn pin_with(update: &mut Update) {
    for operation in &mut update.operations {
        if let GraphUpdateOperation::DeleteInsert {
            using: Some(dataset),
            ..
        } = operation
        {
            if dataset.named.is_none() {
                dataset.named = Some(dataset.default.clone());
            }
        }
    }
}

/// Rewrite `update` so spargebra prints what it means.
pub(crate) fn repair_update(update: &mut Update) {
    for operation in &mut update.operations {
        if let GraphUpdateOperation::DeleteInsert { pattern, .. } = operation {
            chain(pattern);
        }
    }
}

/// `Join { left: Bgp [], right: p }`: `p` in braces, meaning what `p` means.
fn brace(p: &mut GraphPattern) {
    let taken = std::mem::take(p);
    *p = GraphPattern::Join {
        left: Box::new(GraphPattern::default()),
        right: Box::new(taken),
    };
}

/// Where in a select the printer folds a modifier: `LIMIT/OFFSET`, then `DISTINCT` or
/// `REDUCED`, then the projection, then `ORDER BY`, then the projected expressions. That is
/// the order the parser builds them in; anything else is a sub-select's.
///
/// The printer folds an `Extend` into the projection only when its variable is projected
/// and no expression it has already folded (`folded`, the names in their printed text)
/// uses that variable; otherwise it writes a `BIND` in the `WHERE`, so here it is a pattern
/// too.
fn phase(p: &GraphPattern, projected: &[Variable], folded: &HashSet<String>) -> Option<u8> {
    match p {
        GraphPattern::Slice { .. } => Some(0),
        GraphPattern::Distinct { .. } | GraphPattern::Reduced { .. } => Some(1),
        GraphPattern::Project { .. } => Some(2),
        GraphPattern::OrderBy { .. } => Some(3),
        GraphPattern::Extend { variable, .. }
            if projected.contains(variable) && !folded.contains(variable.as_str()) =>
        {
            Some(4)
        }
        _ => None,
    }
}

/// A character that can continue a variable's name (SPARQL's `VARNAME`, generously).
fn name_char(c: char) -> bool {
    c.is_alphanumeric()
        || c == '_'
        || c == '\u{b7}'
        || ('\u{300}'..='\u{36f}').contains(&c)
        || ('\u{203f}'..='\u{2040}').contains(&c)
}

/// Every name a printed expression `text` writes as `?name`, a whole token.
///
/// Text rather than the algebra, because the printer decides on every variable an
/// expression uses, those inside an `EXISTS` included, and its walk is private. A string
/// literal or IRI that holds `?name` adds a name: then the repair braces more, or the
/// normal form keeps more in order, than it needs to, which is never a wrong answer.
/// One pass over the text.
fn names(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices('?').filter_map(|(at, _)| {
        let rest = &text[at + 1..];
        let end = rest.find(|c: char| !name_char(c)).unwrap_or(rest.len());
        (end > 0).then(|| &rest[..end])
    })
}

/// A pattern the printer writes as one `SELECT`: the root of a query or an update's
/// `WHERE`, and every modifier it reaches elsewhere (which it writes as `{ SELECT … }`).
fn chain(p: &mut GraphPattern) {
    let mut last: Option<u8> = None;
    let mut projected: Vec<Variable> = Vec::new();
    let mut folded: HashSet<String> = HashSet::new();
    let mut current = p;
    loop {
        let Some(now) = phase(current, &projected, &folded) else {
            pattern(current);
            return;
        };
        if last.is_some_and(|last| now < last || (now == last && now != 4)) {
            // Folding this one would make it the outer select's: keep it a sub-select.
            brace(current);
            pattern(current);
            return;
        }
        last = Some(now);
        current = match current {
            GraphPattern::Slice { inner, .. }
            | GraphPattern::Distinct { inner }
            | GraphPattern::Reduced { inner } => inner,
            GraphPattern::Project { inner, variables } => {
                projected.clone_from(variables);
                inner
            }
            GraphPattern::OrderBy { inner, expression } => {
                for e in expression {
                    match e {
                        OrderExpression::Asc(e) | OrderExpression::Desc(e) => expr(e),
                    }
                }
                inner
            }
            GraphPattern::Extend {
                inner, expression, ..
            } => {
                expr(expression);
                folded.extend(names(&expression.to_string()).map(str::to_string));
                inner
            }
            _ => unreachable!("phase() answered for this node"),
        };
    }
}

/// The printer writes a `Filter` bare, so on the left of anything its FILTER would scope
/// over the whole group.
fn brace_left(p: &mut GraphPattern) {
    if matches!(p, GraphPattern::Filter { .. }) {
        brace(p);
    }
}

fn pattern(p: &mut GraphPattern) {
    match p {
        GraphPattern::Bgp { .. } | GraphPattern::Path { .. } | GraphPattern::Values { .. } => {}
        GraphPattern::Join { .. } => {
            // Left-deep: `a b c` reads as ((a b) c), and a `Join` on the right is printed
            // bare, so it would re-associate whatever OPTIONAL or FILTER it holds.
            let mut operands = Vec::new();
            let mut stack = vec![std::mem::take(p)];
            while let Some(next) = stack.pop() {
                match next {
                    GraphPattern::Join { left, right } => {
                        stack.push(*right);
                        stack.push(*left);
                    }
                    other => operands.push(other),
                }
            }
            let mut operands = operands.into_iter();
            let mut joined = operands.next().unwrap_or_default();
            pattern(&mut joined);
            brace_left(&mut joined);
            for mut right in operands {
                // A right that is a Filter, LeftJoin, Minus or Extend the printer braces;
                // every other kind (no Join is left) is braced or atomic by itself.
                pattern(&mut right);
                joined = GraphPattern::Join {
                    left: Box::new(joined),
                    right: Box::new(right),
                };
            }
            *p = joined;
        }
        GraphPattern::LeftJoin {
            left,
            right,
            expression,
        } => {
            pattern(left);
            pattern(right);
            if let Some(e) = expression {
                expr(e);
            }
            brace_left(left);
            // `OPTIONAL { r FILTER(f) }` IS the join condition `f`; a filter of `r` alone
            // needs its own group.
            if matches!(**right, GraphPattern::Filter { .. }) {
                brace(right);
            }
        }
        GraphPattern::Minus { left, right } => {
            pattern(left);
            pattern(right);
            brace_left(left);
        }
        GraphPattern::Extend {
            inner, expression, ..
        } => {
            pattern(inner);
            expr(expression);
            brace_left(inner);
        }
        GraphPattern::Filter { expr: e, inner } => {
            expr(e);
            // Two FILTERs of one group are one conjunction: no braces needed.
            pattern(inner);
        }
        GraphPattern::Union { left, right } => {
            pattern(left);
            pattern(right);
        }
        GraphPattern::Graph { inner, .. } | GraphPattern::Service { inner, .. } => pattern(inner),
        GraphPattern::Group {
            inner, aggregates, ..
        } => {
            for (_, aggregate) in aggregates {
                if let AggregateExpression::FunctionCall { expr: e, .. } = aggregate {
                    expr(e);
                }
            }
            pattern(inner);
        }
        GraphPattern::Project { .. }
        | GraphPattern::Distinct { .. }
        | GraphPattern::Reduced { .. }
        | GraphPattern::Slice { .. }
        | GraphPattern::OrderBy { .. } => chain(p),
        // A kind this crate does not know (feature unification can add one): the net
        // below refuses it if it does not print faithfully.
        #[allow(unreachable_patterns)]
        _ => {}
    }
}

/// How tightly the printer's text of `e` binds, for the arithmetic it writes bare:
/// `+ -` 1, `* /` 2, a unary `+ - !` 3, anything printed whole (a term, a call, a
/// parenthesized comparison or connective, `NOT EXISTS`) 4.
fn binding(e: &Expression) -> u8 {
    match e {
        Expression::Add(..) | Expression::Subtract(..) => 1,
        Expression::Multiply(..) | Expression::Divide(..) => 2,
        Expression::Not(inner) if matches!(**inner, Expression::Exists(_)) => 4,
        Expression::UnaryPlus(_) | Expression::UnaryMinus(_) | Expression::Not(_) => 3,
        _ => 4,
    }
}

/// `COALESCE(e)`: `e` in parentheses, meaning what `e` means (an error stays an error, an
/// unbound stays unbound).
fn paren(e: &mut Expression) {
    let taken = std::mem::replace(e, Expression::Coalesce(Vec::new()));
    *e = Expression::Coalesce(vec![taken]);
}

/// Parenthesize `operand` if it binds more loosely than `at` (or as loosely, on the
/// right, where the grammar is left-associative).
fn operand(operand: &mut Expression, at: u8, right: bool) {
    let level = binding(operand);
    if level < at || (right && level == at) {
        paren(operand);
    }
}

fn expr(e: &mut Expression) {
    match e {
        Expression::Exists(p) => pattern(p),
        Expression::Or(a, b)
        | Expression::And(a, b)
        | Expression::Equal(a, b)
        | Expression::SameTerm(a, b)
        | Expression::Greater(a, b)
        | Expression::GreaterOrEqual(a, b)
        | Expression::Less(a, b)
        | Expression::LessOrEqual(a, b) => {
            expr(a);
            expr(b);
        }
        // The printer writes these bare (`{a} + {b}`), so `(?v + ?w) / 2` would be sent as
        // `?v + ?w / 2` and `10 - (?v - 1)` as `10 - ?v - 1`.
        Expression::Add(a, b) | Expression::Subtract(a, b) => {
            expr(a);
            expr(b);
            operand(a, 1, false);
            operand(b, 1, true);
        }
        Expression::Multiply(a, b) | Expression::Divide(a, b) => {
            expr(a);
            expr(b);
            operand(a, 2, false);
            operand(b, 2, true);
        }
        Expression::In(a, list) => {
            expr(a);
            list.iter_mut().for_each(expr);
        }
        Expression::Not(a) if matches!(**a, Expression::Exists(_)) => expr(a),
        // `-{e}`, `!{e}`: the grammar's operand is a primary expression, so anything that
        // is not printed whole (another unary operator included) needs parentheses.
        Expression::UnaryPlus(a) | Expression::UnaryMinus(a) | Expression::Not(a) => {
            expr(a);
            operand(a, 4, false);
        }
        Expression::If(a, b, c) => {
            expr(a);
            expr(b);
            expr(c);
        }
        Expression::Coalesce(list) | Expression::FunctionCall(_, list) => {
            list.iter_mut().for_each(expr)
        }
        // Terms, `BOUND`, and a kind a feature can add (`sparql-12`'s triple terms and
        // functions): nothing below them is printed bare, and the net refuses whatever does
        // not print faithfully.
        #[allow(unreachable_patterns)]
        _ => {}
    }
}

// ---------------------------------------------------------------------------------------
// The net
// ---------------------------------------------------------------------------------------

/// Whether `printed`, parsed again, is `intended` up to [`normalize`].
pub(crate) fn same_query(intended: &Query, printed: &str) -> bool {
    let Ok(reparsed) = spargebra::SparqlParser::new().parse_query(printed) else {
        return false;
    };
    let mut a = intended.clone();
    let mut b = reparsed;
    for query in [&mut a, &mut b] {
        if let Query::Describe { pattern, .. } = query {
            describe_columns(pattern);
        }
    }
    normalize_query(&mut a);
    normalize_query(&mut b);
    if let (
        Query::Ask { pattern: x, .. }
        | Query::Construct { pattern: x, .. }
        | Query::Describe { pattern: x, .. },
        Query::Ask { pattern: y, .. }
        | Query::Construct { pattern: y, .. }
        | Query::Describe { pattern: y, .. },
    ) = (&a, &mut b)
    {
        star(x, y);
    }
    a == b
}

/// A DESCRIBE's columns are a set: it describes every resource bound in any of them, in no
/// order. The printer writes `DESCRIBE * WHERE { SELECT … }`, which reads back with the
/// columns in scope order, and an IRI it names is a column with a variable the parser makes
/// up. Sort the projections at its root, so only the set is compared.
fn describe_columns(p: &mut GraphPattern) {
    let mut current = p;
    loop {
        current = match current {
            GraphPattern::Project { inner, variables } => {
                variables.sort_by(|a, b| a.as_str().cmp(b.as_str()));
                inner
            }
            GraphPattern::Slice { inner, .. }
            | GraphPattern::Distinct { inner }
            | GraphPattern::Reduced { inner }
            | GraphPattern::OrderBy { inner, .. } => inner,
            _ => return,
        };
    }
}

/// The printer writes the `WHERE` of an ASK, CONSTRUCT, DESCRIBE or update as
/// `SELECT * WHERE { … }`, which parses with a projection of every variable in scope: the
/// identity. Drop that projection from `reparsed` where `intended` has none, below the
/// LIMIT/OFFSET and DISTINCT/REDUCED the printer writes around it.
fn star(intended: &GraphPattern, reparsed: &mut GraphPattern) {
    match (intended, reparsed) {
        (GraphPattern::Slice { inner: x, .. }, GraphPattern::Slice { inner: y, .. })
        | (GraphPattern::Distinct { inner: x }, GraphPattern::Distinct { inner: y })
        | (GraphPattern::Reduced { inner: x }, GraphPattern::Reduced { inner: y }) => star(x, y),
        (GraphPattern::Project { .. }, _) => {}
        (_, reparsed @ GraphPattern::Project { .. }) => {
            if let GraphPattern::Project { inner, .. } = std::mem::take(reparsed) {
                *reparsed = *inner;
            }
        }
        _ => {}
    }
}

/// Whether `printed`, parsed again, is `intended` up to [`normalize`].
pub(crate) fn same_update(intended: &Update, printed: &str) -> bool {
    let Ok(reparsed) = spargebra::SparqlParser::new().parse_update(printed) else {
        return false;
    };
    let mut a = intended.clone();
    let mut b = reparsed;
    if a.operations.len() != b.operations.len() {
        return false;
    }
    for update in [&mut a, &mut b] {
        for operation in &mut update.operations {
            if let GraphUpdateOperation::DeleteInsert { pattern, .. } = operation {
                normalize(pattern);
            }
        }
    }
    for (x, y) in a.operations.iter().zip(b.operations.iter_mut()) {
        if let (
            GraphUpdateOperation::DeleteInsert { pattern: x, .. },
            GraphUpdateOperation::DeleteInsert { pattern: y, .. },
        ) = (x, y)
        {
            star(x, y);
        }
    }
    a == b
}

fn normalize_query(query: &mut Query) {
    match query {
        Query::Select { pattern, .. }
        | Query::Ask { pattern, .. }
        | Query::Construct { pattern, .. }
        | Query::Describe { pattern, .. } => normalize(pattern),
    }
}

/// Erase the differences between two algebras that cannot change an answer:
///
/// - **how a group's joins are nested, and the empty group in one**: join is associative
///   and the empty group (one solution, no bindings) is its identity, so `a b c` read as
///   `(a b) c` or `a (b c)`, with or without `{}` joined in, has one answer. This is what
///   [`repair`]'s braces add.
/// - **the `SELECT *` around a `WHERE` that is not a SELECT's** (see [`star`]): projecting
///   every variable in scope is the identity.
/// - **a group written as its own sub-select** (see [`fold_group`]): its aggregates renamed
///   and projected, which is the same group.
/// - **a projection directly over one onto the same variables**: the same projection.
/// - **adjacent triple patterns in one BGP or two**: a BGP is the join of its triples (a
///   blank node cannot be shared between two BGPs, so splitting one changes no scope).
///
/// The order of a join's operands is kept, and nothing else is erased: a FILTER, OPTIONAL,
/// MINUS, BIND or modifier in a different place is a difference, and the run is refused.
fn normalize(p: &mut GraphPattern) {
    match p {
        GraphPattern::Join { .. } => {
            let mut operands: Vec<GraphPattern> = Vec::new();
            let mut stack = vec![std::mem::take(p)];
            while let Some(next) = stack.pop() {
                match next {
                    GraphPattern::Join { left, right } => {
                        stack.push(*right);
                        stack.push(*left);
                    }
                    mut other => {
                        normalize(&mut other);
                        match (operands.last_mut(), other) {
                            (_, GraphPattern::Bgp { patterns }) if patterns.is_empty() => {}
                            (
                                Some(GraphPattern::Bgp { patterns: before }),
                                GraphPattern::Bgp { patterns },
                            ) => before.extend(patterns),
                            (_, other) => operands.push(other),
                        }
                    }
                }
            }
            let mut operands = operands.into_iter();
            let mut joined = operands.next().unwrap_or_default();
            for right in operands {
                joined = GraphPattern::Join {
                    left: Box::new(joined),
                    right: Box::new(right),
                };
            }
            *p = joined;
        }
        GraphPattern::LeftJoin {
            left,
            right,
            expression,
        } => {
            normalize(left);
            normalize(right);
            if let Some(e) = expression {
                normalize_expr(e);
            }
        }
        GraphPattern::Minus { left, right } | GraphPattern::Union { left, right } => {
            normalize(left);
            normalize(right);
        }
        GraphPattern::Filter { expr: e, inner } => {
            normalize_expr(e);
            normalize(inner);
            // `{ { x FILTER(a) } FILTER(b) }` prints as `x FILTER(a) FILTER(b)`, which
            // parses as one FILTER(a && b). A row passes both filters exactly when it passes
            // their conjunction (`&&` is true only when both sides are, errors included), so
            // a Filter directly over a Filter is one, its conjuncts in order, inner first, as
            // the parser folds a group's FILTERs.
            if let GraphPattern::Filter {
                expr: below,
                inner: rest,
            } = &mut **inner
            {
                let below = std::mem::replace(below, Expression::Coalesce(Vec::new()));
                let rest = std::mem::take(&mut **rest);
                let outer = std::mem::replace(e, Expression::Coalesce(Vec::new()));
                *p = GraphPattern::Filter {
                    expr: Expression::And(Box::new(below), Box::new(outer)),
                    inner: Box::new(rest),
                };
            }
        }
        GraphPattern::Extend { .. } => extends(p),
        GraphPattern::OrderBy { inner, expression } => {
            for e in expression {
                match e {
                    OrderExpression::Asc(e) | OrderExpression::Desc(e) => normalize_expr(e),
                }
            }
            normalize(inner);
        }
        GraphPattern::Group {
            inner, aggregates, ..
        } => {
            for (_, aggregate) in aggregates {
                if let AggregateExpression::FunctionCall { expr: e, .. } = aggregate {
                    normalize_expr(e);
                }
            }
            normalize(inner);
        }
        GraphPattern::Project { inner, variables } => {
            normalize(inner);
            // Projecting onto the same variables twice is projecting once.
            if matches!(&**inner, GraphPattern::Project { variables: v, .. } if v == variables) {
                *p = std::mem::take(&mut **inner);
            }
            fold_group(p);
        }
        GraphPattern::Slice {
            inner,
            start: 0,
            length: None,
        } => {
            // `OFFSET 0` alone keeps every row in order: the printer does not write it.
            normalize(inner);
            *p = std::mem::take(&mut **inner);
        }
        GraphPattern::Graph { inner, .. }
        | GraphPattern::Service { inner, .. }
        | GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner }
        | GraphPattern::Slice { inner, .. } => normalize(inner),
        _ => {}
    }
}

/// A chain of `Extend`s (`BIND`s, or a select's `(expr AS ?x)`s), in a canonical order.
///
/// The printer writes a select's expressions in its projection's order, so the same
/// expressions can come back in another order. Two Extends depend on each other when one's
/// expression names the other's variable (an `EXISTS` pattern included: its names are in
/// its printed text too), or both bind the same variable; such a pair keeps its order. Any
/// other pair commutes: each computes its value from the same row either way.
///
/// The chain is then emitted innermost first in topological order, always taking the
/// smallest ready variable name, so independent Extends come out in one order whatever
/// order they came in. Each Extend's expression is printed once, and each dependency is an
/// edge to the nearest binder before and after it, so this is O(n log n) in the chain plus
/// the length of its printed text.
fn extends(p: &mut GraphPattern) {
    // Outer to inner, as the algebra nests them.
    let mut chain: Vec<(Variable, Expression)> = Vec::new();
    let mut rest = std::mem::take(p);
    while let GraphPattern::Extend {
        inner,
        variable,
        mut expression,
    } = rest
    {
        normalize_expr(&mut expression);
        chain.push((variable, expression));
        rest = *inner;
    }
    normalize(&mut rest);
    // Evaluation order: index 0 is the innermost.
    chain.reverse();
    let n = chain.len();
    let mut binders: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, (variable, _)) in chain.iter().enumerate() {
        binders.entry(variable.as_str()).or_default().push(i);
    }
    let mut after: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut before = vec![0_usize; n];
    let mut edge = |a: usize, b: usize, after: &mut Vec<Vec<usize>>| {
        let (from, to) = if a < b { (a, b) } else { (b, a) };
        after[from].push(to);
        before[to] += 1;
    };
    // Binding the same variable: in order (a chain of edges orders them all).
    for list in binders.values() {
        for pair in list.windows(2) {
            edge(pair[0], pair[1], &mut after);
        }
    }
    // Naming another's variable: an edge to its nearest binder on either side, which with
    // the binders' own chain orders this one against every binder.
    for (j, (_, expression)) in chain.iter().enumerate() {
        let text = expression.to_string();
        let mut seen: HashSet<&str> = HashSet::new();
        for name in names(&text) {
            if !seen.insert(name) {
                continue;
            }
            let Some(list) = binders.get(name) else {
                continue;
            };
            let at = list.partition_point(|&i| i < j);
            if at > 0 {
                edge(list[at - 1], j, &mut after);
            }
            if let Some(&k) = list[at..].iter().find(|&&k| k != j) {
                edge(j, k, &mut after);
            }
        }
    }
    let mut ready: BinaryHeap<Reverse<(&str, usize)>> = BinaryHeap::new();
    for (i, count) in before.iter().enumerate() {
        if *count == 0 {
            ready.push(Reverse((chain[i].0.as_str(), i)));
        }
    }
    let mut order: Vec<usize> = Vec::with_capacity(n);
    while let Some(Reverse((_, i))) = ready.pop() {
        order.push(i);
        for &k in &after[i] {
            before[k] -= 1;
            if before[k] == 0 {
                ready.push(Reverse((chain[k].0.as_str(), k)));
            }
        }
    }
    debug_assert_eq!(
        order.len(),
        n,
        "edges only point outward, so there is no cycle"
    );
    let mut slots: Vec<Option<(Variable, Expression)>> = chain.into_iter().map(Some).collect();
    for i in order {
        let Some((variable, expression)) = slots[i].take() else {
            continue;
        };
        rest = GraphPattern::Extend {
            inner: Box::new(rest),
            variable,
            expression,
        };
    }
    *p = rest;
}

/// The printer writes a `Group` as its own `{ SELECT (agg AS ?a) … ?k … WHERE { … } GROUP BY
/// ?k … }`, which parses as a projection of exactly those variables over `BIND(?a' AS ?a)`s
/// over the group with its aggregates named `?a'`: the same group, its aggregates renamed.
/// Fold that back into the group, and nothing else.
fn fold_group(p: &mut GraphPattern) {
    let GraphPattern::Project { inner, variables } = &*p else {
        return;
    };
    let mut renames: Vec<(&spargebra::term::Variable, &spargebra::term::Variable)> = Vec::new();
    let mut current: &GraphPattern = inner;
    while let GraphPattern::Extend {
        inner,
        variable,
        expression: Expression::Variable(from),
    } = current
    {
        renames.push((from, variable));
        current = inner;
    }
    let GraphPattern::Group {
        inner: grouped,
        variables: keys,
        aggregates,
    } = current
    else {
        return;
    };
    if renames.len() != aggregates.len() {
        return;
    }
    let mut renamed = Vec::with_capacity(aggregates.len());
    for (name, aggregate) in aggregates {
        let Some((_, to)) = renames.iter().find(|(from, _)| *from == name) else {
            return;
        };
        renamed.push(((*to).clone(), aggregate.clone()));
    }
    let expected: Vec<&spargebra::term::Variable> =
        renamed.iter().map(|(v, _)| v).chain(keys.iter()).collect();
    if variables.len() != expected.len() || !variables.iter().zip(&expected).all(|(a, b)| a == *b) {
        return;
    }
    *p = GraphPattern::Group {
        inner: grouped.clone(),
        variables: keys.clone(),
        aggregates: renamed,
    };
}

fn normalize_expr(e: &mut Expression) {
    match e {
        Expression::Exists(p) => normalize(p),
        Expression::Or(a, b)
        | Expression::And(a, b)
        | Expression::Equal(a, b)
        | Expression::SameTerm(a, b)
        | Expression::Greater(a, b)
        | Expression::GreaterOrEqual(a, b)
        | Expression::Less(a, b)
        | Expression::LessOrEqual(a, b)
        | Expression::Add(a, b)
        | Expression::Subtract(a, b)
        | Expression::Multiply(a, b)
        | Expression::Divide(a, b) => {
            normalize_expr(a);
            normalize_expr(b);
        }
        Expression::In(a, list) => {
            normalize_expr(a);
            list.iter_mut().for_each(normalize_expr);
        }
        Expression::UnaryPlus(a) | Expression::UnaryMinus(a) | Expression::Not(a) => {
            normalize_expr(a)
        }
        Expression::If(a, b, c) => {
            normalize_expr(a);
            normalize_expr(b);
            normalize_expr(c);
        }
        Expression::Coalesce(list) if list.len() == 1 => {
            // `COALESCE(e)` is `e`: the repair's parentheses (see `paren`).
            let mut only = list.pop().unwrap_or(Expression::Coalesce(Vec::new()));
            normalize_expr(&mut only);
            *e = only;
        }
        Expression::Coalesce(list) | Expression::FunctionCall(_, list) => {
            list.iter_mut().for_each(normalize_expr)
        }
        // Terms, `BOUND`, and a kind a feature can add: nothing in them for `normalize` to
        // erase, so they are compared as they are.
        #[allow(unreachable_patterns)]
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(text: &str) -> Query {
        spargebra::SparqlParser::new().parse_query(text).unwrap()
    }

    fn update(text: &str) -> Update {
        spargebra::SparqlParser::new().parse_update(text).unwrap()
    }

    /// The normal form of the `WHERE` of `SELECT * WHERE { ?s ?p ?o <binds> }`.
    fn normal(binds: &str) -> GraphPattern {
        let Query::Select { mut pattern, .. } =
            query(&format!("SELECT * WHERE {{ ?s ?p ?o {binds} }}"))
        else {
            unreachable!()
        };
        normalize(&mut pattern);
        pattern
    }

    #[test]
    fn independent_extends_normalize_to_one_order_whatever_order_they_came_in() {
        let ways = [
            "BIND(1 AS ?b) BIND(2 AS ?a) BIND(?a AS ?c) BIND(EXISTS { ?s ?p ?d } AS ?e)",
            "BIND(2 AS ?a) BIND(1 AS ?b) BIND(EXISTS { ?s ?p ?d } AS ?e) BIND(?a AS ?c)",
            "BIND(EXISTS { ?s ?p ?d } AS ?e) BIND(2 AS ?a) BIND(?a AS ?c) BIND(1 AS ?b)",
        ];
        let first = normal(ways[0]);
        for way in &ways[1..] {
            assert_eq!(normal(way), first, "{way}");
        }
    }

    #[test]
    fn dependent_extends_keep_their_order() {
        for (one, other) in [
            // One names the other's variable.
            (
                "BIND(1 AS ?x) BIND(?x AS ?b)",
                "BIND(?x AS ?b) BIND(1 AS ?x)",
            ),
            // An EXISTS pattern names it.
            (
                "BIND(1 AS ?a) BIND(EXISTS { ?s ?p ?a } AS ?z)",
                "BIND(EXISTS { ?s ?p ?a } AS ?z) BIND(1 AS ?a)",
            ),
            // Through a binder further away: ?c names ?a, which is bound outside ?m.
            (
                "BIND(1 AS ?m) BIND(?a AS ?c) BIND(2 AS ?a)",
                "BIND(1 AS ?m) BIND(2 AS ?a) BIND(?a AS ?c)",
            ),
        ] {
            assert_ne!(normal(one), normal(other), "{one} | {other}");
        }
    }

    #[test]
    fn names_reads_whole_tokens_in_one_pass() {
        let found: Vec<&str> = names("?a + ?ab * ?a_b + STR(?é) + \"?q\"").collect();
        assert_eq!(found, ["a", "ab", "a_b", "é", "q"]);
    }

    #[test]
    fn the_net_tells_a_different_filter_limit_or_graph() {
        let intended =
            query("SELECT ?s WHERE { GRAPH <urn:g> { ?s <urn:v> ?v FILTER(?v > 1) } } LIMIT 2");
        assert!(same_query(&intended, &intended.to_string()));
        for printed in [
            "SELECT ?s WHERE { GRAPH <urn:g> { ?s <urn:v> ?v FILTER(?v > 2) } } LIMIT 2",
            "SELECT ?s WHERE { GRAPH <urn:g> { ?s <urn:v> ?v } } LIMIT 2",
            "SELECT ?s WHERE { GRAPH <urn:g> { ?s <urn:v> ?v FILTER(?v > 1) } } LIMIT 3",
            "SELECT ?s WHERE { GRAPH <urn:g> { ?s <urn:v> ?v FILTER(?v > 1) } }",
            "SELECT ?s WHERE { GRAPH <urn:h> { ?s <urn:v> ?v FILTER(?v > 1) } } LIMIT 2",
            "SELECT ?s WHERE { { GRAPH <urn:g> { ?s <urn:v> ?v } } FILTER(?v > 1) } LIMIT 2",
            "not SPARQL",
        ] {
            assert!(!same_query(&intended, printed), "{printed}");
        }

        let intended = update(
            "DELETE { GRAPH <urn:g> { ?s <urn:v> ?v } } WHERE { GRAPH <urn:g> { ?s <urn:v> ?v FILTER(?v > 1) } }",
        );
        assert!(same_update(&intended, &intended.to_string()));
        for printed in [
            "DELETE { GRAPH <urn:g> { ?s <urn:v> ?v } } WHERE { GRAPH <urn:g> { ?s <urn:v> ?v FILTER(?v > 2) } }",
            "DELETE { GRAPH <urn:g> { ?s <urn:v> ?v } } WHERE { GRAPH <urn:g> { ?s <urn:v> ?v } }",
            "DELETE { GRAPH <urn:g> { ?s <urn:v> ?v } } WHERE { GRAPH <urn:h> { ?s <urn:v> ?v FILTER(?v > 1) } }",
            "DELETE { GRAPH <urn:h> { ?s <urn:v> ?v } } WHERE { GRAPH <urn:g> { ?s <urn:v> ?v FILTER(?v > 1) } }",
        ] {
            assert!(!same_update(&intended, printed), "{printed}");
        }
    }

    #[test]
    fn the_net_ignores_only_what_cannot_change_an_answer() {
        let intended =
            query("SELECT ?s WHERE { { ?s <urn:v> ?v FILTER(?v > 0) } FILTER(?v < 3) } OFFSET 0");
        assert!(same_query(
            &intended,
            "SELECT ?s WHERE { ?s <urn:v> ?v FILTER(?v > 0) FILTER(?v < 3) }"
        ));
        let intended = query("SELECT ?s WHERE { ?s <urn:v> ?v FILTER((?v + 1) / 2 > 1) }");
        assert!(same_query(
            &intended,
            "SELECT ?s WHERE { ?s <urn:v> ?v FILTER(COALESCE(?v + 1) / 2 > 1) }"
        ));
        assert!(!same_query(
            &intended,
            "SELECT ?s WHERE { ?s <urn:v> ?v FILTER(?v + 1 / 2 > 1) }"
        ));
    }

    #[test]
    fn the_repair_parenthesizes_arithmetic() {
        let mut q = query("SELECT ?n WHERE { ?s <urn:v> ?v BIND(10 - (?v - 1) AS ?n) }");
        let intended = q.clone();
        repair_query(&mut q);
        let text = q.to_string();
        assert!(text.contains("integer> - COALESCE(?v - "), "{text}");
        assert!(same_query(&intended, &text));
    }
}
