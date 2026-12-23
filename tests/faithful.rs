//! The text a script sends the store means what its author wrote (ledger #5237).
//!
//! `bind` serializes the parsed algebra with spargebra, and spargebra 0.4.9 drops the braces
//! of a group on the left of a join (and makes the FILTER of an OPTIONAL's group its join
//! condition, and folds a sub-select's modifiers into the select around it). Each test here
//! publishes a script, runs it through the store's doors, and compares the answer with what
//! oxigraph gives for the SAME text with no ikigai layer: the author's meaning.

mod common;

use common::*;
use ikigai_core::{Capability, Verb};
use oxigraph::model::Term;
use oxigraph::sparql::{QueryResults, SparqlEvaluator};
use oxigraph::store::Store;

const DATA: &str = r#"INSERT DATA { GRAPH <urn:g> {
  <urn:a> a <urn:T> ; <urn:keep> true ; <urn:v> 1 .
  <urn:b> a <urn:T> ; <urn:v> 2 .
  <urn:c> <urn:v> 3 ; <urn:w> 30 .
} }"#;

fn host() -> SparqlHost {
    let host = sparql_host();
    seed(&host.kernel, DATA);
    host
}

fn oracle() -> Store {
    let store = Store::new().unwrap();
    SparqlEvaluator::new()
        .parse_update(DATA)
        .unwrap()
        .on_store(&store)
        .execute()
        .unwrap();
    store
}

fn plain(term: &Term) -> String {
    match term {
        Term::NamedNode(n) => n.as_str().to_string(),
        Term::Literal(l) => l.value().to_string(),
        Term::BlankNode(b) => format!("_:{}", b.as_str()),
        #[allow(unreachable_patterns)]
        other => other.to_string(),
    }
}

/// The rows oxigraph gives for `query` as written, each `var=value` sorted, rows sorted
/// unless `ordered`.
fn as_written(store: &Store, query: &str, ordered: bool) -> Vec<String> {
    let QueryResults::Solutions(solutions) = SparqlEvaluator::new()
        .parse_query(query)
        .unwrap()
        .on_store(store)
        .execute()
        .unwrap()
    else {
        panic!("not a SELECT: {query}")
    };
    let mut rows: Vec<String> = solutions
        .map(|s| {
            let s = s.unwrap();
            let mut cells: Vec<String> = s
                .iter()
                .map(|(v, t)| format!("{}={}", v.as_str(), plain(t)))
                .collect();
            cells.sort();
            cells.join(" ")
        })
        .collect();
    if !ordered {
        rows.sort();
    }
    rows
}

/// The rows a published script gives for the same text, through its run.
fn as_run(host: &SparqlHost, name: &str, query: &str, ordered: bool) -> Vec<String> {
    publish(&host.kernel, name, query, &[("language", "sparql")]);
    let json = call(
        &host.kernel,
        &Capability::root(),
        Verb::Source,
        &format!("urn:script:{name}:result"),
        &[],
    )
    .unwrap_or_else(|e| panic!("{name}: {e}"));
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    let mut rows: Vec<String> = value["results"]["bindings"]
        .as_array()
        .unwrap_or_else(|| panic!("no bindings: {json}"))
        .iter()
        .map(|row| {
            let mut cells: Vec<String> = row
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| {
                    let value = v["value"].as_str().unwrap();
                    if v["type"] == "bnode" {
                        format!("{k}=_:{value}")
                    } else {
                        format!("{k}={value}")
                    }
                })
                .collect();
            cells.sort();
            cells.join(" ")
        })
        .collect();
    if !ordered {
        rows.sort();
    }
    rows
}

fn same(name: &str, query: &str) {
    same_with(name, query, false)
}

fn same_with(name: &str, query: &str, ordered: bool) {
    let host = host();
    let expected = as_written(&oracle(), query, ordered);
    let got = as_run(&host, name, query, ordered);
    assert_eq!(
        got, expected,
        "{name}: the run answered differently than the text\n{query}"
    );
}

fn values_of_v(host: &SparqlHost) -> Vec<String> {
    let query = "SELECT ?s WHERE { GRAPH <urn:g> { ?s <urn:v> ?v } }";
    as_run(host, "probe", query, false)
}

