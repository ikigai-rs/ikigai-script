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
    as_run_with(host, name, query, ordered, &[])
}

/// [`as_run`], with the run's parameter values.
fn as_run_with(
    host: &SparqlHost,
    name: &str,
    query: &str,
    ordered: bool,
    params: &[(&str, &str)],
) -> Vec<String> {
    publish(&host.kernel, name, query, &[("language", "sparql")]);
    let json = call(
        &host.kernel,
        &Capability::root(),
        Verb::Source,
        &format!("urn:script:{name}:result"),
        params,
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
}

/// Its own function so it can be run against unchanged `main` (ledger #5237, row 3d).
#[test]
fn a_filtered_group_deep_inside_union_exists_and_graph_keeps_its_scope() {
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

// ---------------------------------------------------------------------------------------
// The first review of PR 52 (ledger #5237): each script is published and run.
// ---------------------------------------------------------------------------------------

/// Run `update` as a published script, and as written by oxigraph; compare the graph after.
fn update_same(name: &str, update: &str) {
    let host = host();
    publish(&host.kernel, name, update, &[("language", "sparql")]);
    ok(
        &host.kernel,
        Verb::Sink,
        &format!("urn:script:{name}:runs"),
        &[],
    );
    let store = oracle();
    SparqlEvaluator::new()
        .parse_update(update)
        .unwrap()
        .on_store(&store)
        .execute()
        .unwrap();
    let all = "SELECT ?s ?p ?o WHERE { GRAPH <urn:g> { ?s ?p ?o } }";
    let expected = as_written(&store, all, false);
    assert_eq!(
        as_run(&host, &format!("{name}-probe"), all, false),
        expected,
        "{name}: the update changed the graph differently than its text\n{update}"
    );
}

/// The refusal a run of `source` gets.
fn refusal(name: &str, source: &str) -> String {
    let host = host();
    publish(&host.kernel, name, source, &[("language", "sparql")]);
    match call(
        &host.kernel,
        &Capability::root(),
        Verb::Source,
        &format!("urn:script:{name}:result"),
        &[],
    ) {
        Ok(out) => panic!("{name}: ran, answered {out}"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn a_printed_text_deeper_than_the_bound_is_refused_not_parsed() {
    // `FILTER(1||1||…)` prints as 2,000 nested parentheses: parsed on the source's stack it
    // aborted the host. Run in a child process, so an abort fails this test, not the suite.
    if std::env::var_os("FAITHFUL_DEEP_CHILD").is_some() {
        let terms = "||1".repeat(2000);
        let source = format!("SELECT ?s FROM <urn:g> WHERE {{ ?s <urn:v> ?v FILTER(1{terms}) }}");
        let message = refusal("deep-or", &source);
        assert!(message.contains("MAX_SPARQL_NESTING"), "{message}");
        // A run passes no `content`: the refusal names the script.
        assert!(message.contains("urn:script:deep-or:"), "{message}");
        return;
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_printed_text_deeper_than_the_bound_is_refused_not_parsed",
            "--test-threads=1",
        ])
        .env("FAITHFUL_DEEP_CHILD", "1")
        .status()
        .unwrap();
    assert!(status.success(), "the child exited with {status}");
}

#[test]
fn with_reads_its_graph_as_named_too() {
    // On 0.7.0 this deleted `urn:a`'s protected value: `WITH` was sent as `USING`, which
    // names no graph for the `GRAPH <urn:g>` inside the FILTER NOT EXISTS.
    update_same(
        "with-protected",
        "WITH <urn:g> DELETE { ?s <urn:v> ?v } WHERE { ?s <urn:v> ?v FILTER NOT EXISTS { GRAPH <urn:g> { ?s <urn:keep> ?k } } }",
    );
    update_same(
        "with-plain",
        "WITH <urn:g> DELETE { ?s <urn:v> ?v } WHERE { ?s <urn:v> ?v }",
    );
}

#[test]
fn arithmetic_keeps_its_parentheses() {
    // On 0.7.0 `10 - (?v - 1)` was sent as `10 - ?v - 1`, and this deleted `urn:c`.
    update_same(
        "arith-update",
        "DELETE { GRAPH <urn:g> { ?s <urn:v> ?v } } WHERE { GRAPH <urn:g> { ?s <urn:v> ?v FILTER(10 - (?v - 1) < 10) } }",
    );
    same(
        "arith-read",
        "SELECT ?s ?m ?n ?u FROM <urn:g> WHERE { ?s <urn:v> ?v OPTIONAL { ?s <urn:w> ?w } BIND((?v + 1) / 2 AS ?m) BIND(10 - (?v - 1) AS ?n) BIND(-(?v - 4) * (2 + 1) AS ?u) }",
    );
}

#[test]
fn a_projected_parameter_runs_beside_order_by_and_select_expressions() {
    let host = host();
    publish(
        &host.kernel,
        "projected",
        "# @param p1 xsd:integer\nSELECT ?s ?p1 WHERE { GRAPH <urn:g> { ?s <urn:v> ?v FILTER(?v > ?p1) } } ORDER BY ?s",
        &[("language", "sparql")],
    );
    let out = ok(
        &host.kernel,
        Verb::Source,
        "urn:script:projected:result",
        &[("p1", "1")],
    );
    assert!(
        out.contains("urn:b") && out.contains("urn:c") && !out.contains("urn:a"),
        "{out}"
    );
    publish(
        &host.kernel,
        "projected-expr",
        "# @param p1 xsd:integer\nSELECT ?s (?v * 2 AS ?d) ?p1 WHERE { GRAPH <urn:g> { ?s <urn:v> ?v FILTER(?v > ?p1) } } ORDER BY ?s",
        &[("language", "sparql")],
    );
    let out = ok(
        &host.kernel,
        Verb::Source,
        "urn:script:projected-expr:result",
        &[("p1", "2")],
    );
    assert!(out.contains("urn:c") && !out.contains("urn:b"), "{out}");
}

#[test]
fn an_alias_used_by_the_next_runs() {
    same(
        "chained-alias",
        "SELECT ?s (?v*2 AS ?d) (?d+1 AS ?e) FROM <urn:g> WHERE { ?s <urn:v> ?v FILTER(?v > 0) }",
    );
}

#[test]
fn a_filter_around_a_filtered_group_runs() {
    same(
        "filter-filter",
        "SELECT ?s FROM <urn:g> WHERE { { ?s <urn:v> ?v FILTER(?v > 0) } FILTER(?v < 3) }",
    );
}

#[test]
fn offset_zero_runs() {
    same(
        "offset-zero",
        "SELECT ?s FROM <urn:g> WHERE { ?s <urn:v> ?v } OFFSET 0",
    );
}

#[test]
fn describe_runs_whatever_order_its_columns_are_in() {
    let host = host();
    for (i, text) in [
        "DESCRIBE <urn:a> <urn:b> FROM <urn:g>",
        "DESCRIBE ?t ?s FROM <urn:g> WHERE { ?s a ?t }",
    ]
    .into_iter()
    .enumerate()
    {
        // The parser names an IRI's column at random: one run in two was refused.
        for run in 0..100 {
            let name = format!("describe-{i}-{run}");
            publish(&host.kernel, &name, text, &[("language", "sparql")]);
            call(
                &host.kernel,
                &Capability::root(),
                Verb::Source,
                &format!("urn:script:{name}:result"),
                &[],
            )
            .unwrap_or_else(|e| panic!("{text}: run {run} refused: {e}"));
        }
    }
}

/// A script with `# @param p1 xsd:integer`, run with `p1=2`, answers what its text answers
/// with `?p1` written as the value: `(2 AS ?p1)` where it is projected, `2` elsewhere.
fn same_with_p1(name: &str, script: &str, written: &str, ordered: bool) {
    let host = host();
    let expected = as_written(&oracle(), written, ordered);
    let source = format!("# @param p1 xsd:integer\n{script}");
    let got = as_run_with(&host, name, &source, ordered, &[("p1", "2")]);
    assert_eq!(
        got, expected,
        "{name}: the run answered differently than the text\n{script}"
    );
}

#[test]
fn a_projected_parameter_beside_an_exists_expression_runs() {
    // `Subst` put the parameter's `(2 AS ?p1)` outside every other expression, the printer
    // wrote them in projection order, and the net refused the run.
    let exists = "(EXISTS { ?s <urn:keep> ?k } AS ?has)";
    for (name, projection) in [
        ("exists-param-first", format!("?p1 ?s {exists}")),
        (
            "exists-param-middle",
            format!("?s ?p1 {exists} (?v * 2 AS ?d)"),
        ),
        ("exists-param-last", format!("?s {exists} ?p1")),
        ("exists-param-only", format!("?p1 {exists}")),
    ] {
        let script = format!("SELECT {projection} FROM <urn:g> WHERE {{ ?s <urn:v> ?v }}");
        let written = script.replace("?p1", "(2 AS ?p1)");
        same_with_p1(name, &script, &written, false);
    }
}

#[test]
fn a_projected_parameter_beside_if_exists_runs() {
    let script = r#"SELECT ?p1 ?s (IF(EXISTS { ?s <urn:keep> ?k }, "y", "n") AS ?has) FROM <urn:g> WHERE { ?s <urn:v> ?v }"#;
    let written = script.replace("?p1 ?s", "(2 AS ?p1) ?s");
    same_with_p1("if-exists-param", script, &written, false);
}

#[test]
fn a_projected_parameter_beside_an_exists_that_projects_it_too_runs() {
    let script = "SELECT ?p1 ?s (EXISTS { SELECT ?p1 WHERE { ?s <urn:keep> ?b } } AS ?y) FROM <urn:g> WHERE { ?s <urn:v> ?v }";
    let written = script.replace("?p1", "(2 AS ?p1)");
    same_with_p1("exists-projects-param", script, &written, false);
}

#[test]
fn a_projected_parameter_beside_an_exists_expression_and_order_by_runs() {
    let script = "SELECT ?p1 ?s (EXISTS { ?s <urn:keep> ?k } AS ?has) FROM <urn:g> WHERE { ?s <urn:v> ?v } ORDER BY DESC(?s)";
    let written = script.replace("SELECT ?p1", "SELECT (2 AS ?p1)");
    same_with_p1("exists-param-order", script, &written, true);
}
