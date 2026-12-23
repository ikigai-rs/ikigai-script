//! A differential test of `sparql::bind` (ledger #5237): scripts generated from a small
//! grammar with a fixed seed, with and without parameters, updates included. Each is run as
//! its author wrote it and as `bind` would send it, both by oxigraph over one small dataset,
//! and the test fails on a wrong answer AND on a refusal.

use std::collections::BTreeMap;

use ikigai_script::sparql::{bind, SparqlDoor, Value};
use oxigraph::model::Literal;
use oxigraph::sparql::{QueryResults, SparqlEvaluator};
use oxigraph::store::Store;

const CASES: usize = 3000;

const DATA: &str = "
<urn:a> a <urn:T> ; <urn:keep> true ; <urn:v> 1 ; <urn:w> 10 .
<urn:b> a <urn:T> ; <urn:v> 2 .
<urn:c> <urn:v> 3 ; <urn:w> 30 .
<urn:d> a <urn:U> ; <urn:v> 4 ; <urn:w> 4 .
";

fn store() -> Store {
    let store = Store::new().unwrap();
    let update = format!("INSERT DATA {{ {DATA} GRAPH <urn:g> {{ {DATA} }} }}");
    SparqlEvaluator::new()
        .parse_update(&update)
        .unwrap()
        .on_store(&store)
        .execute()
        .unwrap();
    store
}

/// A fixed-seed generator (64-bit LCG): the same cases on every run and every machine.
struct Gen {
    state: u64,
    fresh: usize,
}

