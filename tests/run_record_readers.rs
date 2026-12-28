//! Who a run record shows what (ledger #1552): whoever may read or run the script sees that
//! the run happened; its result, its error text and its capability go only to a caller whose
//! own grants cover every grant the run held.

mod common;

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use common::*;
use ikigai_core::{Capability, Error, Kernel, Result, Verb};
use ikigai_script::authority::{same_for_all, Ceiling};
use ikigai_script::model::WITHHELD;
use ikigai_script::{Backend, DirBackend, Head, MemoryBackend, Outcome, Run, Version};

const FACES: [&str; 3] = ["text/plain", "application/json", "text/turtle"];
const LEDGER: &str = "urn:test:graph:alpha";
const READ_ALPHA: &str = "urn:cap:store:read:graph:urn:test:graph:alpha";
/// What only a reader of the graph may see.
const SECRET: &str = "the merger closes on Friday";

fn read(kernel: &Kernel, who: &Capability, iri: &str, face: &str) -> String {
    call(kernel, who, Verb::Source, iri, &[("as", face)])
        .unwrap_or_else(|e| panic!("{iri} as {face} for {who:?}: {e}"))
}

/// The defect: a caller with a grant on the script, and none on the graph it read, was shown
/// the answer in the run record, though the graph and the run itself refuse them.
#[test]
fn a_script_grant_alone_does_not_show_what_a_run_read() {
    let host = sparql_host();
    seed(
        &host.kernel,
        &format!(
            "INSERT DATA {{ GRAPH <{LEDGER}> {{ <urn:test:i1> <urn:test:title> \"{SECRET}\" }} }}"
        ),
    );
    publish(
        &host.kernel,
        "titles",
        &format!("SELECT ?t WHERE {{ GRAPH <{LEDGER}> {{ ?s <urn:test:title> ?t }} }}"),
        &[("language", "sparql")],
    );
    let alice = cap(&["urn:cap:script:run:titles", READ_ALPHA]);
    let run = call(
        &host.kernel,
        &alice,
        Verb::Sink,
        "urn:script:titles:runs",
        &[],
    )
    .unwrap();
    let run = run.trim();
    // The control: the record holds the answer, and the person who ran it is shown it.
    for face in ["text/plain", "application/json"] {
        let own = read(&host.kernel, &alice, run, face);
        assert!(own.contains(SECRET), "{face}: {own}");
        assert!(own.contains(READ_ALPHA), "{face}: {own}");
    }
    for grant in ["urn:cap:script:read:titles", "urn:cap:script:run:titles"] {
        let bob = cap(&[grant]);
        // Bob may not run it…
        denied(call(
            &host.kernel,
            &bob,
            Verb::Source,
            "urn:script:titles:result",
            &[],
        ));
        for face in FACES {
            // …and its record says that it ran, not what it read.
            let shown = read(&host.kernel, &bob, run, face);
            assert!(!shown.contains(SECRET), "{grant}, {face}: {shown}");
            assert!(!shown.contains(LEDGER), "{grant}, {face}: {shown}");
        }
    }
}

// ---------------------------------------------------------------------------------------
// What each face says, to whom
// ---------------------------------------------------------------------------------------

/// A host with `job`, a Lisp script declaring [`CAP_VAULT`], published by root.
fn job(program: &str) -> Host {
    let host = host();
    publish(&host.kernel, "job", program, &[("requires", CAP_VAULT)]);
    host
}

/// Holds everything a run of `job` holds.
fn alice() -> Capability {
    cap(&["urn:cap:script:run:job", "urn:cap:lisp", CAP_VAULT])
        .with_principal("urn:test:person:alice")
        .unwrap()
}

/// May read `job`'s records, and holds only part of what its runs hold.
fn bob() -> Capability {
    cap(&["urn:cap:script:read:job", "urn:cap:lisp"])
}

fn parsed(text: &str) -> serde_json::Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{e}: {text}"))
}

/// The fields a record's JSON has, sorted.
fn fields(record: &serde_json::Value) -> Vec<&str> {
    let record = record.as_object().unwrap();
    let mut fields: Vec<&str> = record.keys().map(String::as_str).collect();
    fields.sort_unstable();
    fields
}

