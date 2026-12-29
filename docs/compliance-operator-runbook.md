# Local compliance operator runbook

One self-hosted operator runs a subject request to an honest result with local Clio commands only. No cloud account, second operator, or outside service is needed.

## Status

This document covers the full local walk: scope inventory, verification, request start, status, copy custody, subject export and delivery, erasure retry, retention exception, event review, peer requests, archive custody, erasure journal backup and handoff, the guarded restore drill, and closure. Every command and refusal below was run and observed on a fresh local sample database unless the text names shipped tests as the evidence.

## Before you start

Protect the local journal file like a key: whoever holds it can replay your store's authority.

Record where every exported file, captured log, and archive lives, and who holds it. A copy you cannot name is a copy you cannot erase.

Every example uses redacted synthetic data. The commands never print signing keys or raw identity proof, and you must not paste either into a request record.

The software records your identity-verification decision, your deadline, and your legal basis. It never verifies a subject's identity and never selects a legal deadline; those decisions are yours.

## Store connection flags

Store commands accept these connection flags. The archive commands `backup list` and `backup verify` do not: they read archives, not a store, and refuse `--db`.

- `--db PATH` opens this store instead of the configured one.
- `--backend sqlite|postgres` selects the store backend.
- `--bank BANK` scopes the command to one bank.
- `--actor ACTOR` names the acting identity.
- `-o json` or `-o text` selects the output mode.

The `--backend` and `--db` flags work before or after the subcommand.

### Store TLS modes

A Postgres store connection string may name an `sslmode`, and the value is read without regard to case. Four values are accepted:

- `disable` opens the connection without TLS, so the traffic is in the clear.
- `prefer` asks for TLS with the `verify-full` certificate check and carries on in the clear when the server refuses TLS.
- `verify-full` requires TLS and checks the server certificate and the server name.
- `encrypt-no-verify` requires TLS but does not check the server certificate.

`encrypt-no-verify` keeps a passive observer from reading the traffic, but it does not prove who the server is, so any host that can intercept the path can impersonate the database. A startup warning is logged once per process when a connection with this mode opens and the process log level allows warnings, which is the default, so a level above `warn` such as `CLIO_LOG_LEVEL=error` hides it until the level is raised, and that message says this and names `sslmode=verify-full` with `sslrootcert=PATH` as the safe alternative. Use that pair for a private certificate authority: a private CA needs a supplied root, not a skipped check.

A string that names no `sslmode` gets `verify-full` when any host is off this machine, and `prefer` when every host is local. The names `require` and `verify-ca` are refused with a message that names the value to use instead.

Eleven compliance commands need a compliance-privilege actor: `request-list`, `erasure-list`, `subject-list`, `subject-banks`, `request-copy`, `request-exception`, `peer-disposition`, `request-events`, `review-export`, `request-path-complete`, and `request-close`. Without `--actor harness` or `--actor system` they refuse with `local event review requires a harness or system actor with compliance privilege`. The steps below show `--actor harness` on those commands. Other commands such as `request-start`, `request-status`, `peer-status`, and `peer-retry` run without this gate. `request-retry` and a direct `clio erase` still reach this same authorization gate, and the CLI's default actor is an agent, so pass `--actor harness` or `--actor system` on those commands too.

## Where the evidence lives

Each step leaves evidence in a place you can name:

- Step 1: the inventory rows and the declared-copy rows live in the store you open with `--db`; `clio compliance inventory` reads them back.
- Step 2 and Step 3: the durable request record lives in the same store; `clio compliance request-status` reads it back. The record holds the bank and, for a request about one subject, the subject id. An erasure keeps the record, also after the request is closed, because Clio checks a reused request id against the scope it was opened with.
- Step 4: the copy-inventory row and the event-review entry live in the store; `clio compliance request-events --request-id r1 --actor harness` reads the entry back.
- Step 5: the bundle file at your `--out` path, plus the `complete` flag and the content hash the command prints.
- Step 6 and Step 10: refusals and erasure counts print on your terminal with a nonzero exit code, and a retry's counts also land in the store's event rows.
- Step 7 and Step 8: the event rows live in the store; `request-events` reads them, and `review-export` writes the ordered copy to the `--out` file you record in custody.
- Step 9: the peer report prints in the command output, and a recorded disposition lives in the store.
- The archive steps: the archive files under the path `clio backup dir` shows, the per-member digests `backup verify` prints, and the journal file at the path named in the Erasure journal section.

## Step 1: Record the scope and known copies

Read the stored record families and known copies before you open a request:

```sh
clio compliance inventory
```

A row whose link or source is missing stays open and is named. The complete flag stays false while anything is open or unclassified.

Declare each copy you already hold so the run records it without touching it:

```sh
clio compliance inventory --copy ./exports/a.jsonl
```

The one-line help does not list `--copy`, but the flag works: it declares an existing caller file, records it, and never touches the file. A declared path that does not exist is not an error: the command exits 0, and the inventory row names the missing copy with `declared copy not found at <path>`.

## Step 2: Start the request

Open one durable subject request:

```sh
clio compliance request-start --request-id r1 --kind erasure --subject-id s1 --verification verified
```

`--kind` is `copy` or `erasure`. `--subject-id` names one covered subject; omit it for a whole bank. `--verification` records your identity-verification decision as `verified` or `unverified`; omit it when none is recorded. `--deadline` records an operator-supplied deadline when you have one.

With peers disabled the request reports `peer_enablement:"not_applicable"`. See the Peers section.

## Step 3: Watch the request state

Report one request's state, technical completion, pending operator actions, and outcome as separate fields:

```sh
clio compliance request-status --request-id r1
```

Read the fields separately. A technical completion is a software result; it is not your copy delivery and not the final request outcome.

The JSON report also holds `copies` (one row per recorded copy, empty when none is recorded), `legal_bases` (each legal basis an erasure of the request recorded), and the UTC times `opened_at` and `finished_at`. `finished_at` stays `null` until the outcome is final. A request that release 0.4.1 or earlier started has no start time, so its `opened_at` stays `null`, and one that was already final has no finish time either.

List what the bank holds:

