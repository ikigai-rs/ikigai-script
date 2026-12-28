//! What a script's contract tells someone who may not read the script (ledger #1552).
//!
//! `Meta` is answered from the description, before any endpoint could ask who is calling, so
//! whoever reaches the door can ask for any script's contract. Until 0.7.4 a published query's
//! or plan's contract repeated its leading comment, its parameters' notes and defaults, and
//! the graphs it reads. It says those now only for a script marked public. Each case is paired
//! with the public script, which still tells all of it, so a marker that never appears
//! anywhere cannot pass.

mod common;

use common::*;
use ikigai_core::{Capability, Error, Kernel, Verb};

const QUERY: &str = "# Marker-about: the merger list.\n\
    # @param days xsd:integer default 4242 -- marker-note: days since the merger\n\
    SELECT ?item WHERE { GRAPH <urn:test:marker-graph> { ?item <urn:p:age> ?age \
    FILTER(?age > ?days) } }";

const UPDATE: &str = "# Marker-about: rename a merger.\n\
    # @param title xsd:string default marker-default -- marker-note: its new name\n\
    INSERT { GRAPH <urn:test:marker-graph> { <urn:item:1> <urn:p:title> ?title } } WHERE {}";

/// One step, greeting; what a run needs is `urn:cap:test:greet`.
const GREET: &str = r#"# Marker-about: greet the merger.
@prefix ik: <https://ikigai-rs.dev/ns#> .
<urn:plan:greet> a ik:Process ;
    ik:input <urn:plan:greet:input:who> ;
    ik:step <urn:plan:greet:step:1> ;
    ik:result <urn:plan:greet:step:1> .
<urn:plan:greet:input:who> ik:inputName "who" ; ik:required false ; ik:default "marker-default" ;
    ik:summary "marker-note: whom" .
<urn:plan:greet:step:1> a ik:Step ; ik:verb "Source" ; ik:resolves <urn:test:greet> ;
    ik:argument <urn:plan:greet:step:1:arg:who> .
<urn:plan:greet:step:1:arg:who> a ik:Argument ; ik:inputName "who" ;
    ik:ref <urn:plan:greet:var:who> .
"#;

/// A greeting, piped into the vault: its second step needs a grant its first does not.
const GREET_THEN_WRITE: &str = r#"@prefix ik: <https://ikigai-rs.dev/ns#> .
<urn:plan:two> a ik:Process ;
    ik:step <urn:plan:two:step:1> , <urn:plan:two:step:2> ;
    ik:result <urn:plan:two:step:2> .
<urn:plan:two:step:1> a ik:Step ; ik:verb "Source" ; ik:resolves <urn:test:greet> ;
    ik:argument <urn:plan:two:step:1:arg:who> .
<urn:plan:two:step:1:arg:who> a ik:Argument ; ik:inputName "who" ; ik:value "x" .
<urn:plan:two:step:2> a ik:Step ; ik:verb "Sink" ; ik:resolves <urn:test:vault> ;
    ik:pipeFrom <urn:plan:two:step:1> .
"#;

/// A plan whose one step runs the private script `team-inner`.
const OUTER: &str = r#"@prefix ik: <https://ikigai-rs.dev/ns#> .
<urn:plan:outer> a ik:Process ; ik:step <urn:plan:outer:step:1> ;
    ik:result <urn:plan:outer:step:1> .
<urn:plan:outer:step:1> a ik:Step ; ik:verb "Source" ;
    ik:resolves <urn:script:team-inner:result> .
"#;

const PREFIX: &str = "@prefix ik: <https://ikigai-rs.dev/ns#> .\n";

/// A plan of one step, `verb` on `target`, with `more` said about the step.
fn one_step(verb: &str, target: &str, more: &str) -> String {
    format!(
        "{PREFIX}<urn:plan:outer> a ik:Process ; ik:step <urn:plan:outer:step:1> ;\n    \
         ik:result <urn:plan:outer:step:1> .\n<urn:plan:outer:step:1> a ik:Step ; \
         ik:verb \"{verb}\" ; ik:resolves <{target}> {more}.\n"
    )
}

