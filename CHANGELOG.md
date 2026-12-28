# Changelog

## 0.7.3

### Fixed: a run's result is shown only to a caller who holds what the run held (ledger #1552)

A run record (`urn:script:{name}:run:{id}`) now withholds the run's result, its error and the
capability it ran under from a caller whose own grants do not cover every grant the run held.
Whoever may read or run the script still sees that the run happened: its number, version, who
ran it, when, and whether it succeeded. The text, JSON and Turtle faces all say that the rest
is withheld.

**Upgrading.** The default changed: **a teammate with fewer grants than whoever ran a script no
longer sees results they see today.** Nothing stored changes, and records older releases wrote
follow the new rule at the next read. Whoever ran a script still sees their own runs, while they
hold what they held then, and root sees every run.

- **To let someone see a script's results**, grant them what its runs hold: root reads the list
  on the record's `capability` line. A grant must match exactly. A family (`urn:cap:x:*`) or a
  wider path, host or namespace grant does not count, and a store time budget the run held
  counts as a grant. An exclusion the caller holds in the same family, and the run did not, also
  withholds the record.
- **A script that reads another script's run records** is held to the same rule under its own
  narrowed capability, so it must declare the grants those runs held.
- **In JSON**, a withheld record has a `withheld` sentence and no `capability`, `result` or
  `truncated`, and its `outcome` has only a `status`. `ikigai_script::Run` still reads it, with
  `not given` for a failure's kind and message.
- A stored record whose capability is missing or unreadable is now answered, withheld from
  everyone but root; it was refused before. A record that does not parse at all is still
  refused, and the parser's reason is given only to root.

## 0.7.2

- Added `sparql::print_query`: the SPARQL text of a parsed query that means exactly what the query
  means, or a refusal (ledger #5238). It is the printer 0.7.1 gave `bind`, for a caller that changes
  the algebra itself, such as one adding a `LIMIT`. Call it inside `limits::on_sparql_stack`. Its
  parameter is `spargebra::Query` 0.4. Nothing else changes: no script runs differently, and
  nothing stored changes.

## 0.7.1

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
and nothing is sent.

**Upgrading.** Nothing stored changes, and nothing has to be published again: the fix applies
at the next run. A published script with a nested FILTER now gives its intended answer, **which
may differ from what its owner has been seeing.** For example,

    SELECT ?s ?x WHERE { { VALUES ?s { 1 } FILTER(!BOUND(?x)) } VALUES ?x { 2 } }

answers 1 row as written, and answered 0 rows before this release.

**An update script could delete more than it should have.** Three shapes did this, and reads
with the same shapes gave wrong answers too:

1. **A nested FILTER.** With `<urn:a> <urn:keep> true` in graph `<urn:g>`, this update

       DELETE { GRAPH <urn:g> { ?s <urn:v> ?v } }
       WHERE { GRAPH <urn:g> { { ?s a <urn:T> FILTER NOT EXISTS { ?s <urn:keep> ?v } } ?s <urn:v> ?v } }

   should leave the value of `urn:a`, but it deleted the `urn:v` value of every `urn:T`.

2. **Arithmetic in parentheses.** `10 - (?v - 1)` was sent as `10 - ?v - 1`, and
   `(?v + ?w) / 2` as `?v + ?w / 2`. This update deleted values it should keep:

       DELETE { GRAPH <urn:g> { ?s <urn:v> ?v } }
       WHERE { GRAPH <urn:g> { ?s <urn:v> ?v FILTER(10 - (?v - 1) < 10) } }

3. **`WITH` together with a `GRAPH` block.** `WITH <g>` was sent as `USING <g>`, which
   reads no named graph, so a `GRAPH <urn:g> { … }` inside the `WHERE` matched nothing. This
   update deleted the protected value of `urn:a`:

       WITH <urn:g> DELETE { ?s <urn:v> ?v }
       WHERE { ?s <urn:v> ?v FILTER NOT EXISTS { GRAPH <urn:g> { ?s <urn:keep> ?k } } }

**If you have published update scripts of any of these three kinds, check their run records
and the graphs they write.**

A script whose text cannot be reproduced exactly is now refused before anything runs, with a
message that names the script and asks its publisher to simplify the query and publish it
again. A printed text deeper than the store's bound, which the store already refused, is now
refused before it is sent, and the refusal names the script.
