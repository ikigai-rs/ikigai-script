# Changelog

## Unreleased (next patch)

### Fixed: a SPARQL script runs the query its author wrote (ledger #5237)

The store was sometimes sent a query that meant something else. Before each run the script
is parsed, its parameters are bound into the algebra, and spargebra 0.4.9 prints the text the
store is sent. That printer drops the braces of a nested group in some places, so a FILTER
inside the group became a FILTER of the whole pattern. It also turned a FILTER that was the
whole of an OPTIONAL into the OPTIONAL's join condition, and moved a sub-select's DISTINCT,
REDUCED, ORDER BY, LIMIT or OFFSET into the select around it. Nothing was refused and nothing
was logged.

Now the algebra is rewritten so that every nested group keeps its braces. The printed text is
then parsed again and compared with what the script says. If they differ, the run is refused
with a message that says the script could not be sent faithfully and how to rewrite it.

**Upgrading.** Nothing stored changes, and nothing has to be published again: the fix applies
at the next run. A published script with a nested FILTER now gives its intended answer, **which
may differ from what its owner has been seeing.** For example,

    SELECT ?s ?x WHERE { { VALUES ?s { 1 } FILTER(!BOUND(?x)) } VALUES ?x { 2 } }

answers 1 row as written, and answered 0 rows before this release.

**An update script with a nested FILTER may have deleted more than it should have.** With
`<urn:a> <urn:keep> true` in graph `<urn:g>`, this update

    DELETE { GRAPH <urn:g> { ?s <urn:v> ?v } }
    WHERE { GRAPH <urn:g> { { ?s a <urn:T> FILTER NOT EXISTS { ?s <urn:keep> ?v } } ?s <urn:v> ?v } }

should leave the value of `urn:a`, but before this release it deleted the `urn:v` value of
every `urn:T`. If you have published update scripts with a FILTER inside nested braces, check
their run records and the graphs they write.