/// What the published plan `outer` says it requires.
fn derived(kernel: &Kernel) -> String {
    let record = ok(
        kernel,
        Verb::Source,
        "urn:script:outer",
        &[("as", "application/json")],
    );
    let from = record.find("\"requires\"").expect("a record says it");
    record[from..].split(']').next().unwrap().to_string()
}

/// Publish the plan `outer` as someone holding `scopes` and the grant to write it.
fn publish_outer(
    kernel: &Kernel,
    plan: &str,
    scopes: &[&str],
) -> std::result::Result<String, Error> {
    let mut held = vec!["urn:cap:script:write:outer"];
    held.extend_from_slice(scopes);
    call(
        kernel,
        &cap(&held),
        Verb::Sink,
        "urn:script:outer",
        &[("content", plan), ("language", "plan")],
    )
}

/// Both doors' contracts, in both faces.
fn contracts(kernel: &Kernel, name: &str) -> String {
    let mut all = String::new();
    for door in ["result", "runs"] {
        for face in ["text/turtle", "application/json"] {
            all.push_str(&ok(
                kernel,
                Verb::Meta,
                &format!("urn:script:{name}:{door}"),
                &[("as", face)],
            ));
        }
    }
    all
}

/// Publish `source` private, public, then private again; check what each contract tells.
fn tells_only_when_public(
    kernel: &Kernel,
    language: &str,
    source: &str,
    markers: &[&str],
    kept: &[&str],
) {
    for public in ["false", "true", "false"] {
        publish(
            kernel,
            "team-marked",
            source,
            &[("language", language), ("public", public)],
        );
        let told = contracts(kernel, "team-marked");
        for marker in markers {
            assert_eq!(
                told.to_lowercase().contains(marker),
                public == "true",
                "public={public}, `{marker}`: {told}"
            );
        }
        for kept in kept {
            assert!(told.contains(kept), "public={public}, `{kept}`: {told}");
        }
    }
}

#[test]
fn a_querys_contract_repeats_its_text_only_when_it_is_public() {
    let host = sparql_host();
    tells_only_when_public(
        &host.kernel,
        "sparql",
        QUERY,
        &["marker-about", "marker-note", "4242", "marker-graph"],
        &["days", "XMLSchema#integer", "urn:cap:script:run:"],
    );
}

#[test]
fn an_updates_contract_repeats_its_text_only_when_it_is_public() {
    let host = sparql_host();
    tells_only_when_public(
        &host.kernel,
        "sparql",
        UPDATE,
        &[
            "marker-about",
            "marker-note",
            "marker-default",
            "marker-graph",
        ],
        &["title", "XMLSchema#string", "urn:cap:script:run:"],
    );
}

#[test]
fn a_plans_contract_repeats_its_text_only_when_it_is_public() {
    both(|doors| {
        let host = plan_host_of(doors);
        tells_only_when_public(
            &host.kernel,
            "plan",
            GREET,
            &["marker-about", "marker-note", "marker-default", CAP_GREET],
            &["who", "XMLSchema#string", "urn:cap:script:run:"],
        );
    });
}

/// A private script's contract no longer names what a run needs, so the kernel cannot check it
/// before the endpoint is entered. The run checks it, all of it, before its first step.
#[test]
fn a_run_short_of_a_grant_is_refused_before_its_first_step() {
    both(|doors| {
        let host = plan_host_of(doors);
        publish(
            &host.kernel,
            "two",
            GREET_THEN_WRITE,
            &[("language", "plan")],
        );
        let run = |scopes: &[&str]| {
            call(
                &host.kernel,
                &cap(scopes),
                Verb::Sink,
                "urn:script:two:runs",
                &[],
            )
        };
        let message = denied(run(&["urn:cap:script:run:two", CAP_GREET]));
        assert!(message.contains(CAP_VAULT), "{message}");
        assert!(message.contains("urn:script:two"), "{message}");
        assert_eq!(host.evals(), 0, "the plan must not have started");
        // Control: with the grant, the same runner's plan starts.
        run(&["urn:cap:script:run:two", CAP_VAULT, CAP_GREET]).unwrap();
        assert_eq!(host.evals(), 1);
    });
}