```sh
clio compliance request-list --actor harness
clio compliance erasure-list --actor harness
clio compliance subject-list --actor harness
clio compliance subject-banks --subject-id s1 --actor harness
```

- `request-list` returns every stored request of the bank, by request id. A request whose stored row is damaged is left out of the rows and of `total`.
- `erasure-list` returns past erasures, newest first, from the content-free erasure records: the hash of the subject id, the legal basis, the reason code, the time, the number of items, and their categories. It names no item and no plain subject id.
- `subject-list` returns the data subjects that hold items in the bank, with the number of items of each. An erased subject is not listed. A memory stored without a subject sits under its own item id. That id is not listed when Clio generated it (it starts with `itm-cli-` or `itm-mcp-`). An item id that the caller chose is listed.
- `subject-banks` returns the banks that hold one data subject. Over MCP it covers only the banks of the caller's credential, and it does not say that another bank exists.

Each list takes `--limit` (50 when omitted, 200 at most) and `--offset`, and reports `total`, the number of rows before paging.

## Step 4: Record copy custody

Record one copy-inventory disposition for the request:

```sh
clio compliance request-copy --copy-id c1 --request-id r1 --custody clio --owner harness --required-action erase --state pending --actor harness
```

This command writes into the request's event review, so it needs a compliance-privilege actor.

`--custody` is one of `clio`, `operator`, `caller`, `peer`, `review_output`, or `unknown`. `--required-action` is one of `erase`, `remove`, `delivery`, or `notice`. `--owner` is `harness` or `system`.

`--exception-reason` records why a copy has no request result yet. Record every copy you find, including the ones you keep.

## Step 5: Export and deliver the subject copy

Deliver the subject's stored content as one bundle file:

```sh
clio export --out ./s1-bundle.json --subject s1 --actor harness
```

The command writes one bundle file plus its completeness manifest, and refuses any actor except `harness` or `system`. `--subject` bounds the bundle to one subject; omit it to export the whole store. `--content-mode ciphertext_backup` is the default, and `--content-mode dsar_plaintext` selects the readable export. A readable export is refused, before anything is built or staged, unless the caller also passes `--readable-export-opt-in` and `--recipient` with a base64-encoded 32-byte X25519 public key of the recipient; the opt-in is recorded as a durable `export_readable_optin` event and the bundle is sealed to that key, so only the matching X25519 secret key opens it. Clio never holds the secret key. `--out` must lie inside the deployment export root, which is `CLIO_EXPORT_ROOT` when it is set, else `<data directory>/exports`, else `<working directory>/clio-exports`, and a relative path is joined to that root, so `./s1-bundle.json` above lands at `<root>/s1-bundle.json`; a destination outside the root is refused and nothing is written.

A readable export is sealed to the recipient key, and only the holder of the matching secret key can open it. Open the delivered file outside Clio with that secret key and the recorded seal construction; the opened bundle is the file `import` consumes. `clio export` writes no plaintext copy and Clio holds no key that opens the seal.

The command prints one line with the destination, the content mode, a `complete` flag, the entity count, and the start of the content hash. Check `complete=true` on that line before you deliver the bundle; the manifest behind it also carries the per-type counts and the full hash. An item derived from another subject's erased record has no stored content left, so the bundle leaves it out: the manifest names the omission with a count, and `complete` is `false`. The next paragraphs say what to do then. The manifest hash covers the opened bundle, not the sealed file on disk: the durable custody row records the digest of the sealed bytes actually delivered, so check the delivered file against that recorded delivery digest and the opened bundle against the manifest hash.

When the line says `complete=false`, read the `omissions` list of the manifest. It holds one entry for each reason, in words. Add `--output json` to the export command to see the manifest. This entry names the items without content:

```text
2 derived items left out: an erasure purged their stored content
```

The number is how many items the bundle would hold if their content still existed. They belong to the subject of the export, or to the whole bank when you gave no `--subject`, and they were made from a record of another subject whose erasure removed the text. An item of the erased subject itself is not in this number.

- When this is the only entry, the bundle holds everything Clio can still read. The content does not come back, so another export gives the same answer. Deliver the bundle, and record with the delivery that it leaves out this many items because an erasure removed their content.
- When the list has other entries, settle those first. An entry about a filter goes away when you export without that filter, and an entry about a truncated history says that the bundle does not hold every row.

Deliver the bundle through the custody route you recorded in Before you start, then declare the delivered copy at the destination the export printed, so the run records it:

```sh
clio compliance inventory --copy "$CLIO_EXPORT_ROOT/s1-bundle.json"
```

## The key and the erased marker of a bank and subject

A bank seals the content of a subject with one key slot: a slot of that bank and subject alone, or the shared slot of the subject id, which several banks can use. The evidence for this section is the code and the shipped tests, not a local run.

- The first write of a subject in a bank chooses the key slot of that bank. A bank keeps the shared key when it has no key row of its own for the subject and already holds an item or a belief of the subject, or a sync copy (the stored copy of a sync change) that the server sealed under the shared key, and that key is live. Any other bank gets a slot of that bank and subject.
- Clio makes no key and refuses the write when the shared key or the key of the bank and subject is destroyed, or closed by an erasure. Before it makes a key for a bank and subject, it also refuses when the erasure journal denies the subject, for the shared key or for this bank, or cannot be read. That refusal names the erasure journal as its source, because the journal belongs to the deployment and not to one store: every store that uses the same journal file refuses the subject.
- Data stored before this release keeps the shared key of the subject until it is erased or one of these two cases moves it. In each case Clio seals the data that the bank holds under the shared key again, with the key of that bank and subject:
  - A denial from a sync peer that keeps the shared key live covers a bank that uses that key. The bank moves to a key of its own.
  - A sync copy that the server sealed under the shared key is stored after the bank got a key of its own.
- The erased marker is kept for each bank and subject. A write or a sync change checks the marker of the bank that it writes to. A bank with no key row of its own for the subject is closed when the shared key is erased: its write is refused as `erased_subject`.

What an erasure in one bank covers depends on the slot that the bank uses:

- A slot of the bank and subject: the erasure destroys that key and purges that bank. Other banks keep their data and can still write the subject.
- The shared slot: the erasure destroys the shared key and covers every bank that uses it. Banks with a slot of their own keep their data.