const SHOWN_TO_ALL: [&str; 10] = [
    "ended",
    "id",
    "name",
    "outcome",
    "principal",
    "schema",
    "started",
    "trace_span",
    "version",
    "withheld",
];

/// `shown` says the details are withheld, and nothing in it names a grant.
fn assert_withheld(shown: &str, face: &str) {
    assert!(shown.contains(WITHHELD), "{face}: {shown}");
    assert!(!shown.contains("urn:cap:"), "{face}: {shown}");
}

#[test]
fn an_uncovered_caller_is_told_that_it_ran_who_when_and_how_it_ended() {
    let host = job("\"MARKER-RESULT\"");
    let run = call(
        &host.kernel,
        &alice(),
        Verb::Sink,
        "urn:script:job:runs",
        &[],
    )
    .unwrap();
    let run = run.trim();
    let full = parsed(&read(&host.kernel, &alice(), run, "application/json"));
    assert_eq!(full["result"], "MARKER-RESULT");
    assert!(full.get("withheld").is_none(), "{full}");

    let text = read(&host.kernel, &bob(), run, "text/plain");
    assert_withheld(&text, "text");
    assert!(!text.contains("MARKER"), "{text}");
    for line in [
        run.to_string(),
        format!("version:    {}", full["version"].as_str().unwrap()),
        "principal:  urn:test:person:alice".to_string(),
        "started:    2026-09-15T".to_string(),
        "ended:      2026-09-15T".to_string(),
        "outcome:    ok\n".to_string(),
    ] {
        assert!(text.contains(&line), "no `{line}` in {text}");
    }
    for label in ["capability:", "result:"] {
        assert!(!text.contains(label), "{text}");
    }

    let json = read(&host.kernel, &bob(), run, "application/json");
    assert_withheld(&json, "json");
    let json = parsed(&json);
    // Exactly these fields: neither the result nor whether it was cut, nor the capability.
    assert_eq!(fields(&json), SHOWN_TO_ALL);
    assert_eq!(json["outcome"], serde_json::json!({"status": "ok"}));
    for same in ["id", "name", "version", "principal", "started", "ended"] {
        assert_eq!(json[same], full[same], "{same}");
        assert!(!json[same].is_null(), "{same}");
    }

    let turtle = read(&host.kernel, &bob(), run, "text/turtle");
    assert_withheld(&turtle, "turtle");
    let triples = ikigai_conformance::rdf::parse("text/turtle", turtle.as_bytes()).unwrap();
    assert!(ikigai_conformance::rdf::blank_nodes(&triples).is_empty());
    // The rest of the graph is what the covered caller is answered.
    let full = read(&host.kernel, &alice(), run, "text/turtle");
    assert!(!full.contains(WITHHELD), "{full}");
    let full = ikigai_conformance::rdf::parse("text/turtle", full.as_bytes()).unwrap();
    assert_eq!(triples.len(), full.len() + 1);
    assert!(full.iter().all(|t| triples.contains(t)));

    // And Exists still answers both.
    for who in [alice(), bob()] {
        assert_eq!(
            call(&host.kernel, &who, Verb::Exists, run, &[]).unwrap(),
            "true\n"
        );
    }
}

/// The error text, and the error's kind with it: `denied` or `not-found` is a hint about
/// what the run met.
#[test]
fn a_failed_runs_error_is_withheld_and_that_it_failed_is_not() {
    let host = job("(source \"urn:test:MARKER-ERROR\")");
    let error = call(
        &host.kernel,
        &alice(),
        Verb::Sink,
        "urn:script:job:runs",
        &[],
    )
    .unwrap_err();
    // The person who ran it is told why, there and in the record.
    assert!(error.to_string().contains("MARKER-ERROR"), "{error}");
    let run = "urn:script:job:run:1";
    let own = parsed(&read(&host.kernel, &alice(), run, "application/json"));
    let message = own["outcome"]["message"].as_str().unwrap();
    assert!(message.contains("MARKER-ERROR"), "{own}");
    let kind = own["outcome"]["kind"].as_str().unwrap().to_string();
    assert!(!kind.is_empty());
    for face in FACES {
        let shown = read(&host.kernel, &bob(), run, face);
        assert_withheld(&shown, face);
        assert!(!shown.contains("MARKER"), "{face}: {shown}");
        assert!(!shown.contains(&kind), "{face} says `{kind}`: {shown}");
        assert!(shown.contains("failed"), "{face}: {shown}");
    }
    let shown = parsed(&read(&host.kernel, &bob(), run, "application/json"));
    assert_eq!(shown["outcome"], serde_json::json!({"status": "failed"}));
    // A client that reads the answer into this crate's own type still can, and what it reads
    // claims neither an empty capability nor an error text.
    let typed: Run = serde_json::from_value(shown).unwrap();
    assert!(!typed.capability.is_empty());
    assert!(
        matches!(&typed.outcome, Outcome::Failed { message, .. } if message == "not given"),
        "{typed:?}"
    );
}

