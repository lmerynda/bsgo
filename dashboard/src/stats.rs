//! Wingman's history in SQLite: every run's files loaded into one database, for daily stats
//! (`stats.py`).
//!
//! ```text
//! stats ingest [--logs DIR] [--db FILE]   # load new and changed runs
//! stats daily [--days 7]                  # totals per day, newest first
//! stats runs [--last 10]                  # each mining run: rocks per hour
//! stats sectors                           # totals and pace per sector
//! stats periods [--hours 4]               # sums per window of local time
//! stats farm [--days 7] [--last 10]       # farm runs per sector: drones per minute
//! stats rewards [--days 7]                # what the combat log paid, per day, mode and item
//! stats stops [--days 7] [--last 20] [--auto]  # how runs ended: manual or auto, and why
//! stats bench [--since T] [--until T] [--days 7]  # Auto-mine's rocks per hour, with stops
//! ```
//!
//! A run is a mode's report.json under the logs folder; its manifest, stop.json, timeline,
//! rewards and scan passes are loaded beside it. The schema, SQL and `user_version` are
//! Python's, so a database Python wrote keeps working. The run folders stay the record: a
//! changed one is loaded again, and the database can be deleted and rebuilt at any time.

use crate::galaxy_map::known_sector;
use crate::pyjson::{self, float, round_int, round_to};
use crate::run_timing::{json_lines, key_error, scan_pass, sort_paths, steps};
use chrono::{DateTime, Duration, Local, NaiveDateTime, TimeZone, Timelike};
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, params_from_iter};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const SCHEMA_VERSION: i64 = 7;
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS runs (run_id TEXT PRIMARY KEY, mode TEXT, sector TEXT, folder TEXT, started_utc TEXT,
    ended_utc TEXT, state TEXT, reason TEXT, loaded_mtime REAL, drones INTEGER, platforms INTEGER,
    stop TEXT, stopped_by TEXT, cause TEXT);
CREATE TABLE IF NOT EXISTS rocks (run_id TEXT, identity TEXT, resource TEXT, distance REAL, outcome TEXT,
    yield INTEGER, mined_at REAL);
CREATE TABLE IF NOT EXISTS steps (run_id TEXT, step TEXT, seconds REAL, entered INTEGER);
CREATE TABLE IF NOT EXISTS events (run_id TEXT, at REAL, kind TEXT, detail TEXT);
CREATE TABLE IF NOT EXISTS passes (run_id TEXT, pass TEXT, seconds REAL, clicks INTEGER, z INTEGER,
    no_asteroid INTEGER, reason TEXT, frame_lag_median REAL);
CREATE TABLE IF NOT EXISTS rewards (run_id TEXT, at REAL, amount INTEGER, item TEXT);
CREATE VIEW IF NOT EXISTS run_stats AS
    SELECT runs.run_id, runs.mode, coalesce(runs.sector, 'unknown') AS sector, runs.started_utc, runs.ended_utc,
           (julianday(runs.ended_utc) - julianday(runs.started_utc)) * 1440 AS minutes,
           count(rocks.mined_at) AS rocks, coalesce(sum(rocks.yield), 0) AS yield,
           count(rocks.mined_at) / ((julianday(runs.ended_utc) - julianday(runs.started_utc)) * 24) AS rocks_per_hour,
           count(rocks.mined_at) / ((julianday(runs.ended_utc) - julianday(runs.started_utc)) * 120) AS rocks_per_12_min
    FROM runs LEFT JOIN rocks ON rocks.run_id = runs.run_id AND rocks.outcome = 'mined'
    WHERE runs.started_utc IS NOT NULL AND runs.ended_utc > runs.started_utc
    GROUP BY runs.run_id;
CREATE VIEW IF NOT EXISTS farm_stats AS
    SELECT run_id, coalesce(sector, 'unknown') AS sector, started_utc, ended_utc,
           (julianday(ended_utc) - julianday(started_utc)) * 1440 AS minutes,
           coalesce(drones, 0) AS drones, coalesce(platforms, 0) AS platforms,
           coalesce(drones, 0) / ((julianday(ended_utc) - julianday(started_utc)) * 1440) AS drones_per_minute,
           reason
    FROM runs WHERE mode LIKE '%spectris_farm' AND started_utc IS NOT NULL AND ended_utc > started_utc;
";
pub const DETAIL_TABLES: [&str; 5] = ["rocks", "steps", "events", "passes", "rewards"];

/// `<repo>/logs`, the default logs folder.
pub fn logs() -> PathBuf {
    crate::fixtures::repo_root().join("logs")
}

/// `<repo>/logs/wingman.sqlite`, the default database.
pub fn db() -> PathBuf {
    logs().join("wingman.sqlite")
}

pub type StatsError = String;