impl Gen {
    fn below(&mut self, n: usize) -> usize {
        self.state = self
            .state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.state >> 33) as usize) % n
    }

    fn pick<'a>(&mut self, options: &[&'a str]) -> &'a str {
        options[self.below(options.len())]
    }

    /// A numeric expression; `$P` is the parameter.
    fn num(&mut self, depth: usize, param: bool) -> String {
        let leaf = depth == 0 || self.below(3) == 0;
        if leaf {
            let mut leaves = vec!["?v", "?w", "1", "2", "10"];
            if param {
                leaves.push("$P");
            }
            return self.pick(&leaves).to_string();
        }
        match self.below(4) {
            0 => format!("-({})", self.num(depth - 1, param)),
            1 => format!("COALESCE({}, 0)", self.num(depth - 1, param)),
            _ => {
                let op = self.pick(&["+", "-", "*", "/"]);
                let (a, b) = (self.num(depth - 1, param), self.num(depth - 1, param));
                format!("({a} {op} {b})")
            }
        }
    }

    /// A boolean expression.
    fn cond(&mut self, depth: usize, param: bool) -> String {
        match self.below(if depth == 0 { 2 } else { 5 }) {
            0 => {
                let op = self.pick(&["<", ">", "=", "<=", ">="]);
                format!("{} {op} {}", self.num(2, param), self.num(2, param))
            }
            1 => format!("!BOUND({})", self.pick(&["?k", "?w", "?t", "?v"])),
            2 => format!("!({})", self.cond(depth - 1, param)),
            3 => {
                let op = self.pick(&["&&", "||"]);
                format!(
                    "({}) {op} ({})",
                    self.cond(depth - 1, param),
                    self.cond(depth - 1, param)
                )
            }
            _ => format!("NOT EXISTS {{ {} }}", self.group(depth - 1, param)),
        }
    }

    fn atom(&mut self) -> String {
        self.pick(&[
            "?s <urn:v> ?v",
            "?s <urn:w> ?w",
            "?s a ?t",
            "?s <urn:keep> ?k",
            "?s (<urn:v>|<urn:w>) ?w",
            "VALUES ?s { <urn:a> <urn:c> }",
        ])
        .to_string()
    }

    /// A group's contents.
    fn group(&mut self, depth: usize, param: bool) -> String {
        let n = 1 + self.below(3);
        // Every group starts with a triple pattern, so every script reads a graph (one that
        // reads none is refused for its authority, not for its text).
        let mut parts = vec![self
            .pick(&["?s <urn:v> ?v", "?s a ?t", "?s <urn:w> ?w"])
            .to_string()];
        for _ in 0..n {
            let part = if depth == 0 {
                match self.below(3) {
                    0 => self.atom(),
                    _ => format!("FILTER({})", self.cond(0, param)),
                }
            } else {
                match self.below(10) {
                    0 => self.atom(),
                    1 | 2 => format!("{{ {} }}", self.group(depth - 1, param)),
                    3 => format!("OPTIONAL {{ {} }}", self.group(depth - 1, param)),
                    4 => format!("MINUS {{ {} }}", self.group(depth - 1, param)),
                    5 | 6 => format!("FILTER({})", self.cond(depth - 1, param)),
                    7 => {
                        self.fresh += 1;
                        format!("BIND({} AS ?b{})", self.num(2, param), self.fresh)
                    }
                    8 => format!(
                        "{{ {} }} UNION {{ {} }}",
                        self.group(depth - 1, param),
                        self.group(depth - 1, param)
                    ),
                    _ => format!("GRAPH <urn:g> {{ {} }}", self.group(depth - 1, param)),
                }
            };
            parts.push(part);
        }
        if self.below(2) == 0 {
            parts.swap(0, n);
        }
        parts.join(" . ")
    }

    /// One script, with `$P` where the parameter goes and `$Q` where it is projected.
    fn script(&mut self) -> (String, bool) {
        self.fresh = 0;
        let param = self.below(3) == 0;
        let where_ = self.group(3, param);
        let text = match self.below(13) {
            0 => format!(
                "WITH <urn:g> DELETE {{ ?s <urn:v> ?v }} WHERE {{ {where_} }}"
            ),
            1 => format!(
                "DELETE {{ GRAPH <urn:g> {{ ?s <urn:v> ?v }} }} WHERE {{ GRAPH <urn:g> {{ {where_} }} }}"
            ),
            2 => format!("DESCRIBE ?s <urn:a> WHERE {{ {where_} }}"),
            3 => format!("ASK {{ {where_} }}"),
            4 => format!(
                "SELECT ?s (?v * 2 AS ?d) (?d + 1 AS ?e) WHERE {{ {where_} }}"
            ),
            5 => format!(
                "SELECT ?s ?v {} WHERE {{ {where_} }} ORDER BY ?s ?v ?w ?k ?t",
                if param { "$Q" } else { "" }
            ),
            6 => format!("SELECT * WHERE {{ {where_} }} OFFSET 0"),
            7 => format!(
                "SELECT ?s WHERE {{ {{ SELECT DISTINCT ?s ?v WHERE {{ {where_} }} ORDER BY ?s ?v LIMIT 2 }} ?s <urn:v> ?v }}"
            ),
            8 => format!(
                "SELECT ?s ?v WHERE {{ {where_} }} ORDER BY ?s ?v ?w ?k ?t LIMIT 3 OFFSET 1"
            ),
            9 => format!(
                "SELECT ?s (COUNT(*) AS ?n) WHERE {{ {where_} }} GROUP BY ?s"
            ),
            10 => {
                // An `EXISTS` expression after a projected parameter, which may project
                // the parameter too.
                let mut exists = self.group(1, param);
                if self.below(2) == 0 {
                    let projected = if param { "$Q" } else { "" };
                    exists = format!("SELECT ?s {projected} WHERE {{ {exists} }}");
                }
                format!(
                    "SELECT ?s {} (EXISTS {{ {exists} }} AS ?x) WHERE {{ {where_} }}",
                    if param { "$Q" } else { "" }
                )
            }
            _ => format!(
                "SELECT ?s ?v ?w {} WHERE {{ {where_} }}",
                if param { "$Q" } else { "" }
            ),
        };
        (text, param)
    }
}