/// No hint of the result: a run that answered 100,000 bytes and one that answered 1 say the
/// same, number and times aside.
#[test]
fn a_withheld_record_tells_nothing_of_the_results_size() {
    let host = job("(input)");
    for data in ["x".repeat(100_000), "x".to_string()] {
        let args = [("content", data.as_str())];
        call(
            &host.kernel,
            &alice(),
            Verb::Sink,
            "urn:script:job:runs",
            &args,
        )
        .unwrap();
    }
    let long = parsed(&read(
        &host.kernel,
        &alice(),
        "urn:script:job:run:1",
        "application/json",
    ));
    assert_eq!(long["truncated"], true);
    let shown = |id: u64| {
        let mut record = parsed(&read(
            &host.kernel,
            &bob(),
            &format!("urn:script:job:run:{id}"),
            "application/json",
        ));
        for own in ["id", "started", "ended"] {
            record.as_object_mut().unwrap().remove(own);
        }
        record
    };
    assert_eq!(shown(1), shown(2));
}

#[test]
fn a_run_still_going_withholds_its_capability() {
    let host = job("1");
    ok(&host.kernel, Verb::Sink, "urn:script:job:runs", &[]);
    let mut run = host.backend.run("job", 1).unwrap().unwrap();
    run.outcome = Outcome::Running;
    run.result = None;
    run.ended = None;
    host.backend.finish_run("job", &run).unwrap();
    let id = "urn:script:job:run:1";
    for face in FACES {
        assert_withheld(&read(&host.kernel, &bob(), id, face), face);
    }
    let text = read(&host.kernel, &bob(), id, "text/plain");
    assert!(text.contains("outcome:    running\n"), "{text}");
    assert!(read(&host.kernel, &alice(), id, "text/plain").contains(CAP_VAULT));
}

// ---------------------------------------------------------------------------------------
// Who covers a run
// ---------------------------------------------------------------------------------------

/// Whether `who` is shown the result of `job`'s run 1.
fn sees(kernel: &Kernel, who: &Capability) -> bool {
    let shown = read(kernel, who, "urn:script:job:run:1", "text/plain");
    let sees = shown.contains("MARKER-RESULT");
    assert_ne!(sees, shown.contains(WITHHELD), "{shown}");
    sees
}

#[test]
fn covering_is_holding_every_grant_the_run_held() {
    let host = job("\"MARKER-RESULT\"");
    // Root ran it: the run still held only what the script declares, so root's record is not
    // out of everyone's reach.
    ok(&host.kernel, Verb::Sink, "urn:script:job:runs", &[]);
    let reader = "urn:cap:script:read:job";
    for (held, want) in [
        (&["urn:cap:lisp", CAP_VAULT][..], true),
        (&["urn:cap:lisp", CAP_VAULT, "urn:cap:other"], true),
        (&["urn:cap:lisp"], false),
        (&[CAP_VAULT], false),
        (&[], false),
        // A family is not the grant, in either direction.
        (&["urn:cap:lisp", "urn:cap:test:*"], false),
        // An exclusion of the caller's own, about something the run held a grant in…
        (&["urn:cap:lisp", CAP_VAULT, "urn:cap:test:-vault/x"], false),
        // …and one that is not.
        (&["urn:cap:lisp", CAP_VAULT, "urn:cap:mail:-boss"], true),
    ] {
        let mut scopes = vec![reader];
        scopes.extend(held);
        assert_eq!(sees(&host.kernel, &cap(&scopes)), want, "{scopes:?}");
    }
    assert!(sees(&host.kernel, &Capability::root()));
    // Covering the run is not a grant on the script: refused as before.
    let message = denied(call(
        &host.kernel,
        &cap(&["urn:cap:script:read:other", "urn:cap:lisp", CAP_VAULT]),
        Verb::Source,
        "urn:script:job:run:1",
        &[],
    ));
    assert!(message.contains("urn:cap:script:read:job"), "{message}");
}

