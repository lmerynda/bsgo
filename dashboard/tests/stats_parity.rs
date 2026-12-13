//! stats ingest and every query on a synthetic logs tree: the rows Python stored and the JSON
//! text Python printed (dashboard/parity/stats.py), reproduced exactly. Equal rows mean a
//! database Python wrote reads the same in Rust. The golden's day and window grouping were
//! taken in this machine's local time, as the queries group.

use bsgo::fixtures::golden;
use bsgo::pyjson;
use bsgo::stats;
use rusqlite::Connection;
use rusqlite::types::Value as Sql;
use serde_json::{Value, json};

#[test]
fn ingest_and_queries_match_python() {
    let case = golden("stats.json");
    let root = std::env::temp_dir().join(format!("bsgo-stats-parity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let logs = root.join("logs");
    for (name, text) in case["files"].as_object().unwrap() {
        let path = logs.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text.as_str().unwrap()).unwrap();
    }
    let db = root.join("wingman.sqlite");
    assert_eq!(json!(stats::ingest(&logs, &db).unwrap()), case["loaded"]);

    let connection = Connection::open(&db).unwrap();
    let prefix = logs.to_string_lossy().replace('/', "\\");
    let columns = [("runs", "run_id, mode, sector, folder, started_utc, ended_utc, state, reason, drones, platforms, stop, stopped_by, cause"),
                   ("rocks", "*"), ("steps", "*"), ("events", "*"), ("passes", "*"), ("rewards", "*")];
    for (table, select) in columns {
        let mut statement = connection.prepare(&format!("SELECT {select} FROM {table} ORDER BY rowid")).unwrap();
        let n = statement.column_count();
        let rows: Vec<Value> = statement.query_map([], |row| {
            Ok(Value::Array((0..n).map(|i| match row.get::<_, Sql>(i).unwrap() {
                Sql::Null => Value::Null,
                Sql::Integer(v) => json!(v),
                Sql::Real(v) => pyjson::float(v),
                Sql::Text(v) => json!(v.replace(&prefix, "<logs>")),
                Sql::Blob(_) => panic!("blob"),
            }).collect()))
        }).unwrap().map(Result::unwrap).collect();
        assert_eq!(Value::Array(rows), case["tables"][table], "table {table}");
    }
    let indent = pyjson::Options { indent: Some(1), ..pyjson::DEFAULT };
    let queries = [("daily", stats::daily(&db, 7)), ("runs", stats::runs(&db, 10)), ("sectors", stats::sectors(&db)),
                   ("periods", stats::periods(&db, 4)), ("periods_6", stats::periods(&db, 6)), ("farm", stats::farm(&db, 7, 10)),
                   ("rewards", stats::rewards(&db, 7)), ("stops", stats::stops(&db, 7, 20, false)),
                   ("stops_auto", stats::stops(&db, 7, 20, true)),
                   ("bench", stats::bench(&db, Some("2026-11-27 00:00"), None, 7, 60.0)),
                   ("bench_until", stats::bench(&db, None, Some("2026-11-29 00:00"), 7, 30.0))];
    for (name, value) in queries {
        assert_eq!(pyjson::dumps(&value.unwrap(), indent).unwrap(), case["queries"][name].as_str().unwrap(), "query {name}");
    }
    drop(connection);
    let _ = std::fs::remove_dir_all(&root);
}
