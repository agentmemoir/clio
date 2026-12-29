// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0

use super::*;

#[test]
fn a_url_that_reads_one_way_keeps_all_but_its_passwords() {
    for (address, shown) in [
        (
            "postgres://u:s3cr3t@db:5432/clio?sslmode=verify-full&password=s3cr3t",
            "postgres://***@db:5432/clio?sslmode=verify-full&password=***",
        ),
        (
            "postgresql://db/clio?password=s3\"cr3t&connect_timeout=5",
            "postgresql://db/clio?password=***&connect_timeout=5",
        ),
        ("mysql://u:s3cr3t@h/db", "mysql://***@h/db"),
        ("postgres://u@h1,h2/clio", "postgres://u@h1,h2/clio"),
        ("host=/tmp dbname=clio", "host=/tmp dbname=clio"),
        ("/data/clio.db", "/data/clio.db"),
    ] {
        assert_eq!(shown_database_address(address), shown, "{address}");
    }
}

#[test]
fn an_address_that_does_not_read_one_way_is_hidden_whole() {
    for address in [
        "postgres://u:s3/cr3t@h/db",
        "postgres://u:s3?cr3t@h/db",
        "postgres://u:s3#cr3t@h/db",
        "postgres://u:s3 cr3t@h/db",
        "postgres://u:s3\ncr3t@h/db",
        "postgres://u:s3@cr3t@h/db",
        "postgres://u:s3cr3t",
        "postgres://h/db?password=s3&cr3t",
        "postgres://h/db?password=s3&cr3t=x",
        "postgres://h/db?pass%77ord=s3cr3t",
        "password=\"s3\"cr3t",
        "application_name='password=' password='s3cr3t'",
        "host=h password = s3\ncr3t",
        "host=h password=s3://cr3t",
        "u:s3cr3t@h/db",
    ] {
        assert_eq!(shown_database_address(address), "***", "{address}");
    }
}