/// Whoever ran it sees their own result: with a namespace grant and exclusions of their own,
/// and for a script that needs no grant at all (its run held nothing).
#[test]
fn a_runner_sees_their_own_run() {
    let host = host();
    publish(
        &host.kernel,
        "team-job",
        "\"MARKER-RESULT\"",
        &[("requires", CAP_VAULT)],
    );
    let runner = cap(&[
        "urn:cap:script:run:team-*",
        "urn:cap:script:run:-team-payroll",
        "urn:cap:lisp",
        "urn:cap:other",
        CAP_VAULT,
        "urn:cap:test:-vault/x",
        "urn:cap:mail:-boss",
    ]);
    let run = call(
        &host.kernel,
        &runner,
        Verb::Sink,
        "urn:script:team-job:runs",
        &[],
    )
    .unwrap();
    let own = read(&host.kernel, &runner, run.trim(), "text/plain");
    assert!(own.contains("MARKER-RESULT"), "{own}");

    let host = plan_host();
    let plan = "@prefix ik: <https://ikigai-rs.dev/ns#> .\n\
        <urn:plan:open> a ik:Process ; ik:step <urn:plan:open:step:1> ; \
        ik:result <urn:plan:open:step:1> .\n\
        <urn:plan:open:step:1> a ik:Step ; ik:verb \"Source\" ; ik:resolves <urn:test:whoami> .\n";
    publish(&host.kernel, "open", plan, &[("language", "plan")]);
    let runner = cap(&["urn:cap:script:run:open"]);
    let run = call(
        &host.kernel,
        &runner,
        Verb::Sink,
        "urn:script:open:runs",
        &[],
    )
    .unwrap();
    let own = read(&host.kernel, &runner, run.trim(), "text/plain");
    assert!(own.contains("capability: (none)"), "{own}");
    assert!(own.contains("  result:"), "{own}");
}

/// A script that reads another script's record reads it as itself, narrowed to what it
/// declares, so a root runner's script is no way round the rule.
#[test]
fn a_script_reading_a_record_is_held_to_what_it_declares() {
    let host = job("\"MARKER-RESULT\"");
    ok(&host.kernel, Verb::Sink, "urn:script:job:runs", &[]);
    let peek = "(source \"urn:script:job:run:1\")";
    let reader = "urn:cap:script:read:job";
    publish(&host.kernel, "peek", peek, &[("requires", reader)]);
    let shown = ok(&host.kernel, Verb::Source, "urn:script:peek:result", &[]);
    assert_withheld(&shown, "script");
    assert!(!shown.contains("MARKER"), "{shown}");
    let both = format!("{reader} {CAP_VAULT}");
    publish(&host.kernel, "peek", peek, &[("requires", &both)]);
    let shown = ok(&host.kernel, Verb::Source, "urn:script:peek:result", &[]);
    assert!(shown.contains("MARKER-RESULT"), "{shown}");
}

/// The catalog names a script's last run and how it ended, and nothing about why.
#[test]
fn the_catalog_says_only_how_the_last_run_ended() {
    let host = job("(source \"urn:test:MARKER-ERROR\")");
    call(
        &host.kernel,
        &alice(),
        Verb::Sink,
        "urn:script:job:runs",
        &[],
    )
    .unwrap_err();
    for face in FACES {
        let shown = read(&host.kernel, &bob(), "urn:script:catalog", face);
        assert!(shown.contains("urn:script:job:run:1"), "{face}: {shown}");
        assert!(shown.contains("failed"), "{face}: {shown}");
        assert!(!shown.contains("MARKER"), "{face}: {shown}");
        assert!(!shown.contains("urn:cap:"), "{face}: {shown}");
    }
}