// ---------------------------------------------------------------------------------------
// The two cases the hub reproduced.
// ---------------------------------------------------------------------------------------

#[test]
fn an_update_with_a_nested_filter_deletes_only_what_its_author_wrote() {
    let host = host();
    publish(
        &host.kernel,
        "prune",
        "DELETE { GRAPH <urn:g> { ?s <urn:v> ?v } }\n\
         WHERE { GRAPH <urn:g> { { ?s a <urn:T> FILTER NOT EXISTS { ?s <urn:keep> ?v } } ?s <urn:v> ?v } }",
        &[("language", "sparql")],
    );
    ok(&host.kernel, Verb::Sink, "urn:script:prune:runs", &[]);
    // As written: `urn:a` is protected by its `urn:keep`, `urn:b` loses its value, `urn:c`
    // is no `urn:T`. Oxigraph, given the text itself, agrees.
    let store = oracle();
    SparqlEvaluator::new()
        .parse_update(
            "DELETE { GRAPH <urn:g> { ?s <urn:v> ?v } } \
             WHERE { GRAPH <urn:g> { { ?s a <urn:T> FILTER NOT EXISTS { ?s <urn:keep> ?v } } ?s <urn:v> ?v } }",
        )
        .unwrap()
        .on_store(&store)
        .execute()
        .unwrap();
    let expected = as_written(
        &store,
        "SELECT ?s WHERE { GRAPH <urn:g> { ?s <urn:v> ?v } }",
        false,
    );
    assert_eq!(expected, vec!["s=urn:a", "s=urn:c"]);
    assert_eq!(values_of_v(&host), expected);
}

#[test]
fn a_read_with_a_nested_filter_answers_what_its_author_wrote() {
    let query = "SELECT ?s ?x FROM <urn:g> WHERE { { VALUES ?s { 1 } FILTER(!BOUND(?x)) } VALUES ?x { 2 } }";
    let host = host();
    let got = as_run(&host, "unbound", query, false);
    assert_eq!(got, vec!["s=1 x=2"]);
    assert_eq!(got, as_written(&oracle(), query, false));
}

// ---------------------------------------------------------------------------------------
// Every arm of the printer that could move a scope.
// ---------------------------------------------------------------------------------------

#[test]
fn a_filtered_group_on_the_left_of_each_operator_keeps_its_scope() {
    // Join.
    same(
        "join",
        "SELECT ?s ?w FROM <urn:g> WHERE { { ?s <urn:v> ?v FILTER(!BOUND(?w)) } OPTIONAL { ?s <urn:w> ?w } }",
    );
    // LeftJoin: the filtered group is the left of an OPTIONAL.
    same(
        "leftjoin",
        "SELECT ?s ?w FROM <urn:g> WHERE { { { ?s <urn:v> ?v FILTER(!BOUND(?w)) } } OPTIONAL { ?s <urn:w> ?w } }",
    );
    // Minus.
    same(
        "minus",
        "SELECT ?s FROM <urn:g> WHERE { { { ?s <urn:v> ?v FILTER(!BOUND(?k)) } ?s ?p ?o } MINUS { ?s <urn:keep> ?k } }",
    );
    // Extend: a BIND after a filtered group the filter must not see.
    same(
        "extend",
        "SELECT ?s ?b FROM <urn:g> WHERE { { ?s <urn:v> ?v FILTER(!BOUND(?b)) } BIND(1 AS ?b) }",
    );
    // A filtered group that is the right of a join followed by more of the group.
    same(
        "join-right",
        "SELECT ?s FROM <urn:g> WHERE { ?s a <urn:T> { { ?s <urn:v> ?v FILTER(!BOUND(?k)) } ?s <urn:keep> ?k } }",
    );
}

#[test]
fn a_filter_that_is_the_whole_of_an_optional_is_not_its_join_condition() {
    same(
        "optional",
        "SELECT ?s ?w FROM <urn:g> WHERE { ?s <urn:v> ?v OPTIONAL { { ?t <urn:w> ?w FILTER(!BOUND(?s)) } } }",
    );
}

