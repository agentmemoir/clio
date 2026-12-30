// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the devices and the records the send queue tests
//! push: one device on either backend, and one record of each feed kind with a
//! change stamp the test chooses.
//!
//! ## Owns
//! - [`Device`], and the two backends it opens on
//! - One write of each feed kind
//!
//! ## Does not own
//! - Any assertion about a push (`client_feed_queue_tests`)
//! - The serving node (`client_tests`)
//!
//! ## Boundary
//!
//! A new feed kind normally requires a change here. A new rule should not.
//!
//! Test-only. Never compiled into production builds.

use crate::apply_fixtures::{edge, item};
use crate::client::client_tests::{TOKEN, paired_cfg, paired_key, sqlite};
use crate::client::{SyncClientConfig, push};
use crate::client_feed_package_fixtures::{
    belief, failure_record, preference, stable_entry, task_record,
};
use crate::credential_fixtures::scoped_store;
use crate::protocol::BankSyncStatus;
use crate::server::{SyncServer, SyncServerOptions, sync_serve};
use clio_store::{
    AssocEdgeRecord, BatchStore, BatchWrite, BeliefStore, ComplianceStore, DekProvider,
    HistoryStore, LocalDevKms, OpaqueItemRecord, PersonaStore, PostgresStore, ScopedSchema,
    SqliteStore, Store, SyncJournalRow, SyncStore,
};
use clio_types::{
    BeliefObject, ConfidenceEntry, EpisodicType, EpistemicKind, FailureRecord, ItemKind,
    MemoryItem, PersonaPreference, PersonaStableEntry, SourceType, TaskRecord, TripleRecord,
};
use std::sync::Arc;

pub(crate) const BANK: &str = "bqueue";

/// The time of a record that is written after a later one was pushed.
pub(crate) const OLD: &str = "2026-01-01T00:00:00Z";
/// The time of the records the first push sends.
pub(crate) const RECENT: &str = "2026-03-01T00:00:00Z";

/// The time a triple starts, before every close.
const FIRST: &str = "2025-12-01T00:00:00Z";

/// The feed kinds whose change stamp is the time the caller gives, with the wire kind
/// of each. A persona write is stamped with the time it runs.
pub(crate) const DATED: [(&str, &str); 6] = [
    ("item", "item"),
    ("assoc_edge", "assoc_edge"),
    ("triple", "triple"),
    ("belief", "belief"),
    ("task", "task"),
    ("failure", "failure"),
];

/// Every store surface a device writes through.
pub(crate) trait Records:
    Store
    + BatchStore
    + SyncStore
    + PersonaStore
    + HistoryStore
    + BeliefStore
    + ComplianceStore
    + 'static
{
}
impl Records for SqliteStore {}
impl Records for PostgresStore {}

/// One pushing device. `writer` is a second handle on the same database, as another
/// process has.
pub(crate) struct Device<S> {
    pub(crate) store: Arc<S>,
    pub(crate) writer: Arc<S>,
}

pub(crate) fn on_sqlite(scenario: impl FnOnce(&Device<SqliteStore>)) {
    let store = sqlite();
    scenario(&Device {
        writer: Arc::clone(&store),
        store,
    });
}

pub(crate) fn on_postgres(scenario: impl FnOnce(&Device<PostgresStore>)) {
    let _guard = clio_store::lock_pg_test();
    scenario(&postgres_device(&scoped_schema()));
}

/// Two devices, each in its own schema, under one hold of the test database.
pub(crate) fn on_postgres_pair(
    scenario: impl FnOnce(&Device<PostgresStore>, &Device<PostgresStore>),
) {
    let _guard = clio_store::lock_pg_test();
    let (first, second) = (scoped_schema(), scoped_schema());
    scenario(&postgres_device(&first), &postgres_device(&second));
}

fn scoped_schema() -> ScopedSchema {
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    ScopedSchema::new(&url)
}

fn postgres_device(schema: &ScopedSchema) -> Device<PostgresStore> {
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let open = || Arc::new(PostgresStore::open(schema.url(), Arc::clone(&kms)).expect("postgres"));
    Device {
        store: open(),
        writer: open(),
    }
}

impl<S: Records> Device<S> {
    pub(crate) fn config(&self, addr: &str) -> SyncClientConfig {
        SyncClientConfig {
            store: self.store.clone(),
            sync: self.store.clone(),
            ..paired_cfg("dev-a", &sqlite(), addr)
        }
    }