/// Only a caller who may run it is told what a private script needs.
#[test]
fn a_caller_without_the_run_grant_is_not_told_what_a_run_needs() {
    let host = sparql_host();
    publish(
        &host.kernel,
        "team-marked",
        QUERY,
        &[("language", "sparql")],
    );
    let run = |scopes: &[&str]| {
        denied(call(
            &host.kernel,
            &cap(scopes),
            Verb::Source,
            "urn:script:team-marked:result",
            &[],
        ))
    };
    // No run grant at all, and one for another script in the same namespace, which passes the
    // kernel's floor.
    for other in ["urn:cap:script:run:other", "urn:cap:script:run:team-other"] {
        let message = run(&[other]);
        assert!(!message.contains("marker"), "{other}: {message}");
    }
    let message = run(&["urn:cap:script:run:team-marked"]);
    assert!(message.contains("urn:test:marker-graph"), "{message}");
}

/// A plan derives what the private script it runs needs from the script, for a publisher who
/// may run it. Anyone else is refused, in the same words whether the script exists or not.
#[test]
fn a_plan_learns_what_a_private_script_needs_only_for_a_publisher_who_may_run_it() {
    both(|doors| {
        let host = plan_host_of(doors);
        let publish_outer = |run: &str| {
            call(
                &host.kernel,
                &cap(&["urn:cap:script:write:outer", run, CAP_GREET]),
                Verb::Sink,
                "urn:script:outer",
                &[("content", OUTER), ("language", "plan")],
            )
        };
        let absent = denied(publish_outer("urn:cap:script:run:team-other"));
        publish(&host.kernel, "team-inner", GREET, &[("language", "plan")]);
        let present = denied(publish_outer("urn:cap:script:run:team-other"));
        assert_eq!(present, absent);
        assert!(!present.contains(CAP_GREET), "{present}");

        publish_outer("urn:cap:script:run:team-inner").unwrap();
        let answer = call(
            &host.kernel,
            &cap(&[
                "urn:cap:script:run:outer",
                "urn:cap:script:run:team-inner",
                CAP_GREET,
            ]),
            Verb::Source,
            "urn:script:outer:result",
            &[],
        );
        assert_eq!(answer.unwrap(), "hello, marker-default");
        // A publisher short of what the inner script needs is refused, naming it.
        match call(
            &host.kernel,
            &cap(&[
                "urn:cap:script:write:outer",
                "urn:cap:script:run:team-inner",
            ]),
            Verb::Sink,
            "urn:script:outer",
            &[("content", OUTER), ("language", "plan")],
        ) {
            Err(Error::Denied(why)) => assert!(why.to_string().contains(CAP_GREET), "{why}"),
            other => panic!("expected Denied, got {other:?}"),
        }
    });
}

/// A step also runs a script by reading its result into an argument. The engine's doors only:
/// the double takes no argument from another resource.
#[test]
fn a_script_read_into_a_steps_argument_counts_as_run() {
    let host = plan_host_of(Doors::Engine);
    let kernel = &host.kernel;
    publish(kernel, "team-inner", GREET, &[("language", "plan")]);
    let plan = one_step(
        "Source",
        "urn:test:held",
        "; ik:argument <urn:plan:outer:step:1:arg:in> ",
    ) + "<urn:plan:outer:step:1:arg:in> a ik:Argument ; ik:inputName \"in\" ; \
         ik:ref <urn:script:team-inner:result> .\n";
    let inner = "urn:cap:script:run:team-inner";
    denied(publish_outer(
        kernel,
        &plan,
        &["urn:cap:script:run:team-other", CAP_GREET],
    ));
    publish_outer(kernel, &plan, &[inner, CAP_GREET]).unwrap();
    assert!(derived(kernel).contains(CAP_GREET), "{}", derived(kernel));
    let runner = cap(&["urn:cap:script:run:outer", inner, CAP_GREET]);
    call(
        kernel,
        &runner,
        Verb::Source,
        "urn:script:outer:result",
        &[],
    )
    .unwrap();
}