#[test]
fn a_sub_select_keeps_its_own_modifiers() {
    same(
        "distinct",
        "SELECT ?t FROM <urn:g> WHERE { { SELECT DISTINCT ?t WHERE { ?s a ?t } } }",
    );
    same(
        "distinct-direct",
        "SELECT (COUNT(*) AS ?n) FROM <urn:g> WHERE { { SELECT DISTINCT ?t WHERE { ?s a ?t } } }",
    );
    same(
        "limit",
        "SELECT ?s FROM <urn:g> WHERE { { SELECT ?s WHERE { ?s <urn:v> ?v } ORDER BY DESC(?v) LIMIT 1 } }",
    );
    same(
        "offset",
        "SELECT ?s FROM <urn:g> WHERE { { SELECT ?s WHERE { ?s <urn:v> ?v } ORDER BY ?v OFFSET 1 } } LIMIT 5",
    );
    same(
        "reduced",
        "SELECT ?n FROM <urn:g> WHERE { { SELECT (COUNT(*) AS ?n) WHERE { { SELECT REDUCED ?t WHERE { ?s a ?t } } } } }",
    );
    same(
        "nested-limit",
        "SELECT * FROM <urn:g> WHERE { { SELECT ?s WHERE { ?s <urn:v> ?v } ORDER BY ?v LIMIT 2 } } ORDER BY DESC(?s) LIMIT 1",
    );
}

#[test]
fn patterns_inside_exists_graph_and_union_keep_their_scope_at_any_depth() {
    same(
        "exists",
        "SELECT ?s FROM <urn:g> WHERE { ?s <urn:v> ?v FILTER EXISTS { { ?s <urn:v> ?x FILTER(!BOUND(?k)) } ?s <urn:keep> ?k } }",
    );
    same(
        "graph",
        "SELECT ?s WHERE { GRAPH <urn:g> { GRAPH <urn:g> { { ?s <urn:v> ?v FILTER(!BOUND(?k)) } ?s <urn:keep> ?k } } }",
    );
    same(
        "union",
        "SELECT ?s FROM <urn:g> WHERE { { ?s <urn:w> ?w } UNION { { { ?s <urn:v> ?v FILTER(!BOUND(?k)) } ?s <urn:keep> ?k } } }",
    );
    same(
        "deep",
        "SELECT ?s FROM <urn:g> FROM NAMED <urn:g> WHERE { { ?s <urn:w> ?w } UNION { ?s a <urn:T> FILTER NOT EXISTS { GRAPH <urn:g> { { ?s <urn:v> ?x FILTER(!BOUND(?k)) } ?s <urn:keep> ?k } } } }",
    );
}

// ---------------------------------------------------------------------------------------
// What runs correctly today keeps running, with the same answer.
// ---------------------------------------------------------------------------------------

#[test]
fn ordinary_queries_still_run_with_the_same_answer() {
    same_with(
        "order",
        "SELECT ?s ?v FROM <urn:g> WHERE { ?s <urn:v> ?v } ORDER BY DESC(?v) LIMIT 2 OFFSET 1",
        true,
    );
    same(
        "aggregate",
        "SELECT ?t (COUNT(?s) AS ?n) (SUM(?v) AS ?total) FROM <urn:g> WHERE { ?s <urn:v> ?v OPTIONAL { ?s a ?t } } GROUP BY ?t HAVING (COUNT(?s) > 0)",
    );
    same(
        "path",
        "SELECT ?s ?o FROM <urn:g> WHERE { ?s (<urn:v>|<urn:w>)+ ?o . ?s a/^a ?s2 }",
    );
    same(
        "sequence",
        "SELECT ?s FROM <urn:g> WHERE { ?s a/^a/<urn:v> ?v }",
    );
    same(
        "optional-filter",
        "SELECT ?s ?w FROM <urn:g> WHERE { ?s <urn:v> ?v OPTIONAL { ?s <urn:w> ?w FILTER(?w > ?v) } }",
    );
    same(
        "bind",
        "SELECT ?s ?d FROM <urn:g> WHERE { ?s <urn:v> ?v BIND(?v * 2 AS ?d) FILTER(?d > 2) } ",
    );
    same(
        "distinct",
        "SELECT DISTINCT ?t FROM <urn:g> WHERE { ?s a ?t } ",
    );
}