fn sql_error(error: rusqlite::Error) -> StatsError {
    format!("sqlite3.Error: {error}")
}

/// Open the database, rebuilding it empty when its layout is not SCHEMA_VERSION.
pub fn connect(db: &Path) -> Result<Connection, StatsError> {
    if let Some(parent) = db.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("OSError: {e}"))?;
    }
    let connection = Connection::open(db).map_err(sql_error)?;
    let version: i64 = connection.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(sql_error)?;
    if version != SCHEMA_VERSION {
        // A new layout: start empty; the next ingest loads every run again from its files.
        for table in std::iter::once("runs").chain(DETAIL_TABLES) {
            connection.execute(&format!("DROP TABLE IF EXISTS {table}"), []).map_err(sql_error)?;
        }
        connection.execute("DROP VIEW IF EXISTS run_stats", []).map_err(sql_error)?;
        connection.execute("DROP VIEW IF EXISTS farm_stats", []).map_err(sql_error)?;
        connection.execute(&format!("PRAGMA user_version = {SCHEMA_VERSION}"), []).map_err(sql_error)?;
    }
    connection.execute_batch(SCHEMA).map_err(sql_error)?;
    Ok(connection)
}

fn walk(folder: &Path, name: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, name, out);
        } else if path.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(name)) {
            out.push(path);
        }
    }
}

/// Each run's report.json: a mode's own, not a scan pass's or the start-up weapon read's.
pub fn reports(logs: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    walk(logs, "report.json", &mut found);
    sort_paths(&mut found);
    found.into_iter().filter(|report| {
        let name = report.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        !name.starts_with("scan-") && name != "loadout"
    }).collect()
}

/// `str(path)` as Python's WindowsPath writes it.
fn path_text(path: &Path) -> String {
    let text = path.to_string_lossy().to_string();
    if cfg!(windows) { text.replace('/', "\\") } else { text }
}

/// A JSON scalar as sqlite3 binds it (bools are ints); containers are refused like Python's.
fn sql(value: Option<&Value>) -> Result<Sql, StatsError> {
    Ok(match value {
        None | Some(Value::Null) => Sql::Null,
        Some(Value::Bool(b)) => Sql::Integer(*b as i64),
        Some(Value::Number(n)) => match n.as_i64() {
            Some(i) => Sql::Integer(i),
            None => Sql::Real(n.as_f64().unwrap()),
        },
        Some(Value::String(s)) => Sql::Text(s.clone()),
        Some(other) => return Err(format!("ProgrammingError: Error binding parameter - type '{}' is not supported",
                                          if other.is_array() { "list" } else { "dict" })),
    })
}

fn text(value: Option<&str>) -> Sql {
    value.map_or(Sql::Null, |s| Sql::Text(s.into()))
}

/// A sqlite value as Python's sqlite3 returns it.
fn json_of(value: Sql) -> Value {
    match value {
        Sql::Null => Value::Null,
        Sql::Integer(i) => json!(i),
        Sql::Real(f) => float(f),
        Sql::Text(s) => json!(s),
        Sql::Blob(b) => json!(b),
    }
}

fn read_json(path: &Path) -> Result<Value, StatsError> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("OSError: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("ValueError: {e}"))
}

/// `.get(key)` on a value Python treats as a dict (anything else raises AttributeError there).
fn get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|m| m.get(key))
}

/// `value or {}`.
fn or_empty(value: Option<&Value>) -> Value {
    match value {
        Some(v) if crate::run_timing::truthy(v) => v.clone(),
        _ => json!({}),
    }
}