/// The engine's doors renumber a plan's steps in their answers, so what a script needs is found
/// whatever the plan calls the step that runs it.
#[test]
fn a_plans_own_names_for_its_steps_do_not_hide_what_they_run() {
    both(|doors| {
        let host = plan_host_of(doors);
        let kernel = &host.kernel;
        publish(kernel, "team-inner", GREET, &[("language", "plan")]);
        let inner = "urn:cap:script:run:team-inner";
        for name in ["step:greet", "step:0", "step:7", "other"] {
            let plan = OUTER.replace("step:1", name);
            denied(publish_outer(
                kernel,
                &plan,
                &["urn:cap:script:run:team-other", CAP_GREET],
            ));
            publish_outer(kernel, &plan, &[inner, CAP_GREET])
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(
                derived(kernel).contains(CAP_GREET),
                "{name}: {}",
                derived(kernel)
            );
            let runner = cap(&["urn:cap:script:run:outer", inner, CAP_GREET]);
            let result = "urn:script:outer:result";
            call(kernel, &runner, Verb::Source, result, &[])
                .unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    });
}

/// A script the publisher may not read or run is refused in the same words whether it exists or
/// not, when another of the plan's steps cannot be read either.
#[test]
fn an_unresolved_step_does_not_change_what_a_refused_publisher_hears() {
    both(|doors| {
        let host = plan_host_of(doors);
        let kernel = &host.kernel;
        let plan = format!(
            "{PREFIX}<urn:plan:outer> a ik:Process ; ik:step <urn:plan:outer:step:1> , \
             <urn:plan:outer:step:2> ; ik:result <urn:plan:outer:step:2> .\n\
             <urn:plan:outer:step:1> a ik:Step ; ik:verb \"Source\" ; ik:resolves <urn:test:nowhere> .\n\
             <urn:plan:outer:step:2> a ik:Step ; ik:verb \"Source\" ; \
             ik:resolves <urn:script:team-inner:result> ; ik:pipeFrom <urn:plan:outer:step:1> .\n"
        );
        let other = ["urn:cap:script:run:team-other"];
        let absent = denied(publish_outer(kernel, &plan, &other));
        publish(kernel, "team-inner", GREET, &[("language", "plan")]);
        assert_eq!(denied(publish_outer(kernel, &plan, &other)), absent);
    });
}

/// A step the result never reaches is never run, so what it would need is not asked of anyone,
/// publisher or runner. The engine's doors only: the double runs every step.
#[test]
fn a_step_the_result_never_reaches_asks_for_nothing() {
    let host = plan_host_of(Doors::Engine);
    let kernel = &host.kernel;
    publish(kernel, "team-inner", GREET, &[("language", "plan")]);
    let plan = format!(
        "{}<urn:plan:outer> ik:step <urn:plan:outer:step:2> .\n<urn:plan:outer:step:2> a ik:Step ; \
         ik:verb \"Source\" ; ik:resolves <urn:script:team-inner:result> .\n",
        one_step("Source", "urn:test:held", "")
    );
    publish_outer(kernel, &plan, &[]).unwrap();
    assert!(!derived(kernel).contains("urn:cap:"), "{}", derived(kernel));
    let runner = cap(&["urn:cap:script:run:outer"]);
    call(
        kernel,
        &runner,
        Verb::Source,
        "urn:script:outer:result",
        &[],
    )
    .unwrap();
}

/// A step that runs a private script for its effects derives what it needs too, and one that
/// runs a private Lisp script derives what it always did: not the scopes the script names.
#[test]
fn a_run_for_effects_counts_and_a_lisp_scripts_own_scopes_do_not() {
    both(|doors| {
        let host = plan_host_of(doors);
        let kernel = &host.kernel;
        let inner = "urn:cap:script:run:team-inner";
        publish(kernel, "team-inner", GREET, &[("language", "plan")]);
        let effects = one_step("Sink", "urn:script:team-inner:runs", "");
        publish_outer(kernel, &effects, &[inner, CAP_GREET]).unwrap();
        assert!(derived(kernel).contains(CAP_GREET), "{}", derived(kernel));

        publish(kernel, "team-inner", "(+ 1 2)", &[("requires", CAP_GREET)]);
        publish_outer(kernel, OUTER, &[inner, "urn:cap:lisp"]).unwrap();
        assert!(!derived(kernel).contains(CAP_GREET), "{}", derived(kernel));
    });
}

/// A published script's author saves a draft that needs more. Whoever may only run the script
/// does not learn that from a plan that runs it.
#[test]
fn a_plan_does_not_tell_what_someone_elses_draft_needs() {
    both(|doors| {
        let host = plan_host_of(doors);
        let kernel = &host.kernel;
        let plan = [("language", "plan")];
        publish(kernel, "team-inner", GREET, &plan);
        let draft = [("language", "plan"), ("state", "draft")];
        publish(kernel, "team-inner", GREET_THEN_WRITE, &draft);
        let answer = publish_outer(kernel, OUTER, &["urn:cap:script:run:team-inner", CAP_GREET]);
        let said = match answer {
            Ok(_) => derived(kernel),
            Err(error) => error.to_string(),
        };
        assert!(!said.contains(CAP_VAULT), "{said}");
    });
}

/// Retiring a public script takes its text out of its contract again.
#[test]
fn a_retired_public_scripts_contract_says_nothing_its_text_does() {
    let host = sparql_host();
    let public = [("language", "sparql"), ("public", "true")];
    publish(&host.kernel, "team-marked", QUERY, &public);
    assert!(contracts(&host.kernel, "team-marked").contains("marker-graph"));
    ok(&host.kernel, Verb::Delete, "urn:script:team-marked", &[]);
    let told = contracts(&host.kernel, "team-marked").to_lowercase();
    assert!(
        !told.contains("marker-") && !told.contains("4242"),
        "{told}"
    );
}

/// The run's own refusal lists what is missing as data, as the kernel's floor does for a public
/// script: a host's door logs it.
#[test]
fn a_run_short_of_a_grant_lists_what_is_missing() {
    let host = sparql_host();
    let grant = "urn:cap:store:read:graph:urn:test:marker-graph";
    for public in ["false", "true"] {
        let args = [("language", "sparql"), ("public", public)];
        publish(&host.kernel, "team-marked", QUERY, &args);
        let error = call(
            &host.kernel,
            &cap(&["urn:cap:script:run:team-marked"]),
            Verb::Source,
            "urn:script:team-marked:result",
            &[],
        )
        .unwrap_err();
        assert_eq!(error.lacking(), [grant], "public={public}: {error}");
    }
}

/// Root and the script's readers still see everything, at the script itself.
#[test]
fn whoever_may_read_a_private_script_still_sees_what_its_runs_need() {
    let host = sparql_host();
    publish(
        &host.kernel,
        "team-marked",
        QUERY,
        &[("language", "sparql")],
    );
    for reader in [
        Capability::root(),
        cap(&["urn:cap:script:read:team-marked"]),
    ] {
        let record = call(
            &host.kernel,
            &reader,
            Verb::Source,
            "urn:script:team-marked",
            &[("as", "application/json")],
        )
        .unwrap();
        assert!(record.contains("Marker-about"), "{record}");
        assert!(
            record.contains("urn:cap:store:read:graph:urn:test:marker-graph"),
            "{record}"
        );
    }
}