An erasure of a bank also clears the item content of the subject in that bank that is sealed under another key than the one it destroys. An earlier release can leave such content: it knows the shared key only, so it seals under that key also in a bank that has a key of its own.

These two rules apply to a credential whose banks do not cover every bank that holds the subject. When a bank outside the credential uses a key that the erasure must destroy, the credential gets one fixed refusal.

To erase a subject in every bank, run the erasure from the local CLI, or with a credential whose banks cover every bank that holds the subject. Use [Step 6](#step-6-run-a-confirmed-erasure-retry) or a direct `clio erase`. Such an erasure destroys every key of the subject, also when it names one bank.

A `not_found` answer (`no rows for subject ... in bank`) did not erase the subject. It records no denial of the subject, with [one exception](#known-limitations), and it closes the request, as [Step 6](#step-6-run-a-confirmed-erasure-retry) describes. It covers only the bank that the erasure ran in, and it is the same for a subject that no bank holds and for a subject that another bank holds. After it, repeat the erasure from each bank that syncs the subject, with a new request id for each bank. Another bank can hold only a sync copy of the subject, and an erasure in this bank does not reach that copy. A request that ends as `not_found` can still have emptied old triple closes, as described below.

A dead letter is a sync change that the store could not apply. Some have no known owner: a triple change whose sender named no subject, a graph link for which the store knows no subject of the linked items, a change of an item, belief, task or failure that has content and names no subject, or a change that the server sealed as a whole. A change that arrived sealed with a sync key, and in which the node that opened it found no subject, counts as one with content, unless it is the close of an item. The close of an item has no content, so an erasure keeps it unless it names an erased record or records the erased subject as its owner. An erasure of the shared slot blanks all of them in every bank that has no slot of its own for the subject, also in a bank that never held the subject. An erasure of a slot of one bank blanks them in that bank only. This can blank a dead letter that belongs to another subject. Clio keeps this behaviour, because such a dead letter can also hold content of the erased subject and nothing in the store can tell.

A triple close from an earlier release does not name the subject. Such a close may match no triple on the node. Once the database records an erasure, that erasure may have removed the triple, so the node empties such a close if it can read it, in the sync journal and among the dead letters, in every bank. This also applies to a close of a triple the node never had, so a peer does not get that close from this node. A close from a sender on this release names the subject and is not affected.

A new close of this kind that the node can read is stored empty. The node empties the ones already stored at these points:

- A sync server start empties them.
- An erasure request from a `harness` or `system` actor empties them before it answers: a confirmed erasure, also one that ends as `not_found` or is refused because the credential does not cover the banks, and a request that is only opened.
- A pull does not use the key store for this. It empties the dead letters that hold a change and the closes sealed with the sync key, but not the journal rows that the node sealed itself.

A node needs the sync key to read a sealed close. A server without that key keeps its sealed closes and still sends them to its peers.

### Upgrading from any earlier release

Stop every process of an earlier release that uses the store before you start this release on it: each `clio mcp` server, each `clio sync serve`, and every scheduled command. This applies to an upgrade from any earlier release, 0.4.0 and 0.4.1 included. Do not start such a process on that store again.

The first open of this release changes stored data once:

- It clears the stored MemTree summaries, and deletes the stored MemTree leaves of erased items and of items without a row. The items stay as they are. A store restored from a backup of an earlier release gets this step at its first open.
- It empties the content of every dead letter that a release before 0.4.0 stored: the sync pushes that the store refused, and the changes that a node pulled and could not apply.
- It deletes the task and failure records of purged items, and empties each sync copy that holds the content of a purged item. A purged item is one of an erased subject, or one built from such an item. A copy sealed with a sync key is checked the next time a process that has the key pulls, starts `clio sync serve`, or erases a subject. A store restored from a backup of an earlier release gets this step at its first open.
- In each bank where an erasure worked, it clears the notes that an erasure clears: the source reference, the discard reason and the hygiene note of each purged item, and the free text and the record ids of audit, hygiene and conflict records about items, links, beliefs, tasks and failures that are purged or no longer stored. It also takes the record ids out of the sync copies that are already empty and, in a store that records an erasure, out of the push positions. The notes of live items stay, and so do all notes of a bank where no erasure worked. This step runs together with the step before it.
- It deletes beliefs left over from erased subjects, clears the free-text notes about them in the audit records, and empties the content of their sync copies.
- It rewrites values that an earlier release stored in an older form, such as timestamps and key slots, into the current form.

### Upgrading from release 0.3.2

Stop the processes as the section above says. The first open makes the changes that the section above lists. If the store holds copies sealed with a sync key, run a process that has the key once after the upgrade, such as a pull, so that those copies are checked too.

This release marks the database when it opens it, and the key store before it writes to it. After that, release 0.3.2 cannot write subject content to the store and cannot erase in it, so an earlier release cannot use the store again and a downgrade is not possible. An archive that release 0.3.2 made still restores with this release, and sync with a 0.3.2 peer is unchanged.

- A 0.3.2 process that starts on the marked key store refuses every command with `unsupported key store format version 3 (this Clio reads 2)`.
- A 0.3.2 process that reaches the database another way, such as a server that was still running or one with a key store of its own, gets `a newer Clio release wrote this store; upgrade this Clio to use it` for a write of subject content and for an erasure. No erasure of it answers with success. The refused erasure can leave a denial of the subject in the erasure journal, so run the erasure again with this release.
- The refusal covers every new and every changed row of the tables with subject content: a restored bundle, a corrected belief context and an item changed in place are refused like a new item. It does not depend on what the row holds. It also covers audit rows, so a command of the old process that only records what it did can fail too.
- Four things stay open to a 0.3.2 process that reaches the database, so stop it first: it can delete rows; it can write to the search index of the items, which `clio ops reindex` rebuilds; it can write to the tables of settings, bank names, requests, local events, peer actions, and copy and export records, which hold no subject content; and its `clio backup restore` replaces the whole store, on SQLite with the marks.
- What a 0.3.2 process wrote before this release opened the database stays, apart from the changes of the [first open](#upgrading-from-any-earlier-release).

### Upgrading from a release before 0.3.0

After the upgrade, run every subject erasure again that you made with a release before 0.3.0. Opening the store with this release runs no erasure of its own. Use a new request id for each subject, and erase in every bank that held the subject. The new erasure removes the remaining payloads of the subject with the rules of this release.
## Step 6: Run a confirmed erasure retry

Retry a confirmed erasure through its durable request id:

```sh
clio compliance request-retry --request-id r1 --subject-id s1 --legal-basis gdpr-art-17 --confirm --actor harness
```

Without `--confirm` the tool refuses with `subject_request_retry requires confirm=true; unconfirmed calls never mutate` and never mutates. The legal basis is recorded as given; you supply it.

[The key and the erased marker of a bank and subject](#the-key-and-the-erased-marker-of-a-bank-and-subject) says which keys an erasure destroys. A request opened by the local CLI, or by a credential whose banks cover every bank that holds the subject, covers all of those banks, and the retry destroys every key of the subject, one after the other. When one key fails, the request stays in processing; run the same retry again, and it continues with the keys that are left. The answer of the MCP tools lists the banks as `erased_banks`. The retry refuses with `the banks sharing the subject key changed after confirmation` only when a bank starts or stops holding the subject after the request opened; start a new request id to cover the new bank set. As the shipped tests show, a bank that starts to hold the subject while the retry runs also stops it: the refusal is `another bank started to hold the subject, so the erasure does not cover every bank`, and a new request id is needed there too. A request id opened before this release keeps the bank set it recorded then, so it still refuses for a multi-bank subject; start a new request id.

When an erasure or a retry stops unfinished after a key is destroyed, it is reported as a failure: `clio erase` and `clio compliance request-retry` exit with code 1, or 75 for `storage_busy`, and the MCP tools answer `ok: false` with the code of the error that stopped the run. The answer keeps the request in processing and gives the error as `unfinished_reason`, beside the banks whose key is already destroyed. The message says what to do: remove the cause and run the same request again, or, when another bank started to hold the subject, use a new request id. A request that covers a whole bank erases one subject: a retry of it for another subject erases nothing and is reported as a failure too, with the code `invalid_argument`, and that subject needs a new request id. A shared key that never existed in the key store is not counted as a destroyed key.

The persona entries and the continuous attribute values of a bank name no subject. An erasure therefore deletes all of them in the bank that the request names and in each other bank it covers that holds an item of the subject when Clio records the denial: the persona entries and preferences with their source reference, and the state and the history of each attribute. In the audit rows of the attribute observations the values become `[erased]`; the rows stay. The declaration of an attribute stays, so new observations are accepted. A bank whose persona content an erasure took refuses later persona writes as `erased_subject`. An archive that was taken before such an erasure and holds any of these rows can no longer be restored, whoever they describe; [the restore refusals](#guarded-restore-drill) name the message.

When the subject id owns nothing in the bank that the request names, these rows of that bank stay, and later persona writes are accepted. Such an id can be mistyped, so check it first. To remove the rows for it too, add `--allow-unknown-subject` to `clio erase` or `clio compliance request-retry`, or `allow_unknown_subject=true` to `erase_request` or `subject_request_retry`. Persona and attribute rows do not count as content of the subject; an item, a belief, a refused sync copy of the subject and a recorded key of the subject in the bank do. A `not_found` answer names the flag when the bank has such rows, and an erasure that completes in another bank it covers gives the same text as `bank_values_kept`. A request keeps its first choice: once the store accepts the flag, a retry finishes the work also without it, and a retry with the flag does not remove rows that the first run kept. Use a new request id for that. `clio erase --dry-run` prints both effects and reads no store, so it does not tell whether the id is known.

An erasure that answers `not_found` closes its request: the state becomes `refused`, with the reason `nothing found, nothing erased`. A retry of that request id, by `clio erase` or by `request-retry`, is refused with `the confirmed request is not in progress, so it authorizes no erasure`, also when the subject has content again. `peer-retry` erases nothing. To erase content that was written later, use a new request id. A request that covers a whole bank is closed in the same way only when the `not_found` answer comes from the first erasure that ran under its id, so check the subject id first and use a new request id for the right one. After an earlier erasure under the id, a subject that is not found closes nothing: the request stays open, and an erasure of the first subject that stopped unfinished can be run again. When the answer is another error, the request is not closed as not found. A request id that an earlier release answered with `not_found` is still open, and a retry of it erases what the bank holds of the subject then.

The close has two steps. When it stops between them, the answer is another error, and the next retry is refused with `the erasure action ... is denied and is never resumed`; that retry finishes the close and erases nothing. When the banks that hold the subject changed in the meantime, the retry is refused for that reason first and the request stays in progress, but no retry of that id erases anything. Do not run two erasures under one request id at the same time: a second one that passed its checks before the close can still finish, and the request is then `refused` although content was erased.

The close does not change the peers of the request. `peer-status` still shows an open peer as pending, and `peer-disposition` still records its evidence. Nothing was erased here, so the close says nothing about a copy that a peer holds.

An erasure is also unfinished while a peer or an action that the request itself records is still open. Copy rows from `request-copy` do not count here; they hold back only the closure of the request. The data and the key of the subject are erased, but the answer is `ok: false` with the code `forbidden` and an `unfinished_reason`, and the CLI exits with code 1. For a removed peer, record `clio compliance peer-disposition` with `removal_evidence` and a `--proof-ref`; `retention_approved` and `unknown` keep the erasure open. Then run the same retry again; it repeats no erasure. An erasure that is not finished always has an `unfinished_reason`.

On PostgreSQL, an erasure can conflict with a concurrent write. It then repeats the transaction that PostgreSQL stopped, up to five times in all. When each attempt fails, the erasure ends with `storage_busy`, also when an earlier run already destroyed a key; run the same retry again.

When the erasure is done but the status of the request cannot be read after it, the answer is a success with `report_unread_reason` and no `unfinished_reason`. Its status fields are the ones from before the run, with what the erasure changed. Do not erase again: remove the cause, then read the request with `clio compliance request-status`. When the answer has both reasons, the erasure is not finished. The other request commands that change a request also answer with a success and `report_unread_reason` when their change is saved but the status cannot be read. While `report_unread_reason` is present, `pending_operator_actions` can miss copy actions and peer denials, so do not use it to decide that nothing is open. One cause is a copy row with a required action that Clio does not know, which an earlier version accepted; record the same copy id again with a valid `--required-action`.

An erasure that covers every bank also closes the shared key, so a bank that never held the subject cannot start to hold it later: its first write is refused as `erased_subject`. This also applies to a bank that the credential of the erasure does not reach. While another bank still holds the subject, the shared key stays open and that first write is accepted, so a caller that can write to a third bank can learn from the later write whether the erasure covered every bank. The answer to the erasure does not tell it. The shared key is closed on purpose, because an open one would take the erased subject back.

An old copy can keep a bank under the shared key although the bank has a key of its own. When a bank outside the request also holds the subject, a request for a bank on the shared key is then refused, because no single key covers it. A request that covers every bank that holds the subject finishes it.

## Step 7: Record a retention exception

Record a request-level retention exception when part of the data stays:

```sh
clio compliance request-exception --request-id r1 --reason retention-hold --actor harness
```

This command also writes into the request's event review, so it needs a compliance-privilege actor.

An open or excepted request yields a partial or refused result, never a full closure. Do not treat a failed event as complete.

## Step 8: Review the events

Read one content-free page of the local events bound to the request:

```sh
clio compliance request-events --request-id r1 --limit 50 --actor harness
```

Resume a longer review with `--cursor C` after the last decimal sequence position. A cursor past the end returns empty rows with `has_more:false`.

Write the ordered review events to a file under destination custody:

```sh
clio compliance review-export --out ./review.txt --actor harness
```

Only a `harness` or `system` actor may export. `--out` needs a path with a parent directory: `./review.txt` works, and a bare name like `review.txt` refuses with `destination has no parent directory`. An export to a path whose parent exists writes the file with mode `0600` and one `seq<TAB>action_id<TAB>state` line per row, where `seq` is the row's sequence position, and a second export to an existing destination refuses with `review file export is refused: destination custody is not available`; record that exported file in your custody list.

## Step 9: Reconcile peer requests

Report the derived peer state slots of one request:

```sh
clio compliance peer-status --request-id r1
```

Reconcile the pending erasure actions a restart left on one request:

```sh
clio compliance peer-retry --request-id r1 --legal-basis OPERATOR_RETRY
```

Record one peer disposition with its durable proof reference:

```sh
clio compliance peer-disposition --request-id r1 --peer-id p1 --disposition removal_evidence --proof-ref ref-1 --actor harness
```

`--disposition` is one of `removal_evidence`, `retention_approved`, or `unknown`. A removed peer needs an explicit disposition before the request can be judged. See the Peers section for what a peers-disabled store returns.

## Step 10: Close only when eligible

Attempt closure for one request only when it is eligible. First record the product-controlled path the closure names as done:

```sh
clio compliance request-path-complete --request-id r1 --product-path ./product.db --actor harness
```

Then attempt the closure itself:

```sh
clio compliance request-close --request-id r1 --product-path ./product.db --actor harness
```

Both commands are privileged: without `--actor harness` or `--actor system` they refuse with `local event review requires a harness or system actor with compliance privilege`, because the CLI's default actor is an agent. Neither needs `--bank` in this walk: `request-start` opened `r1` in the CLI's `default` bank, which is the record's frozen scope bank, and a close from any other bank refuses with `request belongs to another bank`. With the actor, a close refuses while any required action of the request is still open — in this walk copy `c1` from Step 4 is still `pending` — with `request closure refused: OpenCopyAction` and exit 1. It also refuses a request that records no product path at all with `request closure refused: no product path is recorded on this request`, and a path the request does not hold with `request closure refused: UnknownProductPath`. A close is accepted only when the named path is recorded done and no required action — a copy, notice, or delivery, including an un-evidenced peer — is still open; the request then reports `state=Final:Completed` and `request_outcome=completed`, or a partial outcome when the Step 7 retention exception is recorded. Until this walk's open copies are settled, the documented final outcome for closure is the `OpenCopyAction` refusal, so keep the request open and keep treating it as open.

## Archive custody

Keep one local archive of the store and record who holds it. Set the backup directory with `CLIO_BACKUP_DIR`.

Show where archives live and whether the directory is writable:

```sh
clio backup dir
```

Estimate the archive before you create it:

```sh
clio backup create --dry-run
```

Then create it for real:

```sh
clio backup create
```

The create prints per-table counts. On a deployment with no erasure journal yet, the create starts a new empty journal and records it in the archive, so the archive restores. When the erasure journal is damaged or cannot be read, the create still succeeds but prints this warning: `no erasure authority was recorded: the erasure journal is damaged or cannot be read, and a restore of this archive will refuse until a current journal exists`. Fix the journal and create a fresh archive. When the warning comes from Clio 0.2.0 through 0.3.2 after a downgrade, the cause can be a version 2 journal that these releases cannot read: do not edit or delete that journal, upgrade again and create a new backup, because a restore refuses the archive without an authority also after the upgrade.

A create deletes nothing, so `clio backup create --confirm` refuses with `clio backup create --confirm has nothing to confirm: a create deletes nothing`; the tool hints to add `--keep N` when you want old archives pruned.

List the archives:

```sh
clio backup list
```

`backup list` reads snapshots, not a store: passing `--db` refuses with `clio backup list reads snapshots, not a store; --db cannot change the listing`.

Check one archive member by member:

```sh
clio backup verify <id>
```

The verify reports a digest per member and `consistency:"point-in-time"`. When every member passes, it also runs the check of the [guarded restore](#guarded-restore-drill) on the archive and reports the result as `restore_guard`:

- `pass`: the restore guard accepts what the archive carries.
- `refused`: a restore refuses the archive, because it has a member the guard cannot classify or cannot read (`reason` then names the content, for example a value that is not text), or because it carries a usable key of a denied subject. The verify fails with exit code 1, and `reason` holds the reason the restore gives.
- `not_checked`: the guard could not compare the members on this host, for example because the erasure journal is missing or the archive records no erasure authority. The verify keeps the result of its other checks. A restore on this host can refuse the archive, so read `reason` before you depend on it.

The denials are those the erasure journal holds when the verify runs. An erasure after that can change a `pass` to `refused`. The verify does not check the restore target or the custody record, and it creates no journal and no salt.

Passing `--db` to verify refuses with `clio backup verify reads an archive, not a store; --db cannot change the answer`.

## Erasure journal backup and handoff

The erasure journal is the deployment's record of erasure authority. Its path is `CLIO_ERASURE_JOURNAL_FILE` when set, else `<data-dir>/erasure-journal.json` in the store's data directory.

Keep the erasure journal on local storage that stays mounted while Clio runs.

The journal holds hashes only, never subject text. Its shape is a schema version, a deployment id, a generation counter, a salt fingerprint, and one denial entry per erased key slot with its subject hash and banks:

```json
{"schema_version":2,"deployment_id":"<hex>","generation":1,"salt_fingerprint":"<hex>","denials":[{"subject_hash":"<hex>","banks":["<bank>"]}]}
```

An entry for a bank's own key slot also names that bank in `bank`; an entry without `bank` covers the shared key slot of the subject.

The salt behind a `subject_hash` and behind the journal's `salt_fingerprint` is per deployment. When `CLIO_COMPLIANCE_SALT` is set and holds at least 32 bytes, that value is the salt, and a blank or shorter value is a configuration error rather than an unset one. The override's bytes are used exactly as written, with no whitespace trimming, so supply it with no trailing newline. When it is unset, the deployment salt is 32 random bytes provisioned once on first use into an owner-only (`0600`) sidecar file at the journal path plus `.salt`, so with the default journal path it is `<data-dir>/erasure-journal.json.salt`. The sidecar is created once, atomically, and never regenerated; a read, write, permission, or length error fails the operation closed rather than falling back to any published value. The sidecar is read only as one regular file in owner-only mode: a symbolic link at that path, any other kind of file, or a file that grants any group or other access is refused rather than followed or read, and the file is never repaired or replaced. The same salt feeds every tombstone subject hash, journal denial hash, and archive-member hash the deployment writes from now on, and the journal records the fingerprint of the salt it was written under; the fingerprint is a one-way digest of that salt, so it changes per deployment and reveals nothing about the salt. One thing that record does not do by itself: it does not make a journal written under an older salt current. A journal recorded under a salt this host does not resolve — one written before this release under the old compiled-in default, or one whose `<journal>.salt` was replaced — is refused fail-closed instead of being re-hashed under the new salt, so the erasure authority reads as unavailable rather than an erased subject reading as clear. The salt must never be copied into a backup, archive, export, custody bundle, or support bundle: archives never include the journal or its sidecar, and the manifest carries only the fingerprint.

Where the journal's recorded fingerprint does not match the salt this host resolves, `clio backup create` refuses with `the erasure journal at <path> was recorded under a different deployment salt` instead of writing an archive that a restore must reject, and an erase that would append a denial refuses the same way and writes nothing. You have two honest options. The first is to keep the deployment's historical salt: set `CLIO_COMPLIANCE_SALT` to the exact value this deployment used before the change, so the journal's recorded fingerprint matches the salt every process resolves again; a blank value is still a configuration error, not an unset one. That first option only works when the historical value holds at least 32 bytes, because a shorter value is refused as a configuration error. The second is to accept that the denials recorded under the old salt cannot be verified on this host: the journal keeps them, but every read of it answers the erasure authority as unavailable, so treat those subjects as unverified rather than as clear, and expect archives created before the change to stay refused at restore for the same reason. A historical salt shorter than 32 bytes leaves only the second option: it cannot be set through `CLIO_COMPLIANCE_SALT` at all, so that journal's recorded denials stay unverifiable on this build, and the honest choice is to treat those subjects as unverified rather than clear; if the deployment needs appendable denials again, start under a new 32-byte salt while accepting that the old denials are not comparable. Neither option is deleting the journal, deleting its sidecar, or writing a denial by hand to make a refusal go away.

No CLI command backs up or hands off the journal file. The file copy is yours: your copy is both the journal file and its `<journal>.salt` sidecar, and a handoff without the sidecar is an incomplete handoff. Shipped commands do read and write the journal in place: `backup create` reads the live journal to record the archive's erasure authority, every confirmed erasure appends a denial entry to it, and the guarded restore reads it before any content becomes readable.

The live journal file is the erasure authority. If a stale handoff copy is swapped in as the live journal file, a pre-erasure archive can restore and make erased content readable again, so the current journal file must stay in place and handoff copies must never replace it silently. Why this gap is yours to guard: the handoff copy is an owner-held file, and no shipped tool watches the live file or pins it in place. A future release owns stronger pinning.

Each erasure appends a denial entry to the journal and bumps its generation. An erasure that removes the persona and attribute rows of a bank, or that keeps them for an unknown subject, also appends entries that name no bank and hold only a hash; each entry bumps the generation by one. A repeated erasure appends the entry of the bank again, so the generation also moves when no key is left to destroy. Copy the journal again after every erasure so the copy matches the store.

Before you make a handoff copy or attempt a restore, record the live journal's `generation` and `salt_fingerprint` from the journal file. The fingerprint is a one-way digest of the deployment's salt, and that salt is the configured `CLIO_COMPLIANCE_SALT` or the recorded `<journal>.salt` sidecar, so the same journal read on a host whose salt differs yields a different fingerprint. Compare the recorded values against the handoff copy's values, and compare the generation against the archive's claimed generation, before you go on. Stop on any mismatch instead of restoring: a restore on a host whose salt differs from the archive's salt is refused, because the archive's recorded fingerprint cannot match that deployment's salt. The restore guard already enforces part of this check: it refuses an archive that claims a generation newer than the live authority's, and it refuses an archive whose salt fingerprint is missing or differs from the deployment's. What is still yours alone: no tool compares your handoff copy against the live journal file, and no tool checks that the live file is genuine. A future release owns turning the handoff-copy check into an enforced one.

Before you restore, run the journal check from the Erasure journal backup and handoff section: record the live journal's `generation` and `salt_fingerprint`, compare them against your handoff copy and the archive's claimed generation, compare the handoff copy's salt — the `<journal>.salt` sidecar file or the configured `CLIO_COMPLIANCE_SALT`, whichever this host uses — against the salt this host will use, and stop on any mismatch instead of restoring.

## Guarded restore drill

The restore guard keeps erased subjects from coming back through an archive. Take an archive while the journal is current, then run the drill:

```sh
clio backup restore --latest --yes
```

The guard refuses before any content becomes readable, in these observed cases:

- An archive that still carries usable key material for a currently denied subject refuses with `an archive member carries usable key material for a currently denied subject`.
- A journal file that is missing refuses with `the erasure journal is missing`.
- A journal copied before a later erasure refuses before old content becomes readable, in two observed ways. If the archive claims a newer generation than the live journal, the refusal is `the archive claims a generation newer than the live authority's`. If the archive is of the same generation and still carries usable key material for a denied subject, the refusal is `an archive member carries usable key material for a currently denied subject`.
- An archive taken before any journal existed refuses with `the archive records no erasure authority`.
- An archive that holds persona or attribute rows of a bank, taken before an erasure that removed the rows of that bank, refuses with `an archive member carries persona or attribute rows of a bank whose rows an erasure took after the archive was made`. Sync copies and audit rows that still hold such a value count. An archive taken after that erasure restores. The evidence is the shipped tests, not this walk.

The guard refuses on usable key material, not on bare presence. A backup taken from a store after its erasure keeps only content-free records for the denied subject — a destroyed key slot, a tombstone, or a ciphertext row without a usable DEK — and those restore cleanly because no key in the archive can make the content readable again. An archive that still carries the subject's key is refused as a whole, and so is an archive that omits its key store: the restore leaves the target's key store in place in that case, so it cannot prove the reference unreadable and refuses with `an archive member references a currently denied subject and the archive carries no key store to prove it unreadable`. A member the guard cannot classify refuses too. The shipped restore-guard and archive-presence scenarios document both the allowed content-free restore and the refusal.

A sync copy that records no owner, or a graph link for which the store knew no subject of the linked items, can hold content of any subject of its bank. The erasure of one bank blanks such a copy when it names an erased record or holds a triple change, and keeps every other journal copy with no known owner. While the subject's key is live in another bank, a new backup that carries its key store is then refused with `an archive member carries usable key material for a currently denied subject`. The backup restores again after a sync run that can open a copy with no recorded owner, because that run records its owner or blanks it, or after the subject is erased in every bank. A sync run does not look again at a graph link that already names its items, so for a link in the journal only the erasure in every bank helps. The close of an item that the store never held, with an owner recorded that names only that item, blocks no backup, also when it was refused or arrived sealed with a sync key. Another refused change of an item, a belief, a task or a failure that arrived sealed and in which the node found no subject is blanked by an erasure that covers its bank, and is stored without content when it arrives after an erasure. One that an earlier version stored after the erasure can still block a backup, until a later erasure covers its bank or the subject is erased in every bank. Check a new backup with a restore into a scratch store after the erasure of one bank. The evidence is the shipped tests in `crates/clio/tests/old_archive_restore/bank_slot_names.rs`, not this walk.

A refusal is not a defect: do not strip markers, reset the journal, or fabricate new authority to make a restore pass.

Give each database its own key store. A restore replaces the whole key store with the copy in the archive, which is made for one database. When several databases use one `CLIO_KMS_FILE`, the restore of one of them removes the keys that only the others use, and what those keys seal can then no longer be read. A key that is destroyed in the key store in place stays destroyed after the restore, also when the archive holds it, and what it seals cannot be read. A damaged key store is replaced, and its destroyed keys are then not known. One that is locked, that cannot be read, or that has a format this Clio does not read refuses the restore before anything is replaced. Before it asks for confirmation, and also with `--yes`, the restore plan says how many keys of the key store in place are not in the archive. If another database uses that key store, stop there and [give each database its own](#separate-a-shared-key-store) first.

The passing control: a second store that shares the same current journal and holds no denied-subject references restores cleanly with `clio backup restore --yes` and exits 0. The restore takes a pre-restore snapshot, replaces the key store, and keeps unrelated subjects readable; a survivor item was still present after the restore when checked with `clio inspect`.

Caveat: supported Clio restore refuses old or missing authority, but an operator-held old archive may still be readable outside supported Clio restore. Keep every archive under recorded custody like any other copy. An archive taken before an erasure can also hold old sync push positions, which name the id of the last pushed record, and the id of a link or of a persona entry can hold text a caller wrote; no erasure rewrites an archive, so delete the archives that must not keep such an id.

### Separate a shared key store

Do this for databases that use one key store file:

1. Stop every process that uses the file: each `clio mcp` server, each `clio sync serve`, and every scheduled command.
2. Copy the file once for each database. If a `-journal` file of the same name is beside it, copy that too, as `<copy>-journal`. Do not give one of these databases a new, empty key store: it cannot read what the keys of the file seal.
3. Set `CLIO_KMS_FILE` to the copy of each database, for every process that opens that database.
4. Each copy still holds every key of the file. For each database, run `clio backup create`, then `clio backup restore` with the id that the create printed. The restore replaces the copy with a key store that keeps, of the keys of one bank and subject, only those that this database records. The restore plan counts the keys that it takes out; no other database uses the copy. When the report prints a command that rebuilds the index, run it.
5. Start the processes and check that each database reads its content. Then delete the shared file, and keep each copy and each archive under recorded custody.

After these steps some keys are still in more than one copy: the key of a bank and subject that more than one of these databases records, and every key that is not of one bank and subject, such as the shared key of a subject from a release before 0.4.0. An erasure that destroys one of these keys does so only in the copy that you erase through. So after an erasure through one of these databases, erase the same subject of the same bank through each of the others, also one that you expect to hold nothing of it, and then take a new backup of each.

These databases need no erasure journals of their own. Keep the journal that each one uses, and do not give one a new, empty journal: it holds none of the erasures made before. When they use one journal, a new backup of a database that still holds the key of an erased subject is refused at restore with `an archive member carries usable key material for a currently denied subject`, until you erase the subject through that database. When they use separate journals, the journal of that database does not record the erasure: its backups restore as before, and it still reads the content until you erase the subject through it. An archive that any of these copies made before the erasure holds the key too, and a journal that records the erasure refuses it.

## Peers

With peers disabled, the core path still runs. The request reports `peer_enablement:"not_applicable"` at start, `peer-status` returns the bare report `{"ok":true}` because there are no peer slots, and `peer-disposition` for a peer id refuses with ``no peer action row exists for request `r1` peer `p1` `` because the peers-disabled store has no peer rows.

When a request requires enabled peers, the shipped behavior is that an offline peer stays pending, a reconnecting peer is denied before it can read or replay, and a removed peer needs an explicit disposition. The shipped acceptance tests document the delivery and replay parts; the CLI walk below proves the rest on a fresh local sample database.

### Two-peer drill

A two-peer drill is reachable from the shipped CLI. Two shipped commands create the enabled peer records, both run and observed on a fresh local sample database: `clio auth token add --label peer-a --actor user --bank default -o json` once per peer (each credential record becomes one enabled peer, and the verb refuses `--db` because it manages the token file, not a store), and `clio config set sync.omit false --scope deployment -o json` (which brings sync into play, the condition the request opener checks before treating records as peers). Then `clio auth token list -o json` shows both records.

The request then opens with peers required, run and observed on the same sample database: `clio compliance request-start --request-id r1 --kind erasure --subject-id s1 --verification verified --actor harness -o json` returns `"peer_enablement":"required"` with one pending slot per record, `"peers":{"peer-a":"pending","peer-b":"pending"}`, frozen at start.

Per-peer behavior from the same walk, each observed in command output: `clio compliance peer-status --request-id r1 --actor harness -o json` returns `{"ok":true,"peer-a":"pending","peer-b":"pending"}`, the offline default. `clio compliance peer-retry --request-id r1 --legal-basis gdpr-art17 --actor harness -o json` succeeds but changes no CLI-visible slot. `clio compliance peer-disposition --request-id r1 --peer-id peer-a --disposition removal_evidence --actor harness -o json` accepts `removal_evidence`, `retention_approved`, or `unknown` for an existing peer row (the `removed` spelling refuses as a usage error), and an unknown peer id refuses with ``no peer action row exists for request `r1` peer `p9` ``. Both dispositions in this walk recorded no `--proof-ref`, and a `removal_evidence` disposition without a proof reference does not settle the peer slot. A proof-bearing disposition does settle it; the shipped test `crates/clio/tests/cross_path_compliance/scenario_all_bank_peer.rs` walks that case. After both dispositions, `peer-status` and `request-status` still show the slots `pending` and `technical_completion` `pending`, so do not read closure progress from a disposition alone. `clio compliance request-events --request-id r1 --actor harness -o json` returned zero rows for this walk, and `clio compliance request-close --request-id r1 --product-path prod/x --actor harness` still refuses with `request closure refused: no product path is recorded on this request`, unchanged by the two-peer setup.

Three behaviors stay outside this CLI walk, and the shipped tests in `crates/clio/tests/peer_erasure_acceptance/` carry them: peer delivery and replay denial (no CLI command delivers to a peer or replays a peer result; `scenarios_peer.rs` and `scenarios_replay.rs` cover it), visibility of a recorded disposition in a CLI read (`scenarios_disposition.rs`), and per-peer event rows (none appeared in `request-events` during the walk).

## Known limitations

Each recorded gap names what is missing, why, and who owns the debt.

`clio compliance request-close` is a privileged verb whose refusal text names an internal closure block instead of the next operator step. What is missing: a refused close reports the block's own name, so an open required action refuses with `request closure refused: OpenCopyAction` and a path the request does not hold refuses with `request closure refused: UnknownProductPath`, and no shipped read lists the product paths a request records. Why: the refusal is built from the closure block value, and the request status view reports state, technical completion, pending operator actions, outcome, peers, verification, deadline, and exception but not the path slots. A future release owns an operator sentence per block and a path read. Until then, record each path as you complete it beside the request, read a block name as the reason the close was refused, and take Step 10 as the observed behavior of the verb and the actor it requires.

A direct confirmed `clio erase` refuses with `this key store holds no key for the subject, so the erasure cannot destroy it; erase through the key store that sealed the subject (CLIO_KMS_FILE)` when the database keeps a live key row for the subject but the key store in use holds no key for it. This happens when one Postgres database is reached through two host names (a name and its address), because each name resolves its own key store. What is missing: one key store per database whatever name reaches it. Why: the key-store name comes from the address, and no address parser can tell that two host names reach one server. Until then, set `CLIO_KMS_FILE` to the key store that sealed the subject, or reach the database through the host name that wrote it, and retry. A key store that was lost refuses the same way, although its content is already unreadable.

A refused erasure can still leave a denial. What is missing: the erasure asks for the banks, the keys, and whether there is anything to erase before it records the denial, and checks them again when it destroys the key. A bank that starts to hold the subject between the two, or that changes its key, stops the erasure after the denial was recorded. Why: the denial has to be on disk before the key is lost, and it is in a file outside the database transaction. While it stands, sync changes for the subject are refused on that key, and a backup that still has the key cannot be restored. Until then, open a new request that covers every bank that holds the subject and run it to the end; the erased state then agrees with the denial. Do not edit the denial journal.

A `not_found` answer can also have recorded a denial, although such an erasure normally records none. What is missing: the same second check finds nothing when the last content of the subject disappears between the first check and the erasure. Why: the denial is already on disk then, as above. The request is closed, and the denial stays. While it stands, sync changes for the subject are refused on that key, and a backup that still has the key cannot be restored. Until then, if the subject has content again, erase it with a new request id. Do not edit the denial journal.

## What is next

This runbook grows a section only after that section is walked on a fresh local sample database. The walk now covers the full subject request, archive custody, journal backup and handoff, and the guarded restore drill. Where a behavior was documented from the shipped tests instead of a local run, the text says so.