/// Load one run's files, replacing what the database held for it.
pub fn load(connection: &Connection, report: &Path) -> Result<(), StatsError> {
    let data = read_json(report)?;
    let folder = report.parent().unwrap();
    let run_id = match get(&data, "run_id") {
        Some(v) if crate::run_timing::truthy(v) => sql(Some(v))?,
        _ => Sql::Text(path_text(folder)),
    };
    let manifest = folder.join("manifest.json");
    let started = if manifest.exists() { get(&read_json(&manifest)?, "started_utc").cloned() } else { None };
    let result = or_empty(get(&data, "result"));
    for table in std::iter::once("runs").chain(DETAIL_TABLES) {
        connection.execute(&format!("DELETE FROM {table} WHERE run_id = ?"), [&run_id]).map_err(sql_error)?;
    }
    let counts = or_empty(get(&result, "counts"));
    let stop_file = folder.parent().unwrap().join("stop.json");
    let stop = if stop_file.exists() { read_json(&stop_file)? } else { json!({}) };
    let sector = known_sector(get(&result, "sector").and_then(Value::as_str));
    let mtime = crate::day_stats::mtime(report).ok_or_else(|| format!("OSError: cannot stat {}", report.display()))?;
    let row = vec![run_id.clone(), sql(get(&data, "mode"))?, text(sector), Sql::Text(path_text(folder)), sql(started.as_ref())?,
                   sql(get(&data, "ended_utc"))?, sql(get(&result, "state"))?, sql(get(&result, "reason"))?, Sql::Real(mtime),
                   sql(get(&counts, "drones"))?, sql(get(&counts, "platforms"))?,
                   sql(get(&stop, "stop"))?, sql(get(&stop, "stopped_by"))?, sql(get(&stop, "cause"))?];
    connection.execute("INSERT INTO runs VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)", params_from_iter(row)).map_err(sql_error)?;
    let timeline = folder.join("timeline.jsonl");
    let rows = if timeline.exists() { json_lines(&timeline)? } else { Vec::new() };
    // Runs from before rocks kept the time they broke: the run's "mined" decisions, in order per resource.
    let mut broke: Vec<(Value, std::collections::VecDeque<Value>)> = Vec::new();
    for row in &rows {
        if row.get("decision").and_then(Value::as_str) == Some("mined") {
            let resource = row.get("resource").cloned().unwrap_or(Value::Null);
            let at = row.get("at").cloned().ok_or_else(|| key_error("at"))?;
            match broke.iter_mut().find(|(r, _)| *r == resource) {
                Some((_, times)) => times.push_back(at),
                None => broke.push((resource, [at].into())),
            }
        }
    }
    let targets = get(&result, "targets").filter(|v| crate::run_timing::truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default();
    for rock in &targets {
        let mut at = get(rock, "mined_at").cloned().unwrap_or(Value::Null);
        if at.is_null() && get(rock, "outcome").and_then(Value::as_str) == Some("mined") {
            let resource = get(rock, "resource").cloned().unwrap_or(Value::Null);
            if let Some((_, times)) = broke.iter_mut().find(|(r, t)| *r == resource && !t.is_empty()) {
                at = times.pop_front().unwrap();
            }
        }
        let values = vec![run_id.clone(), sql(get(rock, "identity"))?, sql(get(rock, "resource"))?, sql(get(rock, "distance"))?,
                          sql(get(rock, "outcome"))?, sql(get(rock, "yield"))?, sql(Some(&at))?];
        connection.execute("INSERT INTO rocks VALUES (?, ?, ?, ?, ?, ?, ?)", params_from_iter(values)).map_err(sql_error)?;
    }
    if timeline.exists() {
        for row in steps(&timeline)?["steps"].as_array().unwrap() {
            let values = vec![run_id.clone(), sql(Some(&row["step"]))?, sql(Some(&row["seconds"]))?, sql(Some(&row["entered"]))?];
            connection.execute("INSERT INTO steps VALUES (?, ?, ?, ?)", params_from_iter(values)).map_err(sql_error)?;
        }
        for row in rows.iter().filter(|r| r.contains_key("decision")) {
            let detail: Map<String, Value> = row.iter().filter(|(k, _)| *k != "at" && *k != "decision").map(|(k, v)| (k.clone(), v.clone())).collect();
            let detail = pyjson::dumps(&Value::Object(detail), pyjson::DEFAULT).map_err(|e| format!("ValueError: {e}"))?;
            let values = vec![run_id.clone(), sql(Some(row.get("at").ok_or_else(|| key_error("at"))?))?, sql(row.get("decision"))?, Sql::Text(detail)];
            connection.execute("INSERT INTO events VALUES (?, ?, ?, ?)", params_from_iter(values)).map_err(sql_error)?;
        }
    }
    // What the run saw in the combat log sits beside its own folder.
    let paid = folder.parent().unwrap().join("rewards.jsonl");
    if paid.exists() {
        for row in json_lines(&paid)?.iter().filter(|r| r.contains_key("amount")) {
            let values = vec![run_id.clone(), sql(Some(row.get("at").ok_or_else(|| key_error("at"))?))?, sql(row.get("amount"))?, sql(row.get("item"))?];
            connection.execute("INSERT INTO rewards VALUES (?, ?, ?, ?)", params_from_iter(values)).map_err(sql_error)?;
        }
    }
    // A mining run's scan passes sit beside its mining/ folder.
    if folder.file_name().is_some_and(|n| n == "mining") {
        let mut passes = crate::run_timing::glob_files(folder.parent().unwrap(), |n| n.starts_with("scan-"));
        sort_paths(&mut passes);
        for pass in passes {
            let p = scan_pass(&pass);
            let values: Vec<Sql> = std::iter::once(Ok(run_id.clone())).chain(
                ["pass", "seconds", "clicks", "z", "no_asteroid", "reason", "frame_lag_median"].iter().map(|k| sql(Some(&p[*k]))))
                .collect::<Result<_, _>>()?;
            connection.execute("INSERT INTO passes VALUES (?, ?, ?, ?, ?, ?, ?, ?)", params_from_iter(values)).map_err(sql_error)?;
        }
    }
    Ok(())
}

/// Load every run whose report is new or changed since it was last loaded; returns how many.
pub fn ingest(logs: &Path, db: &Path) -> Result<usize, StatsError> {
    let mut connection = connect(db)?;
    let mut known: BTreeMap<String, Option<f64>> = BTreeMap::new();
    {
        let mut statement = connection.prepare("SELECT folder, loaded_mtime FROM runs").map_err(sql_error)?;
        let rows = statement.query_map([], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<f64>>(1)?))).map_err(sql_error)?;
        for row in rows {
            let (folder, mtime) = row.map_err(sql_error)?;
            known.insert(folder.unwrap_or_default(), mtime);
        }
    }
    let mut loaded = 0;
    let transaction = connection.transaction().map_err(sql_error)?;
    for report in reports(logs) {
        let folder = path_text(report.parent().unwrap());
        if known.get(&folder).copied().flatten().is_some_and(|m| Some(m) == crate::day_stats::mtime(&report)) {
            continue;
        }
        match load(&transaction, &report) {
            Ok(()) => loaded += 1,
            // Python skipped a run on OSError, ValueError and KeyError only; anything else
            // ends the ingest and rolls it back.
            Err(error) if ["OSError", "ValueError", "KeyError"].iter().any(|k| error.starts_with(k)) =>
                eprintln!("skipped {}: {error}", path_text(&report)),
            Err(error) => return Err(error),
        }
    }
    transaction.commit().map_err(sql_error)?;
    Ok(loaded)
}