#[test]
fn the_contract_states_the_rule() {
    let host = job("1");
    let meta = ok(
        &host.kernel,
        Verb::Meta,
        "urn:script:job:run:1",
        &[("as", "application/json")],
    );
    for said in [
        "shown only to a caller whose own grants cover every grant the run held",
        "withheld from a caller whose own grants do not cover the run's",
    ] {
        assert!(meta.contains(said), "{meta}");
    }
}

// ---------------------------------------------------------------------------------------
// Records older releases stored
// ---------------------------------------------------------------------------------------

struct Scratch(std::path::PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A directory host with `job` published and run 1 on disk exactly as 0.7.2 wrote it, but for
/// `capability`, the line given (none: the record has no such field).
fn stored(test: &str, capability: Option<&str>) -> (Host, Scratch) {
    let dir = std::env::temp_dir().join(format!("ikigai-script-{test}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let host = host_with(
        Arc::new(DirBackend::open(&dir).expect("a scratch directory")),
        same_for_all(Ceiling::unbounded()),
    );
    publish(&host.kernel, "job", "1", &[("requires", CAP_VAULT)]);
    let runs = dir.join("job").join("runs");
    fs::create_dir_all(&runs).unwrap();
    let capability = capability
        .map(|c| format!("  \"capability\": {c},\n"))
        .unwrap_or_default();
    fs::write(
        runs.join("1.json"),
        format!(
            "{{\n  \"schema\": 1,\n  \"name\": \"job\",\n  \"id\": 1,\n  \"version\": \
             \"sha256:00\",\n  \"principal\": \"urn:script:principal:unstamped\",\n{capability}  \
             \"started\": 1789430408000,\n  \"ended\": 1789430412000,\n  \"outcome\": {{\n    \
             \"status\": \"ok\"\n  }},\n  \"result\": \"MARKER-RESULT\",\n  \"truncated\": false,\n  \
             \"trace_span\": null\n}}\n"
        ),
    )
    .unwrap();
    (host, Scratch(dir))
}

#[test]
fn a_record_an_older_release_stored_follows_the_same_rule() {
    let held = format!("[\n    \"urn:cap:lisp\",\n    \"{CAP_VAULT}\"\n  ]");
    let (host, _scratch) = stored("old-record", Some(&held));
    assert!(sees(&host.kernel, &alice()));
    assert!(sees(&host.kernel, &Capability::root()));
    assert!(!sees(&host.kernel, &bob()));
    for face in FACES {
        let shown = read(&host.kernel, &bob(), "urn:script:job:run:1", face);
        assert_withheld(&shown, face);
        assert!(!shown.contains("MARKER"), "{face}: {shown}");
    }
}

/// A record that does not say what its run held is covered by root alone, and still says that
/// the run happened.
#[test]
fn a_record_whose_capability_is_missing_or_unreadable_is_withheld() {
    for (at, capability) in [
        None,
        Some("null"),
        Some("\"urn:cap:MARKER-GRANT\""),
        Some("{\"urn:cap:lisp\": true}"),
        Some("[\"urn:cap:lisp\", 7]"),
    ]
    .into_iter()
    .enumerate()
    {
        let (host, _scratch) = stored(&format!("no-capability-{at}"), capability);
        // Even someone who holds everything a run of `job` could.
        for who in [alice(), bob()] {
            assert!(!sees(&host.kernel, &who), "{capability:?}");
            for face in FACES {
                let shown = read(&host.kernel, &who, "urn:script:job:run:1", face);
                assert_withheld(&shown, face);
                assert!(!shown.contains("MARKER"), "{capability:?}, {face}: {shown}");
                assert!(shown.contains("2026-09-15T") || face == "application/json");
            }
        }
        let root = read(
            &host.kernel,
            &Capability::root(),
            "urn:script:job:run:1",
            "text/plain",
        );
        assert!(root.contains("MARKER-RESULT"), "{root}");
        assert!(root.contains("capability: unreadable: "), "{root}");
    }
}

/// A record that does not parse at all is refused, as before, but the reason (which can quote
/// the record) is root's.
#[test]
fn a_broken_records_error_does_not_quote_it() {
    let (host, scratch) = stored("broken-record", Some("[]"));
    let path = scratch.0.join("job").join("runs").join("1.json");
    let text = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        text.replace("\"truncated\": false", "\"truncated\": \"MARKER-VALUE\""),
    )
    .unwrap();
    let run = "urn:script:job:run:1";
    for verb in [Verb::Source, Verb::Exists] {
        let root = call(&host.kernel, &Capability::root(), verb, run, &[]).unwrap_err();
        assert!(root.to_string().contains("MARKER-VALUE"), "{root}");
        for who in [alice(), bob()] {
            let error = call(&host.kernel, &who, verb, run, &[]).unwrap_err();
            assert!(matches!(error, Error::Endpoint(_)), "{error:?}");
            let error = error.to_string();
            assert!(error.contains(run), "{error}");
            assert!(!error.contains("MARKER"), "{error}");
            assert!(!error.contains("column"), "{error}");
        }
    }
}

// ---------------------------------------------------------------------------------------
// The cache
// ---------------------------------------------------------------------------------------

/// A backend that counts how often a run record is read from it: whether an answer came from
/// the kernel's cache.
#[derive(Default)]
struct CountedRuns {
    inner: MemoryBackend,
    reads: AtomicUsize,
}

impl Backend for CountedRuns {
    fn head(&self, name: &str) -> Result<Option<Head>> {
        self.inner.head(name)
    }
    fn swap_head(&self, name: &str, expected: Option<&Head>, new: &Head) -> Result<()> {
        self.inner.swap_head(name, expected, new)
    }
    fn put_version(&self, name: &str, version: &Version) -> Result<()> {
        self.inner.put_version(name, version)
    }
    fn version(&self, name: &str, digest: &str) -> Result<Option<Version>> {
        self.inner.version(name, digest)
    }
    fn names(&self) -> Result<Vec<String>> {
        self.inner.names()
    }
    fn start_run(&self, name: &str, run: &Run) -> Result<u64> {
        self.inner.start_run(name, run)
    }
    fn finish_run(&self, name: &str, run: &Run) -> Result<()> {
        self.inner.finish_run(name, run)
    }
    fn run(&self, name: &str, id: u64) -> Result<Option<Run>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.run(name, id)
    }
    fn last_run(&self, name: &str) -> Result<Option<Run>> {
        self.inner.last_run(name)
    }
}

