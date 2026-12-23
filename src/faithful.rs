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

use spargebra::algebra::{AggregateExpression, Expression, GraphPattern, OrderExpression};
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
fn phase(p: &GraphPattern, projected: &[spargebra::term::Variable]) -> Option<u8> {
    match p {
        GraphPattern::Slice { .. } => Some(0),
        GraphPattern::Distinct { .. } | GraphPattern::Reduced { .. } => Some(1),
        GraphPattern::Project { .. } => Some(2),
        GraphPattern::OrderBy { .. } => Some(3),
        GraphPattern::Extend { variable, .. } if projected.contains(variable) => Some(4),
        _ => None,
    }
}

/// A pattern the printer writes as one `SELECT`: the root of a query or an update's
/// `WHERE`, and every modifier it reaches elsewhere (which it writes as `{ SELECT … }`).
fn chain(p: &mut GraphPattern) {
    let mut last: Option<u8> = None;
    let mut projected: Vec<spargebra::term::Variable> = Vec::new();
    let mut current = p;
    loop {
        let Some(now) = phase(current, &projected) else {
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
        | Expression::LessOrEqual(a, b)
        | Expression::Add(a, b)
        | Expression::Subtract(a, b)
        | Expression::Multiply(a, b)
        | Expression::Divide(a, b) => {
            expr(a);
            expr(b);
        }
        Expression::In(a, list) => {
            expr(a);
            list.iter_mut().for_each(expr);
        }
        Expression::UnaryPlus(a) | Expression::UnaryMinus(a) | Expression::Not(a) => expr(a),
        Expression::If(a, b, c) => {
            expr(a);
            expr(b);
            expr(c);
        }
        Expression::Coalesce(list) | Expression::FunctionCall(_, list) => {
            list.iter_mut().for_each(expr)
        }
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
        }
        GraphPattern::Extend {
            inner, expression, ..
        } => {
            normalize_expr(expression);
            normalize(inner);
        }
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
        GraphPattern::Graph { inner, .. }
        | GraphPattern::Service { inner, .. }
        | GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner }
        | GraphPattern::Slice { inner, .. } => normalize(inner),
        _ => {}
    }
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
        Expression::Coalesce(list) | Expression::FunctionCall(_, list) => {
            list.iter_mut().for_each(normalize_expr)
        }
        #[allow(unreachable_patterns)]
        _ => {}
    }
}