fn query(connection: &Connection, sql_text: &str, args: Vec<Sql>) -> Result<Vec<Vec<Value>>, StatsError> {
    let mut statement = connection.prepare(sql_text).map_err(sql_error)?;
    let columns = statement.column_count();
    let rows = statement.query_map(params_from_iter(args), |row| {
        (0..columns).map(|i| row.get::<_, Sql>(i).map(json_of)).collect::<Result<Vec<_>, _>>()
    }).map_err(sql_error)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(sql_error)
}

/// A dict key as `json.dumps` writes it (`None` -> "null").
fn json_key(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        other => pyjson::py_str(other),
    }
}

fn f(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.0)
}

/// Python's `round(v, n)`: an int stays an int.
fn round_value(value: &Value, n: usize) -> Value {
    match value {
        Value::Number(x) if x.is_f64() => float(round_to(x.as_f64().unwrap(), n)),
        other => other.clone(),
    }
}

/// Per local day, newest first: runs, rocks mined per resource with their yield, mining hours
/// and rocks per 12 minutes over them.
pub fn daily(db: &Path, days: i64) -> Result<Value, StatsError> {
    let connection = connect(db)?;
    let mut out = Vec::new();
    for row in query(&connection, "
            SELECT date(started_utc, 'localtime') AS day, count(*),
                   sum((julianday(ended_utc) - julianday(started_utc)) * 24)
            FROM runs WHERE mode LIKE '%mining' AND started_utc IS NOT NULL AND ended_utc IS NOT NULL
            GROUP BY day ORDER BY day DESC LIMIT ?", vec![Sql::Integer(days)])? {
        let (day, runs, hours) = (&row[0], &row[1], &row[2]);
        let mut mined = Map::new();
        for m in query(&connection, "
            SELECT rocks.resource, count(*), sum(rocks.yield) FROM rocks JOIN runs USING (run_id)
            WHERE rocks.outcome = 'mined' AND date(runs.started_utc, 'localtime') = ?
            GROUP BY rocks.resource", vec![sql(Some(day))?])? {
            let amount = if crate::run_timing::truthy(&m[2]) { m[2].clone() } else { json!(0) };
            mined.insert(json_key(&m[0]), json!({"rocks": m[1], "yield": amount}));
        }
        let total: i64 = mined.values().map(|v| v["rocks"].as_i64().unwrap()).sum();
        let hours_value = if crate::run_timing::truthy(hours) { hours.clone() } else { json!(0) };
        out.push(json!({"day": day, "runs": runs, "hours": round_value(&hours_value, 2), "mined": mined,
                        "rocks_per_12_min": if crate::run_timing::truthy(hours) { float(round_to(total as f64 / (f(hours) * 5.0), 1)) } else { Value::Null }}));
    }
    Ok(Value::Array(out))
}