    /// Push the bank once.
    pub(crate) fn push(&self, addr: &str) -> BankSyncStatus {
        let report = push(&self.config(addr), &[BANK.to_owned()]).expect("push");
        report.into_iter().next().expect("one bank")
    }

    pub(crate) fn queued(&self) -> i64 {
        self.store.send_queue_count(BANK).expect("queue count")
    }

    pub(crate) fn write_item(&self, id: &str, subject: &str, stamp: &str) {
        self.writer
            .create_memory_item(&item(BANK, id, subject, stamp, id), "agent")
            .expect("item");
    }

    /// Restore an item from the ciphertext bundle of another device, whose key this
    /// device does not have.
    pub(crate) fn write_unopenable_item(&self, id: &str, stamp: &str) {
        let content_cipher = LocalDevKms::new()
            .encrypt("item.content", id, "s-other", b"content")
            .expect("seal")
            .to_storage_string();
        let at = || stamp.to_owned();
        let item = OpaqueItemRecord {
            id: id.into(),
            bank_id: BANK.into(),
            subject_id: "s-other".into(),
            kind: "semantic".into(),
            category: Some("task_spec".into()),
            episodic_type: None,
            epistemic_kind: "fact".into(),
            source_type: None,
            confidence: None,
            admission_score: None,
            source_ref: None,
            valid_from: at(),
            valid_until: None,
            tx_from: at(),
            tx_until: None,
            created_at: at(),
            updated_at: at(),
            content_cipher,
        };
        let actor = "import".into();
        self.writer
            .apply_batch(&[BatchWrite::PutOpaqueItem { item, actor }])
            .expect("restore");
    }

    pub(crate) fn write_belief(&self, id: &str, stamp: &str) {
        let first = ConfidenceEntry::new(stamp, 0.7, "ev", SourceType::UserStated).expect("entry");
        let belief = BeliefObject {
            bank_id: BANK.into(),
            proposition: format!("proposition {id}"),
            confidence_history: vec![first],
            created_at: stamp.into(),
            updated_at: stamp.into(),
            ..belief(id)
        };
        self.writer.create_belief(&belief, "agent").expect("belief");
    }

    /// Write one record of every feed kind, each named after `tag` and stamped
    /// `stamp` where the caller gives the time.
    pub(crate) fn write_every_kind(&self, tag: &str, stamp: &str) {
        let name = |record: &str| format!("{tag}-{record}");
        self.write_item(&name("item"), "s1", stamp);
        self.write_item(&name("item-end"), "s1", stamp);
        self.write_edge(&name("edge"), &name("item"), stamp);
        self.write_closed_triple(&name("triple"), stamp);
        self.write_belief(&name("belief"), stamp);
        self.write_task(&name("task"), stamp);
        self.write_failure(&name("failure"), stamp);
        self.write_stable(&name("stable"));
        let state = PersonaPreference {
            bank_id: BANK.into(),
            ..preference(&name("preference"))
        };
        self.writer
            .put_preference_state(&state, "agent")
            .expect("preference");
    }

    pub(crate) fn write_stable(&self, key: &str) {
        let entry = PersonaStableEntry {
            bank_id: BANK.into(),
            ..stable_entry(key)
        };
        self.writer
            .put_stable_entry(&entry, "agent")
            .expect("stable entry");
    }

    fn write_edge(&self, id: &str, item: &str, stamp: &str) {
        let edge: AssocEdgeRecord = edge(BANK, id, item, &format!("{item}-end"), stamp);
        self.writer.put_assoc_edge(&edge).expect("edge");
    }

    fn write_closed_triple(&self, id: &str, stamp: &str) {
        self.write_triple(id, id, FIRST, Some(stamp));
    }

    /// Write one edge of the fact `subject` that begins at `start` and ends at `end`.
    pub(crate) fn write_triple(&self, id: &str, subject: &str, start: &str, end: Option<&str>) {
        let (item, triple) = edge_of(id, subject, start, start, end.unwrap_or(start));
        self.add_triple(&item, &triple, false);
        if let Some(end) = end {
            self.writer
                .triple_end(BANK, subject, "uses", None, end, end)
                .expect("triple close");
        }
    }

    /// Write one open edge of the fact `subject` that begins at `start` and is
    /// recorded at `recorded`, replacing the edge that is open.
    pub(crate) fn record_triple(&self, id: &str, subject: &str, start: &str, recorded: &str) {
        self.record_triple_of("s1", id, subject, start, recorded);
    }