/// Everything a run answers or leaves behind, in a comparable form.
fn outcome(query: Option<&str>, update: Option<&str>) -> Option<Vec<String>> {
    let store = store();
    if let Some(update) = update {
        SparqlEvaluator::new()
            .parse_update(update)
            .ok()?
            .on_store(&store)
            .execute()
            .ok()?;
        let mut quads: Vec<String> = store.iter().map(|q| q.unwrap().to_string()).collect();
        quads.sort();
        return Some(quads);
    }
    let query = query?;
    let ordered = query.contains("ORDER BY") && !query.contains("LIMIT 2 }");
    let results = SparqlEvaluator::new()
        .parse_query(query)
        .ok()?
        .on_store(&store)
        .execute()
        .ok()?;
    let mut rows: Vec<String> = match results {
        QueryResults::Boolean(b) => vec![b.to_string()],
        QueryResults::Solutions(solutions) => solutions
            .map(|s| {
                let s = s.ok()?;
                let mut cells: Vec<String> = s.iter().map(|(v, t)| format!("{v}={t}")).collect();
                cells.sort();
                Some(cells.join(" "))
            })
            .collect::<Option<_>>()?,
        QueryResults::Graph(triples) => {
            let mut all: Vec<String> = triples
                .map(|t| t.map(|t| t.to_string()).ok())
                .collect::<Option<_>>()?;
            all.sort();
            all
        }
    };
    if !ordered {
        rows.sort();
    }
    Some(rows)
}

#[test]
fn generated_scripts_are_sent_as_their_authors_wrote_them() {
    let door = SparqlDoor::store().default_graphs(["urn:g"]);
    let mut generator = Gen {
        state: 5237,
        fresh: 0,
    };
    let mut ran = 0;
    let mut failures = Vec::new();
    for case in 0..CASES {
        let (template, param) = generator.script();
        let script = template.replace("$P", "?p1").replace("$Q", "?p1");
        let written = template.replace("$P", "2").replace("$Q", "(2 AS ?p1)");
        let is_update = written.contains("DELETE");
        let expected = if is_update {
            outcome(None, Some(&written))
        } else {
            outcome(Some(&written), None)
        };
        // A generated text the grammar or the engine rejects (a BIND over a variable in
        // scope, say) tells nothing.
        let Some(expected) = expected else {
            if std::env::var_os("SHOW_SKIPPED").is_some() {
                eprintln!("skipped: {written}");
            }
            continue;
        };
        let mut values = BTreeMap::new();
        if param {
            values.insert("p1".to_string(), Value::Literal(Literal::from(2_i64)));
        }
        let bound = match bind(&script, &door, &values) {
            Ok(bound) => bound,
            Err(e) => {
                failures.push(format!("case {case}: refused: {e}\n  {script}"));
                continue;
            }
        };
        let got = if is_update {
            outcome(None, Some(&bound.text))
        } else {
            outcome(Some(&bound.text), None)
        };
        ran += 1;
        if got.as_ref() != Some(&expected) {
            failures.push(format!(
                "case {case}: wrong answer\n  {script}\n  sent: {}\n  expected {expected:?}\n  got {got:?}",
                bound.text
            ));
        }
    }
    eprintln!("ran {ran}, failures {}", failures.len());
    for f in failures.iter().take(6) {
        eprintln!("{f}");
    }
    assert!(
        ran > CASES / 2,
        "only {ran} of {CASES} generated scripts ran"
    );
    assert!(
        failures.is_empty(),
        "{} of {ran} failed:\n{}",
        failures.len(),
        failures
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// `n` independent `BIND`s, their names descending: the worst order for a sort by
/// neighboring swaps, which took seconds here (ledger #5237).
#[test]
fn a_long_chain_of_binds_in_descending_order_binds() {
    let door = SparqlDoor::store().default_graphs(["urn:g"]);
    let binds: String = (0..5000)
        .rev()
        .map(|i| format!("BIND(1 AS ?a{i:06}) "))
        .collect();
    let script = format!("SELECT * WHERE {{ ?s <urn:v> ?v {binds}}}");
    let bound = bind(&script, &door, &BTreeMap::new()).expect("binds");
    assert!(bound.text.contains("?a000000"), "{}", bound.text.len());

    let projection: String = (0..5000)
        .rev()
        .map(|i| format!("(1 AS ?a{i:06}) "))
        .collect();
    let script = format!("SELECT ?s {projection}WHERE {{ ?s <urn:v> ?v }}");
    bind(&script, &door, &BTreeMap::new()).expect("binds");
}