/// The latest mining runs, newest first, with their pace.
pub fn runs(db: &Path, last: i64) -> Result<Value, StatsError> {
    let connection = connect(db)?;
    let names = ["run_id", "sector", "started_utc", "minutes", "rocks", "yield", "rocks_per_hour", "rocks_per_12_min"];
    let rows = query(&connection, &format!("SELECT {} FROM run_stats WHERE mode LIKE '%mining'
                                             ORDER BY started_utc DESC LIMIT ?", names.join(", ")), vec![Sql::Integer(last)])?;
    Ok(Value::Array(rows.into_iter().map(|row| {
        Value::Object(names.iter().zip(row).enumerate()
            .map(|(i, (name, v))| (name.to_string(), if i >= 3 { round_value(&v, 1) } else { v })).collect())
    }).collect()))
}

fn local_naive(epoch: f64) -> NaiveDateTime {
    let seconds = epoch.floor();
    let nanos = ((epoch - seconds) * 1e9).round().min(999_999_999.0) as u32;
    Local.timestamp_opt(seconds as i64, nanos).earliest().expect("epoch in range").naive_local()
}

/// `datetime.fromisoformat(text).astimezone().replace(tzinfo=None)` (an offset-less text is
/// taken as local time, as Python does).
fn iso_local(text: &str) -> Result<NaiveDateTime, StatsError> {
    if let Ok(moment) = DateTime::parse_from_rfc3339(text) {
        return Ok(moment.with_timezone(&Local).naive_local());
    }
    if let Ok(moment) = DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f%:z") {
        return Ok(moment.with_timezone(&Local).naive_local());
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(text, format) {
            return Ok(naive);
        }
    }
    Err(format!("ValueError: Invalid isoformat string: {}", pyjson::str_repr(text)))
}

/// Mining per window of `hours` local time (starting at midnight), oldest first: rocks and
/// yield per resource by when each rock broke, and the minutes Auto-mine ran in the window.
pub fn periods(db: &Path, hours: u32) -> Result<Value, StatsError> {
    let connection = connect(db)?;
    let width = Duration::hours(hours as i64);
    let window = |moment: NaiveDateTime| moment.date().and_hms_opt(moment.hour() - moment.hour() % hours, 0, 0).unwrap();
    let mut out: BTreeMap<NaiveDateTime, Map<String, Value>> = BTreeMap::new();
    let row = |start: NaiveDateTime, out: &mut BTreeMap<NaiveDateTime, Map<String, Value>>| -> NaiveDateTime {
        out.entry(start).or_insert_with(|| json!({"start": start.format("%Y-%m-%d %H:%M").to_string(),
            "end": (start + width).format("%Y-%m-%d %H:%M").to_string(), "rocks": 0, "yield": 0, "mined": {}, "minutes": 0.0})
            .as_object().unwrap().clone());
        start
    };
    let mut minutes: BTreeMap<NaiveDateTime, f64> = BTreeMap::new();
    for r in query(&connection, "SELECT mined_at, resource, coalesce(yield, 0) FROM rocks
            WHERE outcome = 'mined' AND mined_at IS NOT NULL", vec![])? {
        let key = row(window(local_naive(f(&r[0]))), &mut out);
        let entry = out.get_mut(&key).unwrap();
        let amount = r[2].as_i64().unwrap_or(0);
        entry["rocks"] = json!(entry["rocks"].as_i64().unwrap() + 1);
        entry["yield"] = json!(entry["yield"].as_i64().unwrap() + amount);
        let mined = entry["mined"].as_object_mut().unwrap();
        let place = mined.entry(json_key(&r[1])).or_insert(json!({"rocks": 0, "yield": 0}));
        place["rocks"] = json!(place["rocks"].as_i64().unwrap() + 1);
        place["yield"] = json!(place["yield"].as_i64().unwrap() + amount);
    }
    for r in query(&connection, "SELECT started_utc, ended_utc FROM runs
            WHERE mode LIKE '%mining' AND started_utc IS NOT NULL AND ended_utc > started_utc", vec![])? {
        let begin = iso_local(r[0].as_str().unwrap_or(""))?;
        let finish = iso_local(r[1].as_str().unwrap_or(""))?;
        let mut start = window(begin);
        while start < finish {
            let overlap = ((finish.min(start + width) - begin.max(start)).num_microseconds().unwrap() as f64) / 1e6;
            if overlap > 0.0 {
                let key = row(start, &mut out);
                *minutes.entry(key).or_insert(0.0) += overlap / 60.0;
            }
            start += width;
        }
    }
    let rows: Vec<Value> = out.into_iter().map(|(key, mut entry)| {
        let total = round_to(minutes.get(&key).copied().unwrap_or(0.0), 1);
        entry["minutes"] = float(total);
        let rocks = entry["rocks"].as_i64().unwrap() as f64;
        entry.insert("rocks_per_hour".into(), if total != 0.0 { float(round_to(rocks / (total / 60.0), 1)) } else { Value::Null });
        Value::Object(entry)
    }).collect();
    Ok(Value::Array(rows))
}

fn pace(drones: &Value, minutes: &Value) -> Value {
    if crate::run_timing::truthy(minutes) { float(round_to(f(drones) / f(minutes), 2)) } else { Value::Null }
}

/// Farm runs: per local day (newest first) and sector, then the latest runs.
pub fn farm(db: &Path, days: i64, last: i64) -> Result<Value, StatsError> {
    let connection = connect(db)?;
    let by_day: Vec<Value> = query(&connection, "
                  SELECT date(started_utc, 'localtime') AS day, sector, count(*), sum(minutes), sum(drones),
                         sum(platforms)
                  FROM farm_stats WHERE date(started_utc, 'localtime') IN (SELECT DISTINCT date(started_utc,
                      'localtime') FROM farm_stats ORDER BY 1 DESC LIMIT ?)
                  GROUP BY day, sector ORDER BY day DESC, sector", vec![Sql::Integer(days)])?.into_iter().map(|r| {
        json!({"day": r[0], "sector": r[1], "runs": r[2], "minutes": round_value(&r[3], 1), "drones": r[4],
               "platforms": r[5], "drones_per_minute": pace(&r[4], &r[3])})
    }).collect();
    let latest: Vec<Value> = query(&connection, "
                  SELECT run_id, sector, started_utc, minutes, drones, platforms, reason FROM farm_stats
                  ORDER BY started_utc DESC LIMIT ?", vec![Sql::Integer(last)])?.into_iter().map(|r| {
        json!({"run_id": r[0], "sector": r[1], "started_utc": r[2], "minutes": round_value(&r[3], 1), "drones": r[4],
               "platforms": r[5], "drones_per_minute": pace(&r[4], &r[3]), "reason": r[6]})
    }).collect();
    Ok(json!({"target_drones_per_minute": 1, "days": by_day, "runs": latest}))
}