    /// [`Self::record_triple`] with a carrier item of the data subject `owner`.
    pub(crate) fn record_triple_of(
        &self,
        owner: &str,
        id: &str,
        subject: &str,
        start: &str,
        recorded: &str,
    ) {
        let (mut item, triple) = edge_of(id, subject, start, recorded, recorded);
        item.subject_id = owner.into();
        self.add_triple(&item, &triple, true);
    }

    /// Write one edge of the fact `subject` that begins at `start`, is stated to end at
    /// `end` and is recorded at `recorded`.
    pub(crate) fn state_triple(
        &self,
        id: &str,
        subject: &str,
        start: &str,
        end: &str,
        recorded: &str,
    ) {
        let (item, mut triple) = edge_of(id, subject, start, recorded, recorded);
        triple.valid_until = Some(end.into());
        self.add_triple(&item, &triple, false);
    }

    fn add_triple(&self, item: &MemoryItem, triple: &TripleRecord, supersede: bool) {
        self.writer
            .commit_triple_add(item, triple, supersede, "agent")
            .expect("triple");
    }

    pub(crate) fn write_task(&self, id: &str, stamp: &str) {
        let item = carrier(&format!("{id}-carrier"), EpisodicType::Task, stamp);
        let task = TaskRecord {
            bank_id: BANK.into(),
            item_id: item.id.clone(),
            created_at: stamp.into(),
            ..task_record(id, &format!("{id}-row"))
        };
        self.writer
            .commit_task_upsert(&item, &task, "agent")
            .expect("task");
    }

    pub(crate) fn write_failure(&self, id: &str, stamp: &str) {
        let mut item = carrier(&format!("{id}-carrier"), EpisodicType::Failure, stamp);
        item.epistemic_kind = EpistemicKind::Belief;
        item.source_type = Some(SourceType::AgentInferred);
        let failure = FailureRecord {
            bank_id: BANK.into(),
            item_id: item.id.clone(),
            created_at: stamp.into(),
            ..failure_record(id, id)
        };
        self.writer
            .commit_failure_record(&item, &failure, "agent")
            .expect("failure");
    }
}

/// An open edge of the fact `subject` with its carrier item.
pub(crate) fn edge_of(
    id: &str,
    subject: &str,
    start: &str,
    recorded: &str,
    stamp: &str,
) -> (MemoryItem, TripleRecord) {
    let item = carrier(&format!("{id}-carrier"), EpisodicType::Triple, stamp);
    let triple = TripleRecord {
        id: id.into(),
        bank_id: BANK.into(),
        item_id: item.id.clone(),
        subject: subject.into(),
        predicate: "uses".into(),
        object: "tool".into(),
        epistemic_kind: EpistemicKind::Fact,
        source_type: None,
        confidence: None,
        valid_from: start.into(),
        valid_until: None,
        tx_from: recorded.into(),
        tx_until: None,
        snapshot_ref: None,
        gist_ref: None,
        context: None,
        created_at: stamp.into(),
        updated_at: None,
    };
    (item, triple)
}

fn carrier(id: &str, episodic: EpisodicType, stamp: &str) -> MemoryItem {
    MemoryItem {
        kind: ItemKind::Episodic,
        category: None,
        episodic_type: Some(episodic),
        ..item(BANK, id, "s1", stamp, id)
    }
}

/// Serve `store` as a node that holds the sync key, so it applies what it receives.
pub(crate) fn serve_keyed<S: Records>(store: &Arc<S>) -> SyncServer {
    let credentials = scoped_store("queue-serve", TOKEN, &[BANK]);
    let mut server = sync_serve(SyncServerOptions {
        bind: "127.0.0.1:0".into(),
        store: store.clone(),
        sync: store.clone(),
        kms: Arc::new(LocalDevKms::new()),
        banks: vec![BANK.to_owned()],
        token_file: Some(credentials.path().to_path_buf()),
        dev_mode: false,
        allow_public_bind: false,
        ttl_secs: None,
        deadline_secs: None,
        max_envelope_skew_secs: None,
        device_id: "srv-1".into(),
        sync_key: Some(Arc::new(paired_key())),
        tls: None,
    })
    .expect("serve");
    server.keep_token_store(credentials);
    server
}

/// The rows the serving node holds.
pub(crate) fn served(server: &SqliteStore) -> Vec<SyncJournalRow> {
    server.journal_list_since(BANK, 0, 2000).expect("journal")
}

/// How many rows of `kind` written at `stamp` the serving node holds.
pub(crate) fn served_at(server: &SqliteStore, kind: &str, stamp: &str) -> usize {
    served(server)
        .iter()
        .filter(|row| row.entity_kind == kind && row.transaction_time == stamp)
        .count()
}
