//! Awkward rows, written by the source engine itself, and read back by plain queries that share no
//! code with the package's own checks.

use laravel::db::{self, AssertSqlSafe, Connection, Row};
use laravel_rust_tenancy_pro::TenantId;
use laravel_rust_tenancy_pro::tenancy::within_tenant;

pub const BIG: i64 = 100_000;

pub fn id(text: &str) -> TenantId {
    TenantId::new(text).expect("tenant id")
}

/// Runs `work` on the tenant's connection, through the way jobs and commands open a tenant.
pub async fn inside<T>(tenant: &str, work: impl AsyncFnOnce(Connection) -> T) -> T {
    within_tenant(&id(tenant), |_| async move {
        work(db::default_connection().expect("the tenant's connection")).await
    })
    .await
    .unwrap_or_else(|error| panic!("{tenant}: {error}"))
}

type Kind = (
    i64,
    i64,
    Option<i64>,
    i64,
    Option<bool>,
    Option<Vec<u8>>,
    Option<String>,
);

fn kinds() -> Vec<Kind> {
    let every_byte: Vec<u8> = (0..=255).collect();
    let words = "Zażółć 🦀 中文 'quoted' \"double\" back\\slash %_ \r\n\ttab";
    vec![
        (
            1,
            0,
            Some(0),
            0,
            Some(false),
            Some(Vec::new()),
            Some(String::new()),
        ),
        (
            2,
            32_767,
            Some(2_147_483_647),
            i64::MAX,
            Some(true),
            Some(every_byte),
            Some(words.into()),
        ),
        (3, -32_768, Some(-2_147_483_648), i64::MIN, None, None, None),
        (
            -4,
            1,
            None,
            1,
            Some(true),
            Some(vec![0, 0]),
            Some(" spaces  ".into()),
        ),
        (i64::MAX, 1, None, 1, None, None, Some("x".repeat(60_000))),
    ]
}

/// Fills a tenant's empty database.
pub async fn fill(tenant: &str, big: i64) {
    inside(tenant, async |conn| {
        for (id, name, note) in [
            (1_i64, "Ada", Some("")),
            (2, "Žofie 🦀", None),
            (7, "O'Neil \\ %", Some("NULL")),
            (4_000_000_000, "last", None),
        ] {
            db::query!(
                conn,
                "INSERT INTO people (id, name, note) VALUES ({id}, {name}, {note})"
            )
            .insert()
            .await
            .unwrap();
        }
        for (id, small, whole, big, flag, body, words) in kinds() {
            db::query!(
                conn,
                "INSERT INTO kinds (id, small, whole, big, flag, body, words) \
                 VALUES ({id}, {small}, {whole}, {big}, {flag}, {body}, {words})"
            )
            .insert()
            .await
            .unwrap();
        }
        // The same literals on every engine.
        for (id, price, ratio, day, moment, extra, tag) in [
            (
                1,
                "0",
                "0",
                "'1970-01-01'",
                "'1970-01-01 00:00:00'",
                "'{}'",
                "'00000000-0000-0000-0000-000000000000'",
            ),
            (
                2,
                "99999999999.9999",
                "0.1",
                "'9999-12-31'",
                "'2024-02-29 23:59:59'",
                "'{\"a\": [1, 2.5, null, true, \"ż\"]}'",
                "'6f1c0b52-9c0e-4a7a-8f1d-0123456789ab'",
            ),
            (
                3,
                "-99999999999.9999",
                "-1e300",
                "'1901-02-03'",
                "'1899-12-31 04:05:06'",
                "'[]'",
                "NULL",
            ),
            (
                -4,
                "0.0001",
                "1e-300",
                "'1000-01-01'",
                "NULL",
                "'\"text\"'",
                "NULL",
            ),
        ] {
            let sql = format!(
                "UPDATE kinds SET price = {price}, ratio = {ratio}, day = {day}, \
                 moment = {moment}, extra = {extra}, tag = {tag} WHERE id = {id}"
            );
            super::app::run(&conn, sql).await;
        }
        for (person, code, amount) in [(1, "a", 1), (1, "b", -5), (7, "a", 3), (7, "", 0)] {
            let sql = format!("INSERT INTO pairs VALUES ({person}, '{code}', {amount})");
            super::app::run(&conn, sql).await;
        }
        super::app::run(&conn, "INSERT INTO sessions VALUES ('s1', 'who')".into()).await;
        let mut from = 1;
        while from <= big {
            let to = (from + 999).min(big);
            let rows: Vec<String> = (from..=to)
                .map(|n| format!("({n}, 'row {n} żółć')"))
                .collect();
            let sql = format!("INSERT INTO big (id, value) VALUES {}", rows.join(", "));
            super::app::run(&conn, sql).await;
            from = to + 1;
        }
    })
    .await;
}

fn number(text: Option<String>) -> Option<f64> {
    text.map(|text| {
        text.trim()
            .parse()
            .unwrap_or_else(|_| panic!("a number: {text}"))
    })
}

