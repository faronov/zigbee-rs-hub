//! ZHA's `zigbee.db` as `hubctl import zha` reads it (`hubctl` `import::zha`,
//! local input): an in-memory zigpy database of the schema version the
//! input picks (12–17, the tables of each), with rows of any SQLite value
//! in every column (the reader must not trust the column types), then the
//! normalized document through the hub's import (`backup_import`'s path).
//! Nothing may panic.
#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use rusqlite::Connection;
use rusqlite::types::Value;

const IEEES: [&str; 4] = [
    "00:0b:57:ff:fe:aa:00:01",
    "00:17:88:01:00:f1:e2:d3",
    "00:15:8d:00:03:c4:d5:e6",
    "00:12:4b:00:aa:bb:cc:01",
];

#[derive(Arbitrary, Debug, Clone)]
enum Val {
    Null,
    Int(i64),
    Small(u8),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
    Ieee(u8),
}

impl Val {
    fn sql(&self) -> Value {
        match self {
            Val::Null => Value::Null,
            Val::Int(i) => Value::Integer(*i),
            Val::Small(i) => Value::Integer(i64::from(*i)),
            Val::Real(f) => Value::Real(*f),
            Val::Text(t) => Value::Text(t.clone()),
            Val::Blob(b) => Value::Blob(b.clone()),
            Val::Ieee(i) => Value::Text(IEEES[usize::from(i % 4)].into()),
        }
    }
}

#[derive(Arbitrary, Debug)]
struct Input {
    version: u8,
    cluster_table: bool,
    status_column: bool,
    devices: Vec<[Val; 3]>,
    endpoints: Vec<[Val; 4]>,
    clusters: Vec<[Val; 4]>,
    node_descriptors: Vec<[Val; 8]>,
    attributes: Vec<[Val; 9]>,
    groups: Vec<[Val; 2]>,
    members: Vec<[Val; 3]>,
    backups: Vec<Val>,
    gp: Vec<Val>,
}

fn insert<const N: usize>(db: &Connection, table: &str, rows: &[[Val; N]]) {
    let marks = (1..=N)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!("INSERT INTO {table} VALUES ({marks})");
    for r in rows.iter().take(32) {
        let vals: Vec<Value> = r.iter().map(Val::sql).collect();
        let _ = db.execute(&sql, rusqlite::params_from_iter(vals));
    }
}

fn database(input: &Input) -> Connection {
    let v = 12 + u32::from(input.version % 6);
    let db = Connection::open_in_memory().expect("in-memory database");
    let dev = if v >= 17 { "zigbee_devices" } else { "devices" };
    let status = if input.status_column { ", status" } else { "" };
    let attr_status = if input.status_column {
        ", status, manufacturer_code"
    } else {
        ""
    };
    let typed = if v >= 17 { ", data_type" } else { "" };
    let (cl, at) = if v >= 15 {
        ("cluster_id", "attr_id")
    } else {
        ("cluster", "attrid")
    };
    let mut sql = format!(
        "CREATE TABLE {dev}_v{v} (ieee, nwk{status});
         CREATE TABLE endpoints_v{v} (ieee, endpoint_id, profile_id, device_type);
         CREATE TABLE node_descriptors_v{v} (ieee, logical_type, mac_capability_flags, manufacturer_code, maximum_buffer_size, maximum_incoming_transfer_size, server_mask, maximum_outgoing_transfer_size);
         CREATE TABLE attributes_cache_v{v} (ieee, endpoint_id, cluster_type, {cl}, {at}, value{typed}{attr_status});
         CREATE TABLE groups_v{v} (group_id, name);
         CREATE TABLE group_members_v{v} (group_id, ieee, endpoint_id);
         CREATE TABLE network_backups_v{v} (id INTEGER PRIMARY KEY AUTOINCREMENT, backup_json);
         CREATE TABLE gp_devices_v{v} (ieee);"
    );
    if input.cluster_table {
        sql +=
            &format!("CREATE TABLE clusters_v{v} (ieee, endpoint_id, cluster_type, cluster_id);");
    } else {
        sql += &format!(
            "CREATE TABLE in_clusters_v{v} (ieee, endpoint_id, cluster); CREATE TABLE out_clusters_v{v} (ieee, endpoint_id, cluster);"
        );
    }
    db.execute_batch(&sql).expect("schema");
    let devs: Vec<[Val; 3]> = input.devices.clone();
    if input.status_column {
        insert(&db, &format!("{dev}_v{v}"), &devs);
    } else {
        let two: Vec<[Val; 2]> = devs
            .iter()
            .map(|[a, b, _]| [a.clone(), b.clone()])
            .collect();
        insert(&db, &format!("{dev}_v{v}"), &two);
    }
    insert(&db, &format!("endpoints_v{v}"), &input.endpoints);
    if input.cluster_table {
        insert(&db, &format!("clusters_v{v}"), &input.clusters);
    } else {
        let three: Vec<[Val; 3]> = input
            .clusters
            .iter()
            .map(|[a, b, _, d]| [a.clone(), b.clone(), d.clone()])
            .collect();
        insert(&db, &format!("in_clusters_v{v}"), &three);
        insert(&db, &format!("out_clusters_v{v}"), &three);
    }
    insert(
        &db,
        &format!("node_descriptors_v{v}"),
        &input.node_descriptors,
    );
    let n = 6 + usize::from(v >= 17) + if input.status_column { 2 } else { 0 };
    let sql = format!(
        "INSERT INTO attributes_cache_v{v} VALUES ({})",
        (1..=n)
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    for r in input.attributes.iter().take(32) {
        let vals: Vec<Value> = r[..n].iter().map(Val::sql).collect();
        let _ = db.execute(&sql, rusqlite::params_from_iter(vals));
    }
    insert(&db, &format!("groups_v{v}"), &input.groups);
    insert(&db, &format!("group_members_v{v}"), &input.members);
    // Without a backup the reader says so on stderr, at every run.
    if input.backups.is_empty() {
        let ocb = r#"{"metadata": {"format": "zigpy/open-coordinator-backup", "version": 1}}"#;
        let _ = db.execute(
            &format!("INSERT INTO network_backups_v{v} (backup_json) VALUES (?1)"),
            [ocb],
        );
    }
    for b in input.backups.iter().take(4) {
        let _ = db.execute(
            &format!("INSERT INTO network_backups_v{v} (backup_json) VALUES (?1)"),
            [b.sql()],
        );
    }
    let gp: Vec<[Val; 1]> = input.gp.iter().map(|g| [g.clone()]).collect();
    insert(&db, &format!("gp_devices_v{v}"), &gp);
    db
}

fuzz_target!(|input: Input| {
    let db = database(&input);
    let Ok(doc) = hubctl::import::zha::from_conn(&db, "fuzz", None, None) else {
        return;
    };
    let mut e = hub_fuzz::engine::Engine::empty();
    for d in doc
        .get("devices")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .take(16)
    {
        if let hub_app::migrate::Entry::Device(dev) = hub_app::migrate::entry(d) {
            let _ = e.hub.preview_import(&dev);
            let _ = e.hub.import_device(&dev, 0, e.now);
        }
    }
});