/// What the combat log paid per local day, mode and item, newest first, and per hour over all
/// of that mode's runs that day.
pub fn rewards(db: &Path, days: i64) -> Result<Value, StatsError> {
    let connection = connect(db)?;
    let mut minutes: Vec<((Value, Value), Value)> = Vec::new();
    for r in query(&connection, "
        SELECT date(started_utc, 'localtime'), mode, sum(julianday(ended_utc) - julianday(started_utc)) * 1440
        FROM runs WHERE started_utc IS NOT NULL AND ended_utc > started_utc GROUP BY 1, 2", vec![])? {
        minutes.push(((r[0].clone(), r[1].clone()), r[2].clone()));
    }
    let lookup = |day: &Value, mode: &Value| minutes.iter().find(|((d, m), _)| d == day && m == mode).map(|(_, v)| v.clone());
    let out: Vec<Value> = query(&connection, "
               SELECT date(runs.started_utc, 'localtime') AS day, runs.mode, rewards.item, count(*), sum(rewards.amount)
               FROM rewards JOIN runs USING (run_id)
               WHERE day IN (SELECT DISTINCT date(started_utc, 'localtime') FROM runs JOIN rewards USING (run_id)
                             ORDER BY 1 DESC LIMIT ?)
               GROUP BY 1, 2, 3 ORDER BY 1 DESC, 2, 5 DESC", vec![Sql::Integer(days)])?.into_iter().map(|r| {
        let spent = lookup(&r[0], &r[1]);
        let spent_value = spent.clone().unwrap_or(json!(0));
        let per_hour = match &spent {
            Some(m) if crate::run_timing::truthy(m) => json!(round_int(f(&r[4]) * 60.0 / f(m))),
            _ => Value::Null,
        };
        json!({"day": r[0], "mode": r[1], "item": r[2], "lines": r[3], "amount": r[4],
               "minutes": round_value(&spent_value, 1), "per_hour": per_hour})
    }).collect();
    Ok(Value::Array(out))
}