/// `2024-02-29 23:59:59`, without a fraction of zeros. In SQLite the framework writes the same moment
/// as `2024-02-29T23:59:59+00:00`, and so does a move.
fn time(text: Option<String>) -> Option<String> {
    let plain = |text: String| text.replacen('T', " ", 1).replace("+00:00", "");
    text.map(plain).map(|text| match text.split_once('.') {
        Some((whole, zeros)) if zeros.bytes().all(|b| b == b'0') => whole.to_owned(),
        _ => text,
    })
}

async fn rows(conn: &Connection, sql: String) -> Vec<Row> {
    conn.query(AssertSqlSafe(sql.clone()))
        .select()
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error:#}"))
}

/// Everything in the tenant's tables, as text that is the same on all engines. `sessions` last.
pub async fn read(tenant: &str) -> Vec<String> {
    inside(tenant, async |conn| {
        use laravel::db::Driver;
        let driver = conn.driver();
        let text = match driver {
            Driver::Postgres => "VARCHAR(80)",
            Driver::Sqlite => "TEXT",
            _ => "CHAR(80)",
        };
        let mut out = Vec::new();
        for row in rows(
            &conn,
            "SELECT id, name, note FROM people ORDER BY id".into(),
        )
        .await
        {
            out.push(format!(
                "person {:?} {:?} {:?}",
                row.try_get::<i64>("id").unwrap(),
                row.try_get::<String>("name").unwrap(),
                row.try_get::<Option<String>>("note").unwrap()
            ));
        }
        let sql = format!(
            "SELECT id, CAST(small AS {text}) AS small, CAST(whole AS {text}) AS whole, big, \
             CAST(price AS {text}) AS price, ratio, flag, CAST(day AS {text}) AS day, \
             CAST(moment AS {text}) AS moment, body, CAST(extra AS {text}) AS extra, \
             CAST(tag AS {text}) AS tag, words FROM kinds ORDER BY id"
        );
        for row in rows(&conn, sql).await {
            let cell = |name: &str| row.try_get::<Option<String>>(name).unwrap();
            let extra = cell("extra").map(|json| {
                serde_json::from_str::<serde_json::Value>(&json)
                    .unwrap()
                    .to_string()
            });
            out.push(format!(
                "kind {} {:?} {:?} {} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?}",
                row.try_get::<i64>("id").unwrap(),
                cell("small"),
                cell("whole"),
                row.try_get::<i64>("big").unwrap(),
                number(cell("price")),
                row.try_get::<Option<f64>>("ratio").unwrap(),
                row.try_get::<Option<bool>>("flag").unwrap(),
                cell("day"),
                time(cell("moment")),
                row.try_get::<Option<Vec<u8>>>("body").unwrap(),
                extra,
                cell("tag").map(|tag| tag.to_lowercase()),
                row.try_get::<Option<String>>("words").unwrap(),
            ));
        }
        for row in rows(
            &conn,
            format!(
                "SELECT person_id, code, CAST(amount AS {text}) AS amount FROM pairs \
                 ORDER BY person_id, code"
            ),
        )
        .await
        {
            out.push(format!(
                "pair {} {:?} {:?}",
                row.try_get::<i64>("person_id").unwrap(),
                row.try_get::<String>("code").unwrap(),
                row.try_get::<String>("amount").unwrap()
            ));
        }
        // Every row of the long table, not a sum.
        let mut last = 0_i64;
        let mut wrong = 0;
        let mut count = 0;
        loop {
            let page: Vec<(i64, String)> = db::query!(
                conn,
                "SELECT id, value FROM big WHERE id > {last} ORDER BY id LIMIT 5000"
            )
            .select_as()
            .await
            .unwrap();
            let Some((end, _)) = page.last() else { break };
            last = *end;
            count += page.len();
            wrong += page
                .iter()
                .filter(|(n, value)| *value != format!("row {n} żółć"))
                .count();
        }
        out.push(format!("big {count} rows, {wrong} wrong"));
        let sessions = rows(&conn, "SELECT id FROM sessions".into()).await.len();
        out.push(format!("sessions {sessions}"));
        out
    })
    .await
}

/// A new row gets an id above every id that was ever given.
pub async fn next_ids_go_on(tenant: &str) {
    inside(tenant, async |conn| {
        super::app::run(&conn, "INSERT INTO people (name) VALUES ('new')".into()).await;
        let got: Option<(i64,)> = db::query!(conn, "SELECT id FROM people WHERE name = 'new'")
            .select_as()
            .await
            .unwrap()
            .into_iter()
            .next();
        assert!(got.is_some_and(|(id,)| id > 4_000_000_000), "{got:?}");
        super::app::run(&conn, "DELETE FROM people WHERE name = 'new'".into()).await;
        // The foreign key is there and is asked.
        let orphan = conn
            .query("INSERT INTO pairs VALUES (99, 'x', 1)")
            .statement()
            .await;
        assert!(orphan.is_err(), "{tenant}: the foreign key is gone");
    })
    .await;
}
