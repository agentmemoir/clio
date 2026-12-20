// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of the declared Postgres bootstrap
//! objects: a reopen restores every dropped trigger, index and foreign key, and
//! a foreign key that existing rows block refuses the open without deleting rows.
//!
//! ## Owns
//! - Test-only. Never compiled into production builds.
//! - The restore-on-reopen regressions for triggers, indexes and foreign keys
//! - The refusal regression for a foreign key over orphan rows
//! - The guard that every REFERENCES in the migrate SQL is a probed foreign key
//!
//! ## Does not own
//! - The probe and restore code (`postgres_bootstrap_objects`)
//! - The bootstrap pass and its stamp (`postgres_bootstrap`)
//!
//! ## Boundary
//!
//! Changes to what a reopen must restore belong here. Changes to the
//! restore mechanism do not.
//!
//! Every case runs in a private schema (`ScopedSchema`).

use super::{DECLARED_FOREIGN_KEYS, declared_index_names, declared_objects_present};
use crate::dek::{DekProvider, LocalDevKms};
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::migrate::{SQL_COMPLIANCE_SLOTS, SQL_CORE, SQL_VECTORS_POSTGRES};
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres::PostgresStore;
use clio_types::ErrorCode;
use std::fmt::Write as _;
use std::sync::Arc;

/// Whether every declared object exists in the store's schema.
fn all_declared_present(store: &PostgresStore) -> bool {
    let space = store.space().clone();
    store
        .with_client(|client| declared_objects_present(client, &space))
        .expect("probe declared objects")
}

/// Drop every trigger in the scoped schema, and every declared index and foreign key.
const DROP_EVERYTHING: &str = "
DO $$
DECLARE r record;
BEGIN
  FOR r IN SELECT c.relname, t.tgname FROM pg_trigger t
           JOIN pg_class c ON c.oid = t.tgrelid
           WHERE NOT t.tgisinternal AND c.relnamespace = current_schema()::regnamespace
  LOOP
    EXECUTE format('DROP TRIGGER %I ON %I', r.tgname, r.relname);
  END LOOP;
END $$;
";

#[test]
fn a_reopen_restores_every_dropped_declared_object() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    let space = store.space().clone();
    drop(store);

    let mut sql = String::from(DROP_EVERYTHING);
    for name in declared_index_names(&space) {
        let _ = writeln!(sql, "DROP INDEX IF EXISTS {name};");
    }
    for fk in DECLARED_FOREIGN_KEYS {
        let _ = writeln!(
            sql,
            "ALTER TABLE {} DROP CONSTRAINT IF EXISTS {};",
            fk.table,
            fk.name()
        );
    }
    schema.execute(&sql).expect("drop every declared object");

    let reopened = schema.open();
    assert!(
        all_declared_present(&reopened),
        "a reopen must restore every dropped declared trigger, index and foreign key"
    );
}

#[test]
fn dropping_items_restores_the_surviving_foreign_keys_on_reopen() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    drop(schema.open());
    schema
        .execute("DROP TABLE items CASCADE")
        .expect("drop items");

    let reopened = schema.open();
    assert!(all_declared_present(&reopened));
    // The cascade from items to item_embeddings is back, not only the name.
    assert_eq!(
        schema
            .query_value(
                "SELECT confdeltype::text FROM pg_constraint
                 WHERE conname = 'item_embeddings_item_id_fkey'
                   AND conrelid = 'item_embeddings'::regclass"
            )
            .unwrap(),
        Some("c".to_owned())
    );
}

#[test]
fn a_foreign_key_that_orphan_rows_block_refuses_the_open_and_keeps_the_rows() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    drop(schema.open());
    schema
        .execute(
            "ALTER TABLE triples DROP CONSTRAINT triples_item_id_fkey;
             INSERT INTO triples (id, bank_id, item_id, subject, predicate, object_ciphertext,
                                  epistemic_kind, valid_from, tx_from, created_at)
             VALUES ('orphan', 'b1', 'ghost', 's', 'p', 'c', 'fact', 't0', 't0', 't0');",
        )
        .expect("leave an orphan triple");

    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let Err(err) = PostgresStore::open(schema.url(), kms) else {
        panic!("an open over an orphan row must refuse");
    };
    assert_eq!(err.code, ErrorCode::ConfigCorrupt);
    assert!(err.message.contains("triples_item_id_fkey"), "{err}");
    assert_eq!(
        schema
            .query_value("SELECT count(*)::text FROM triples WHERE id = 'orphan'")
            .unwrap(),
        Some("1".to_owned()),
        "the refused open must not delete the orphan row"
    );
}

/// Every REFERENCES in the migrate SQL is a foreign key the bootstrap probes.
#[test]
fn every_sql_reference_is_a_probed_foreign_key() {
    let references: usize = [SQL_CORE, SQL_VECTORS_POSTGRES, SQL_COMPLIANCE_SLOTS]
        .iter()
        .map(|sql| sql.matches("REFERENCES").count())
        .sum();
    // item_embeddings declares its reference in the vector DDL, not in the SQL files.
    let declared = DECLARED_FOREIGN_KEYS
        .iter()
        .filter(|fk| fk.table != "item_embeddings")
        .count();
    assert_eq!(
        references, declared,
        "every REFERENCES in the SQL must be a probed foreign key"
    );
}