/// The answer is cached per capability: whoever reads first, the other is answered their own,
/// and each is answered it again from the cache.
#[test]
fn a_cached_record_is_never_answered_to_a_caller_it_was_not_made_for() {
    for covered_first in [true, false] {
        for face in FACES {
            let backend = Arc::new(CountedRuns::default());
            let host = host_with(
                Arc::clone(&backend) as Arc<dyn Backend>,
                same_for_all(Ceiling::unbounded()),
            );
            publish(
                &host.kernel,
                "job",
                "\"MARKER-RESULT\"",
                &[("requires", CAP_VAULT)],
            );
            ok(&host.kernel, Verb::Sink, "urn:script:job:runs", &[]);
            // Alike but for the one grant.
            let covered = cap(&["urn:cap:script:read:job", "urn:cap:lisp", CAP_VAULT]);
            let mut order = [(&covered, true), (&bob(), false)].map(|(w, c)| (w.clone(), c));
            if !covered_first {
                order.reverse();
            }
            for round in 1..=2 {
                for (who, covers) in &order {
                    let shown = read(&host.kernel, who, "urn:script:job:run:1", face);
                    let at = format!("covered first: {covered_first}, {face}, round {round}");
                    assert_eq!(shown.contains(WITHHELD), !covers, "{at}: {shown}");
                    if face != "text/turtle" {
                        assert_eq!(shown.contains("MARKER-RESULT"), *covers, "{at}: {shown}");
                    }
                }
            }
            // One read each: the second round came from the cache, so the first assertion is
            // about cached answers and not about recomputed ones.
            assert_eq!(backend.reads.load(Ordering::SeqCst), 2, "{face}");
        }
    }
}
