#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use bookie_core::{DatabaseDriver, Value};
use drivers_redis::RedisDriver;

use crate::{opts, start_redis};

async fn seed_key_types(connection: &mut redis::aio::MultiplexedConnection) {
    for command in [
        vec!["SET", "k_string", "hello"],
        vec!["SET", "k_empty", ""],
        vec!["HSET", "k_hash", "field", "value"],
        vec!["RPUSH", "k_list", "a", "b"],
        vec!["SADD", "k_set", "m"],
        vec!["ZADD", "k_zset", "1", "z"],
        vec!["XADD", "k_stream", "*", "f", "v"],
    ] {
        let mut cmd = redis::cmd(command[0]);
        for argument in &command[1..] {
            cmd.arg(*argument);
        }
        cmd.query_async::<redis::Value>(connection).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires docker"]
async fn every_key_type_lists_with_type_and_complete_or_unavailable_value() {
    let (_container, host, port) = start_redis().await;
    let native = redis::Client::open(format!("redis://{host}:{port}/0")).unwrap();
    let mut native_connection = native.get_multiplexed_async_connection().await.unwrap();
    seed_key_types(&mut native_connection).await;

    let connection = RedisDriver.connect(opts(&host, port, "0")).await.unwrap();
    let rows = connection.fetch_rows(None, "db0", 0, 50).await.unwrap().rows;
    let find = |key: &str| {
        rows.iter()
            .find(|row| row[0] == Value::Text(key.into()))
            .unwrap_or_else(|| panic!("{key} is listed"))
            .to_vec()
    };

    assert_eq!(find("k_string")[1], Value::Text("string".into()));
    assert_eq!(find("k_string")[4], Value::Text("hello".into()));
    assert_eq!(find("k_empty")[1], Value::Text("string".into()));
    assert_eq!(find("k_empty")[4], Value::Text(String::new()));
    assert_eq!(find("k_hash")[1], Value::Text("hash".into()));
    assert_eq!(find("k_hash")[3], Value::Int(1));
    assert_eq!(find("k_list")[3], Value::Int(2));
    assert_eq!(find("k_set")[3], Value::Int(1));
    assert_eq!(find("k_zset")[3], Value::Int(1));
    for key in ["k_hash", "k_list", "k_set", "k_zset", "k_stream"] {
        assert!(
            matches!(find(key)[4], Value::Undecodable(_)),
            "{key} has no complete value"
        );
    }
    assert_eq!(find("k_string")[2], Value::Int(-1), "no expiry is reported as -1");
}

#[tokio::test]
#[ignore = "requires docker"]
async fn read_only_acl_can_browse_and_refetch_strings_without_transaction_commands() {
    let (_container, host, port) = start_redis().await;
    let native = redis::Client::open(format!("redis://{host}:{port}/0")).unwrap();
    let mut admin = native.get_multiplexed_async_connection().await.unwrap();
    seed_key_types(&mut admin).await;
    redis::cmd("ACL")
        .arg("SETUSER")
        .arg("bookie_ro")
        .arg("reset")
        .arg("on")
        .arg(">read-only-test")
        .arg("~*")
        .arg("+@read")
        .arg("+ping")
        .arg("+info")
        .arg("+select")
        .arg("-@write")
        .arg("-@admin")
        .arg("-@dangerous")
        .query_async::<()>(&mut admin)
        .await
        .unwrap();

    let acl_client = redis::Client::open(format!("redis://bookie_ro:read-only-test@{host}:{port}/0")).unwrap();
    let mut acl_connection = acl_client.get_multiplexed_async_connection().await.unwrap();
    let multi = redis::cmd("MULTI").query_async::<()>(&mut acl_connection).await;
    assert!(multi.is_err());

    let mut read_only = opts(&host, port, "0");
    read_only.username = "bookie_ro".into();
    read_only.password = secrecy::SecretString::new("read-only-test".into());
    let connection = RedisDriver.connect(read_only).await.unwrap();
    let rows = connection.fetch_rows(None, "db0", 0, 50).await.unwrap().rows;
    let find = |key: &str| rows.iter().find(|row| row[0] == Value::Text(key.into())).unwrap();
    assert_eq!(find("k_string")[4], Value::Text("hello".into()));
    assert_eq!(find("k_empty")[4], Value::Text(String::new()));
    for key in ["k_hash", "k_list", "k_set", "k_zset", "k_stream"] {
        assert!(matches!(find(key)[4], Value::Undecodable(_)), "{key} is listed");
    }

    let full = connection
        .query_params(
            "SELECT \"Value\" FROM \"db0\" WHERE \"Key\" = ?",
            &[Value::Text("k_string".into())],
        )
        .await
        .unwrap();
    assert_eq!(full.rows, vec![vec![Value::Text("hello".into())]]);
    let full_empty = connection
        .query_params(
            "SELECT \"Value\" FROM \"db0\" WHERE \"Key\" = ?",
            &[Value::Text("k_empty".into())],
        )
        .await
        .unwrap();
    assert_eq!(full_empty.rows, vec![vec![Value::Text(String::new())]]);

    assert!(connection.query("SET denied value").await.is_err());
    let denied_exists: u8 = redis::cmd("EXISTS")
        .arg("denied")
        .query_async(&mut admin)
        .await
        .unwrap();
    assert_eq!(denied_exists, 0);
    assert!(connection.fetch_rows(None, "db0", 0, 50).await.is_ok());
}

#[tokio::test]
#[ignore = "requires docker"]
async fn collection_browse_reads_counts_without_member_values() {
    let (_container, host, port) = start_redis().await;
    let native = redis::Client::open(format!("redis://{host}:{port}/0")).unwrap();
    let mut native_connection = native.get_multiplexed_async_connection().await.unwrap();
    redis::cmd("SET")
        .arg("big_string")
        .arg("x".repeat(1_048_576))
        .query_async::<()>(&mut native_connection)
        .await
        .unwrap();
    for index in 0..5_000 {
        redis::cmd("SADD")
            .arg("big_set")
            .arg(format!("member-{index}"))
            .query_async::<()>(&mut native_connection)
            .await
            .unwrap();
        redis::cmd("HSET")
            .arg("big_hash")
            .arg(format!("field-{index}"))
            .arg("value")
            .query_async::<()>(&mut native_connection)
            .await
            .unwrap();
    }
    redis::cmd("LPUSH")
        .arg("big_list")
        .arg("first")
        .arg("second")
        .query_async::<()>(&mut native_connection)
        .await
        .unwrap();
    redis::cmd("ZADD")
        .arg("big_zset")
        .arg(1)
        .arg("first")
        .arg(2)
        .arg("second")
        .query_async::<()>(&mut native_connection)
        .await
        .unwrap();
    redis::cmd("HSET")
        .arg("large_hash_value")
        .arg("field")
        .arg(vec![b'x'; 8 * 1024 * 1024])
        .query_async::<()>(&mut native_connection)
        .await
        .unwrap();

    let connection = RedisDriver.connect(opts(&host, port, "0")).await.unwrap();
    let rows = connection.fetch_rows(None, "db0", 0, 50).await.unwrap().rows;
    let row = |key: &str| rows.iter().find(|row| row[0] == Value::Text(key.into())).unwrap();
    let unavailable = Value::Undecodable("Redis collection preview omitted".into());

    assert_eq!(row("big_set")[3], Value::Int(5_000));
    assert_eq!(row("big_hash")[3], Value::Int(5_000));
    assert_eq!(row("big_list")[3], Value::Int(2));
    assert_eq!(row("big_zset")[3], Value::Int(2));
    assert_eq!(row("big_set")[4], unavailable);
    assert_eq!(row("big_hash")[4], unavailable);
    assert_eq!(row("big_list")[4], unavailable);
    assert_eq!(row("big_zset")[4], unavailable);
    assert_eq!(row("large_hash_value")[4], unavailable);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn bounded_string_previews_distinguish_complete_values_from_partial_cells() {
    let (_container, host, port) = start_redis().await;
    let native = redis::Client::open(format!("redis://{host}:{port}/0")).unwrap();
    let mut native = native.get_multiplexed_async_connection().await.unwrap();
    for (key, value) in [
        ("boundary", vec![b'x'; 4096]),
        ("long", vec![b'x'; 4097]),
        ("binary", vec![0xff; 4097]),
        ("marker", b"partial 9999 bytes\x01prefix".to_vec()),
    ] {
        redis::cmd("SET")
            .arg(key)
            .arg(value)
            .query_async::<()>(&mut native)
            .await
            .unwrap();
    }
    let connection = RedisDriver.connect(opts(&host, port, "0")).await.unwrap();
    let result = connection.fetch_rows(None, "db0", 0, 10).await.unwrap();
    let cell = |name: &str| {
        &result
            .rows
            .iter()
            .find(|row| row[0] == Value::Text(name.into()))
            .unwrap()[4]
    };
    assert_eq!(cell("boundary"), &Value::Text("x".repeat(4096)));
    assert_eq!(cell("marker"), &Value::Text("partial 9999 bytes\u{1}prefix".into()));
    let Value::Undecodable(kind) = cell("long") else {
        panic!("long values must be partial")
    };
    assert_eq!(
        bookie_core::parse_partial(kind),
        Some((4097, "x".repeat(4096).as_str()))
    );
    assert!(
        matches!(cell("long"), Value::Undecodable(_)),
        "a prefix is not a complete text value"
    );
    assert!(
        matches!(cell("binary"), Value::Undecodable(_)),
        "a byte prefix is not a complete binary value"
    );
}

#[tokio::test]
#[ignore = "requires docker"]
async fn value_contract_invalid_utf8_collection_members_do_not_abort_browse_page() {
    let (_container, host, port) = start_redis().await;
    let native = redis::Client::open(format!("redis://{host}:{port}/0")).unwrap();
    let mut native_connection = native.get_multiplexed_async_connection().await.unwrap();
    let invalid = [0xff];
    let invalid_other = [0xfe];
    redis::cmd("HSET")
        .arg("binary_hash")
        .arg(&invalid[..])
        .arg(&invalid_other[..])
        .query_async::<()>(&mut native_connection)
        .await
        .unwrap();
    redis::cmd("RPUSH")
        .arg("binary_list")
        .arg(&invalid[..])
        .query_async::<()>(&mut native_connection)
        .await
        .unwrap();
    redis::cmd("SADD")
        .arg("binary_set")
        .arg(&invalid[..])
        .query_async::<()>(&mut native_connection)
        .await
        .unwrap();
    redis::cmd("ZADD")
        .arg("binary_zset")
        .arg(1)
        .arg(&invalid[..])
        .query_async::<()>(&mut native_connection)
        .await
        .unwrap();
    let stored_members: Vec<Vec<u8>> = redis::cmd("LRANGE")
        .arg("binary_list")
        .arg(0)
        .arg(-1)
        .query_async(&mut native_connection)
        .await
        .unwrap();
    assert_eq!(stored_members, vec![invalid.to_vec()]);

    let connection = RedisDriver.connect(opts(&host, port, "0")).await.unwrap();
    let rows = connection
        .fetch_rows(None, "db0", 0, 50)
        .await
        .expect("binary collection members must not fail a key page")
        .rows;

    for key in ["binary_hash", "binary_list", "binary_set", "binary_zset"] {
        assert!(
            rows.iter()
                .any(|row| matches!(&row[0], Value::Text(found) if found == key)),
            "{key} is listed"
        );
    }
}