/// How runs ended: per local day (newest first), mode, stop and cause, how many; then the
/// latest runs, each with its stop and cause.
pub fn stops(db: &Path, days: i64, last: i64, auto_only: bool) -> Result<Value, StatsError> {
    let connection = connect(db)?;
    let filter = format!("stop IS NOT NULL{}", if auto_only { " AND stop = 'auto'" } else { "" });
    let counts: Vec<Value> = query(&connection, &format!("
                  SELECT date(started_utc, 'localtime') AS day, mode, stop, cause, count(*) FROM runs
                  WHERE {filter} AND day IN (SELECT DISTINCT date(started_utc, 'localtime') FROM runs
                                            WHERE {filter} ORDER BY 1 DESC LIMIT ?)
                  GROUP BY 1, 2, 3, 4 ORDER BY 1 DESC, 5 DESC"), vec![Sql::Integer(days)])?.into_iter()
        .map(|r| json!({"day": r[0], "mode": r[1], "stop": r[2], "cause": r[3], "runs": r[4]})).collect();
    let latest: Vec<Value> = query(&connection, &format!("
                  SELECT run_id, mode, started_utc, ended_utc, stop, stopped_by, cause, reason FROM runs
                  WHERE {filter} ORDER BY ended_utc DESC LIMIT ?"), vec![Sql::Integer(last)])?.into_iter()
        .map(|r| json!({"run_id": r[0], "mode": r[1], "started_utc": r[2], "ended_utc": r[3], "stop": r[4],
                        "stopped_by": r[5], "cause": r[6], "reason": r[7]})).collect();
    Ok(json!({"counts": counts, "runs": latest}))
}

/// Auto-mine against the clock, for comparing one stretch of runs with another. Runs started in
/// [`since`, `until`) (local time, "2026-11-28 06:00"; default the last `days` days): hours
/// running, rocks, yield, and their pace; the time lost after runs Wingman ended itself (up to
/// `lost_cap` minutes until the next run of any mode started); each sector's pace and the auto
/// stops' causes.
pub fn bench(db: &Path, since: Option<&str>, until: Option<&str>, days: i64, lost_cap: f64) -> Result<Value, StatsError> {
    let connection = connect(db)?;
    let (mut window, mut args) = (Vec::new(), Vec::new());
    if let Some(since) = since.filter(|s| !s.is_empty()) {
        window.push("julianday(run_stats.started_utc) >= julianday(?, 'utc')");
        args.push(Sql::Text(since.into()));
    }
    if let Some(until) = until.filter(|s| !s.is_empty()) {
        window.push("julianday(run_stats.started_utc) < julianday(?, 'utc')");
        args.push(Sql::Text(until.into()));
    }
    let open = since.is_none_or(str::is_empty) && until.is_none_or(str::is_empty);
    if open {
        window.push("julianday(run_stats.started_utc) >= julianday('now', ?)");
        args.push(Sql::Text(format!("-{days} days")));
    }
    let rows = query(&connection, &format!("
        SELECT run_stats.sector, julianday(run_stats.ended_utc), minutes, rocks, yield, runs.stop, runs.cause
        FROM run_stats JOIN runs USING (run_id)
        WHERE run_stats.mode LIKE '%mining' AND {} ORDER BY run_stats.started_utc", window.join(" AND ")), args)?;
    // When any run (of any mode) started: the ship's next use after an auto stop.
    let starts: Vec<f64> = query(&connection, "SELECT julianday(started_utc) FROM runs WHERE started_utc IS NOT NULL ORDER BY 1", vec![])?
        .into_iter().map(|r| f(&r[0])).collect();
    let mut lost = 0.0;
    let mut causes: Vec<(String, i64)> = Vec::new();
    let mut per_sector: Vec<(Value, f64, i64, i64)> = Vec::new(); // sector, minutes, runs, rocks
    for r in &rows {
        let (sector, ended, minutes, rocks) = (&r[0], f(&r[1]), f(&r[2]), r[3].as_i64().unwrap_or(0));
        match per_sector.iter_mut().find(|(s, ..)| s == sector) {
            Some(place) => {
                place.1 += minutes;
                place.2 += 1;
                place.3 += rocks;
            }
            None => per_sector.push((sector.clone(), 0.0 + minutes, 1, rocks)),
        }
        if r[5].as_str() != Some("auto") {
            continue;
        }
        // "field_dry", "RuntimeError: galaxy_map_left_open": an exception's name keeps its message.
        let cause = r[6].as_str().filter(|c| !c.is_empty()).unwrap_or("unknown");
        let parts: Vec<&str> = cause.split(':').collect();
        let reason = if parts[0].ends_with("Error") { parts[..parts.len().min(2)].join(":").trim().to_string() } else { parts[0].trim().to_string() };
        match causes.iter_mut().find(|(c, _)| *c == reason) {
            Some(entry) => entry.1 += 1,
            None => causes.push((reason, 1)),
        }
        let following = starts.partition_point(|s| *s <= ended);
        if following < starts.len() {
            lost += lost_cap.min((starts[following] - ended) * 1440.0);
        }
    }
    let minutes: f64 = rows.iter().map(|r| f(&r[2])).fold(0.0, |a, b| a + b);
    let rocks: i64 = rows.iter().map(|r| r[3].as_i64().unwrap_or(0)).sum();
    let amount: i64 = rows.iter().map(|r| r[4].as_i64().unwrap_or(0)).sum();
    let hours = minutes / 60.0;
    let some_hours = hours != 0.0;
    causes.sort_by(|a, b| b.1.cmp(&a.1));
    per_sector.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    let mut sectors = Map::new();
    for (sector, minutes, count, rocks) in per_sector {
        let name = if crate::run_timing::truthy(&sector) { pyjson::py_str(&sector) } else { "unknown".into() };
        sectors.insert(name, json!({"runs": count, "hours": float(round_to(minutes / 60.0, 2)), "rocks": rocks,
            "rocks_per_hour": if minutes != 0.0 { float(round_to(rocks as f64 / (minutes / 60.0), 1)) } else { Value::Null }}));
    }
    let causes: Map<String, Value> = causes.into_iter().map(|(c, n)| (c, json!(n))).collect();
    Ok(json!({"since": since, "until": until, "days": if open { json!(days) } else { Value::Null }, "runs": rows.len(),
              "hours_running": float(round_to(hours, 2)), "rocks": rocks, "yield": amount,
              "rocks_per_hour": if some_hours { float(round_to(rocks as f64 / hours, 1)) } else { Value::Null },
              "yield_per_hour": if some_hours { json!(round_int(amount as f64 / hours)) } else { Value::Null },
              "auto_stops": causes.values().map(|v| v.as_i64().unwrap()).sum::<i64>(),
              "hours_lost_after_auto_stops": float(round_to(lost / 60.0, 2)),
              "rocks_per_hour_with_lost": if some_hours { float(round_to(rocks as f64 / (hours + lost / 60.0), 1)) } else { Value::Null },
              "auto_stop_causes": causes, "sectors": sectors}))
}

/// Per sector: mining runs, hours, rocks and the pace over all of them.
pub fn sectors(db: &Path) -> Result<Value, StatsError> {
    let connection = connect(db)?;
    let out: Vec<Value> = query(&connection, "
               SELECT sector, count(*), sum(minutes), sum(rocks), sum(yield) FROM run_stats
               WHERE mode LIKE '%mining' GROUP BY sector ORDER BY sum(minutes) DESC", vec![])?.into_iter().map(|r| {
        let minutes = f(&r[2]);
        json!({"sector": r[0], "runs": r[1], "hours": float(round_to(minutes / 60.0, 2)), "rocks": r[3], "yield": r[4],
               "rocks_per_12_min": if minutes != 0.0 { float(round_to(f(&r[3]) / (minutes / 12.0), 1)) } else { Value::Null }})
    }).collect();
    Ok(Value::Array(out))
}

/// `python -m bsgo_offline.stats [--db FILE] <command> [options]`: the result as
/// `json.dump(indent=1)` text.
pub fn main(argv: &[String]) -> Result<String, StatsError> {
    let mut db_path = db();
    let mut items: Vec<String> = Vec::new();
    let mut iter = argv.iter();
    while let Some(arg) = iter.next() {
        if arg == "--db" {
            db_path = PathBuf::from(iter.next().ok_or("argument --db: expected one argument")?);
        } else {
            items.push(arg.clone());
        }
    }
    let Some((command, rest)) = items.split_first() else { return Err("the following arguments are required: command".into()) };
    let mut options: BTreeMap<String, String> = BTreeMap::new();
    let mut flags = rest.iter();
    while let Some(flag) = flags.next() {
        if flag == "--auto" {
            options.insert("auto".into(), "true".into());
        } else if let Some(name) = flag.strip_prefix("--") {
            options.insert(name.into(), flags.next().ok_or(format!("argument {flag}: expected one argument"))?.clone());
        } else {
            return Err(format!("unrecognized arguments: {flag}"));
        }
    }
    let int = |name: &str, default: i64| -> Result<i64, StatsError> {
        options.get(name).map_or(Ok(default), |v| v.parse().map_err(|_| format!("argument --{name}: invalid int value: '{v}'")))
    };
    let out = match command.as_str() {
        "ingest" => json!({"loaded": ingest(&options.get("logs").map_or_else(logs, PathBuf::from), &db_path)?}),
        "daily" => daily(&db_path, int("days", 7)?)?,
        "runs" => runs(&db_path, int("last", 10)?)?,
        "periods" => periods(&db_path, int("hours", 4)? as u32)?,
        "farm" => farm(&db_path, int("days", 7)?, int("last", 10)?)?,
        "rewards" => rewards(&db_path, int("days", 7)?)?,
        "stops" => stops(&db_path, int("days", 7)?, int("last", 20)?, options.contains_key("auto"))?,
        "bench" => {
            let cap = options.get("lost-cap").map_or(Ok(60.0), |v| v.parse::<f64>().map_err(|_| format!("argument --lost-cap: invalid float value: '{v}'")))?;
            bench(&db_path, options.get("since").map(String::as_str), options.get("until").map(String::as_str), int("days", 7)?, cap)?
        }
        "sectors" => sectors(&db_path)?,
        other => return Err(format!("argument command: invalid choice: '{other}'")),
    };
    pyjson::dumps(&out, pyjson::Options { indent: Some(1), ..pyjson::DEFAULT }).map_err(|e| e.to_string())
}

