//! [`ikigai_script::sparql::print_query`], for a caller that changes a query's algebra and needs
//! text again (ledger #5238): the text gives the answer the algebra gives, or it is refused.

use ikigai_core::Error;
use ikigai_script::limits;
use ikigai_script::sparql::print_query;
use oxigraph::sparql::{QueryResults, SparqlEvaluator};
use oxigraph::store::Store;
use spargebra::algebra::{Expression, GraphPattern};
use spargebra::term::{Literal, Variable};
use spargebra::{Query, SparqlParser};

const DATA: &str = "INSERT DATA { <urn:a> <urn:v> 1 . <urn:b> <urn:v> 2 . <urn:c> <urn:v> 3 .
  GRAPH <urn:g> { <urn:d> <urn:v> 9 } }";

fn rows(query: &str) -> Vec<String> {
    let store = Store::new().unwrap();
    SparqlEvaluator::new()
        .parse_update(DATA)
        .unwrap()
        .on_store(&store)
        .execute()
        .unwrap();
    let QueryResults::Solutions(solutions) = SparqlEvaluator::new()
        .parse_query(query)
        .unwrap()
        .on_store(&store)
        .execute()
        .unwrap()
    else {
        panic!("not a SELECT: {query}")
    };
    let mut rows: Vec<String> = solutions
        .map(|s| {
            let s = s.unwrap();
            let mut row: Vec<String> = s.iter().map(|(k, v)| format!("{k}={v}")).collect();
            row.sort();
            row.join(" ")
        })
        .collect();
    rows.sort();
    rows
}

/// `text` under `LIMIT rows`, as ikigai-nl's draft check does it.
fn under_limit(text: &str, rows: usize) -> ikigai_core::Result<String> {
    limits::check_sparql(text, "content")?;
    limits::on_sparql_stack(text, || {
        let mut query = SparqlParser::new().parse_query(text).unwrap();
        if let Query::Select { pattern, .. } = &mut query {
            let inner = Box::new(std::mem::take(pattern));
            *pattern = GraphPattern::Slice {
                inner,
                start: 0,
                length: Some(rows),
            };
        }
        print_query(&query)
    })
}

/// Each text means something else when spargebra 0.4.9 alone prints it (the control), and
/// answers as written when `print_query` does.
#[test]
fn a_query_given_a_limit_keeps_its_meaning() {
    for text in [
        "SELECT ?s ?x WHERE { { VALUES ?s { 1 } FILTER(!BOUND(?x)) } VALUES ?x { 2 } }",
        "SELECT ?s WHERE { ?s <urn:v> ?v FILTER(10 - (?v - 1) < 9) }",
        "SELECT ?s WHERE { ?s <urn:v> ?v FILTER((?v + 1) / 2 < 2) }",
    ] {
        let written = rows(text);
        let misprinted = SparqlParser::new().parse_query(text).unwrap().to_string();
        assert_ne!(rows(&misprinted), written, "not a misprint: {text}");
        let printed = under_limit(text, 100).unwrap();
        assert_eq!(rows(&printed), written, "{printed}");
        assert_eq!(rows(&under_limit(text, 1).unwrap()).len(), 1, "{text}");
    }
}

/// Unlike `bind`, which hands the dataset to the store's door, this keeps the clauses.
#[test]
fn dataset_clauses_are_kept() {
    let text = "SELECT ?s FROM <urn:g> WHERE { ?s <urn:v> ?v }";
    let query = SparqlParser::new().parse_query(text).unwrap();
    let printed = print_query(&query).unwrap();
    assert!(printed.contains("FROM <urn:g>"), "{printed}");
    assert_eq!(rows(&printed), ["?s=<urn:d>"], "{printed}");
}

/// An algebra no SPARQL text says: a BIND of a variable the group already binds.
#[test]
fn an_algebra_sparql_cannot_say_is_refused() {
    let mut query = SparqlParser::new()
        .parse_query("SELECT ?v WHERE { ?s <urn:v> ?v }")
        .unwrap();
    let Query::Select { pattern, .. } = &mut query else {
        unreachable!()
    };
    let GraphPattern::Project { inner, .. } = pattern else {
        unreachable!()
    };
    **inner = GraphPattern::Extend {
        inner: Box::new(std::mem::take(&mut **inner)),
        variable: Variable::new("v").unwrap(),
        expression: Expression::Literal(Literal::from(1)),
    };
    match print_query(&query) {
        Err(Error::InvalidArgument { name, detail }) => {
            assert_eq!(name, "content");
            assert!(detail.contains("nothing was run"), "{detail}");
        }
        other => panic!("not refused: {other:?}"),
    }
}

/// The text can nest deeper than its source; past the bound it is refused, never parsed.
#[test]
fn a_text_past_the_bound_is_refused() {
    let text = format!(
        "SELECT ?s WHERE {{ ?s <urn:v> ?v FILTER({}) }}",
        vec!["?v = 1"; 4_000].join(" || ")
    );
    let refused = under_limit(&text, 5);
    assert!(
        matches!(&refused, Err(Error::InvalidArgument { name, .. }) if name == "content"),
        "{refused:?}"
    );
}
