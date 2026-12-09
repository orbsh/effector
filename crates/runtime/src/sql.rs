//! A `sql` resource: a REMOTE database a script names, not a store the venue keeps (aura ADR-0050).
//!
//! The grant names a server and a credential, and what a task does with the rows is its own business
//! logic — so there is no transfer here, no path, no reference, and no ordering. Ordering a write
//! against another booth's write is the database's answer (its isolation level and its constraints),
//! exactly as it would be for a client the booth had opened itself; the venue promises nothing it
//! does not implement.
//!
//! Two shapes travel: the statement (`sql` plus positional `params`) and the answer, as a JSON
//! document — `{columns, rows, rows_affected}`. Rows are objects keyed by column name, because a
//! producer reads them by name and a positional array would make every script count.
//!
//! Modes are enforced where they can be: on a `ro` grant the statement runs inside a READ ONLY
//! transaction, so the database itself refuses a write rather than a string comparison here guessing
//! whether it is one. A `rw` grant commits; `ro` always rolls back.
//!
//! What is deliberately absent: MySQL (a different wire protocol and a vocabulary nobody wants to
//! reconcile), and any LOCAL database (SQLite, DuckDB). A local file is a mount — its storage, its
//! tablespace and its CPU share belong to the node's environment, not to a grant row, and a venue
//! that managed a database file per call would be paying for that on every machine.

use anyhow::{bail, Context, Result};
use bytes::BytesMut;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use tokio_postgres::types::{IsNull, ToSql, Type};
use tokio_postgres::{Client, Row};

use crate::resource::{Interrupt, Material, Mode, Spec};

/// Run one statement on the granted database and answer its rows as JSON.
///
/// `params` are the positional `$1..$n` values as JSON: a JSON value is exactly the shape a script
/// can write, and the driver gets the Rust type the column actually wants (see [`JsonParam`]).
pub fn query(
    spec: &Spec,
    material: &Material,
    sql: &str,
    params: &[Value],
    cancel: Option<&dyn Interrupt>,
) -> Result<String> {
    if sql.trim().is_empty() {
        bail!("a `sql` query needs a statement");
    }
    if cancelled(cancel) {
        bail!("`sql` query cancelled before it started");
    }
    let dsn = material
        .credential
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .context("a `sql` grant needs a credential: a `postgres://user:…@host:port/db` DSN")?;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("sql: no runtime for the connection")?;
    let answer = runtime.block_on(run(dsn, spec.mode, sql, params))?;
    if cancelled(cancel) {
        bail!("`sql` query cancelled while it ran (the statement itself was not interrupted — give it a `statement_timeout` if that matters)");
    }
    Ok(answer.to_string())
}

/// One connection, one transaction, one statement.
async fn run(dsn: &str, mode: Mode, sql: &str, params: &[Value]) -> Result<Value> {
    let client = connect(dsn).await?;
    // A `ro` grant is enforced by the DATABASE: `READ ONLY` refuses a write by itself, so a script
    // cannot talk its way past the mode, and this file never has to parse SQL.
    let read_only = mode == Mode::ReadOnly;
    client
        .batch_execute(if read_only {
            "begin read only"
        } else {
            "begin"
        })
        .await
        .context("sql: the transaction did not open")?;

    let values: Vec<JsonParam> = params.iter().cloned().map(JsonParam).collect();
    let borrowed: Vec<&(dyn ToSql + Sync)> =
        values.iter().map(|p| p as &(dyn ToSql + Sync)).collect();

    let statement = client
        .prepare(sql)
        .await
        .with_context(|| format!("sql: {sql}"))?;
    // A statement that returns no columns is a write: the extended protocol answers a count for it
    // and nothing else. One branch here beats two shapes for the caller to remember.
    let answer = if statement.columns().is_empty() {
        let affected = client
            .execute(&statement, &borrowed)
            .await
            .with_context(|| format!("sql: {sql}"))?;
        json!({"columns": [], "rows": [], "rows_affected": affected})
    } else {
        let rows = client
            .query(&statement, &borrowed)
            .await
            .with_context(|| format!("sql: {sql}"))?;
        let columns: Vec<String> = statement
            .columns()
            .iter()
            .map(|c| c.name().to_string())
            .collect();
        let rows: Result<Vec<Value>> = rows.iter().map(|row| record(row, &columns)).collect();
        let rows = rows?;
        json!({"columns": columns, "rows": rows, "rows_affected": rows.len()})
    };

    // A read-only transaction has no write to keep; a read-write one does.
    client
        .batch_execute(if read_only { "rollback" } else { "commit" })
        .await
        .context("sql: the transaction did not close")?;
    Ok(answer)
}

/// One row as an object keyed by column name.
fn record(row: &Row, columns: &[String]) -> Result<Value> {
    let mut out = Map::with_capacity(columns.len());
    for (at, column) in columns.iter().enumerate() {
        out.insert(column.clone(), cell(row, at)?);
    }
    Ok(Value::Object(out))
}

/// One cell as JSON, by the type the server said the column has.
///
/// An unmapped type is a REFUSAL, not a null: a column that quietly answers nothing looks like a
/// column that is empty, and the script would go on to write something wrong. `numeric` is the usual
/// case — its decimal has no `f64` that would be true — so the sentence names the cast that works.
fn cell(row: &Row, at: usize) -> Result<Value> {
    let column = &row.columns()[at];
    let ty = column.type_();
    let named = |what: &str, got: Value| json!({what: got});
    let _ = named;
    Ok(match *ty {
        Type::BOOL => opt::<bool>(row, at)?.map_or(Value::Null, Value::Bool),
        Type::INT2 => opt::<i16>(row, at)?.map_or(Value::Null, |v| json!(v)),
        Type::INT4 => opt::<i32>(row, at)?.map_or(Value::Null, |v| json!(v)),
        Type::INT8 => opt::<i64>(row, at)?.map_or(Value::Null, |v| json!(v)),
        Type::FLOAT4 => opt::<f32>(row, at)?.map_or(Value::Null, |v| json!(v)),
        Type::FLOAT8 => opt::<f64>(row, at)?.map_or(Value::Null, |v| json!(v)),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME => {
            opt::<String>(row, at)?.map_or(Value::Null, Value::String)
        }
        Type::JSON | Type::JSONB => opt::<Value>(row, at)?.unwrap_or(Value::Null),
        Type::UUID => opt::<uuid::Uuid>(row, at)?.map_or(Value::Null, |v| json!(v.to_string())),
        Type::DATE => {
            opt::<chrono::NaiveDate>(row, at)?.map_or(Value::Null, |v| json!(v.to_string()))
        }
        Type::TIME => {
            opt::<chrono::NaiveTime>(row, at)?.map_or(Value::Null, |v| json!(v.to_string()))
        }
        Type::TIMESTAMP => opt::<chrono::NaiveDateTime>(row, at)?
            .map_or(Value::Null, |v| json!(v.and_utc().to_rfc3339())),
        Type::TIMESTAMPTZ => opt::<chrono::DateTime<chrono::Utc>>(row, at)?
            .map_or(Value::Null, |v| json!(v.to_rfc3339())),
        Type::BYTEA => opt::<Vec<u8>>(row, at)?.map_or(Value::Null, |v| {
            use base64::Engine as _;
            json!(base64::engine::general_purpose::STANDARD.encode(v))
        }),
        // `numeric` has no reader in `postgres-types` at all (the crate ships no NUMERIC codec), so a
        // `numeric` column is refused BY NAME with the cast that works — see `cell`. Not a decision
        // this node made: `f64` would round money, and there is nothing else here to read it into.
        ref other => bail!(
            "sql: column `{}` has type `{other}`, which this node has no mapping for — cast it in the \
             statement (e.g. `…::text`) and the row will carry it",
            column.name()
        ),
    })
}

fn opt<T>(row: &Row, at: usize) -> Result<Option<T>>
where
    T: for<'a> tokio_postgres::types::FromSql<'a>,
{
    row.try_get::<usize, Option<T>>(at).with_context(|| {
        format!(
            "sql: column `{}` did not read as its own type",
            row.columns()[at].name()
        )
    })
}

fn cancelled(cancel: Option<&dyn Interrupt>) -> bool {
    cancel.map(|c| c.cancelled()).unwrap_or(false)
}

/// Connect over TLS when the server offers it (the DSN's `sslmode` decides; `prefer` is the default
/// and falls back to plaintext). Web PKI roots, because a cloud database is the case this kind is
/// for — a private CA would be a second trust store the venue does not have yet.
async fn connect(dsn: &str) -> Result<Client> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    // `aws_lc_rs` is the provider rustls recommends (post-quantum key exchange included); `ring` is
    // still the one this workspace already builds, so the deprecated accessor is the honest choice —
    // the alternative is a second crypto backend compiled in for one connection.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .context("sql: the TLS versions did not resolve")?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let (client, connection) =
        tokio_postgres::connect(dsn, tokio_postgres_rustls::MakeRustlsConnect::new(config))
            .await
            .context("sql: the database did not accept the connection")?;
    // The connection object IS the socket's driver: dropping it would leave the client waiting for
    // answers nobody reads. It ends when the client does.
    tokio::spawn(async move {
        let _ = connection.await;
    });
    Ok(client)
}

/// A JSON value as a statement parameter.
///
/// The driver wants the Rust type the column wants, and a script has JSON — so the conversion is
/// made against the type the server declared for that `$n`, position by position. A string stays a
/// string (the server will coerce it to `int` when the column is one), a number is an `i64` or an
/// `f64`, and an object or an array rides as JSON text, which is what `json`/`jsonb` want.
#[derive(Debug)]
struct JsonParam(Value);

type BoxErr = Box<dyn std::error::Error + Sync + Send>;

impl JsonParam {
    fn json_bool(&self) -> Result<bool, BoxErr> {
        match &self.0 {
            Value::Bool(b) => Ok(*b),
            other => Err(format!("`{other}` is not a boolean").into()),
        }
    }

    fn json_i64(&self) -> Result<i64, BoxErr> {
        match &self.0 {
            Value::Number(n) => n
                .as_i64()
                .ok_or_else(|| format!("`{n}` is not an integer").into()),
            Value::String(s) => s
                .parse()
                .map_err(|_| -> BoxErr { format!("`{s}` is not an integer").into() }),
            other => Err(format!("`{other}` is not an integer").into()),
        }
    }

    fn json_f64(&self) -> Result<f64, BoxErr> {
        match &self.0 {
            Value::Number(n) => n
                .as_f64()
                .ok_or_else(|| format!("`{n}` is not a number").into()),
            Value::String(s) => s
                .parse()
                .map_err(|_| -> BoxErr { format!("`{s}` is not a number").into() }),
            other => Err(format!("`{other}` is not a number").into()),
        }
    }

    /// The value in the words a text-ish column takes: a string as-is, a number or a boolean in its
    /// own spelling, an object or an array as JSON text.
    fn json_text(&self) -> Result<String, BoxErr> {
        Ok(match &self.0 {
            Value::String(s) => s.clone(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),
            other => serde_json::to_string(other)?,
        })
    }
}

impl ToSql for JsonParam {
    /// The server names the type and the script names the value, so where the two disagree in SHAPE
    /// — a JSON number against an `int4` column — the shape follows the COLUMN. Sending an `i64`
    /// into `int4` is a binary-format error at the server, not a coercion, and that is the mistake
    /// this match exists to not make.
    fn to_sql(&self, ty: &Type, out: &mut BytesMut) -> Result<IsNull, BoxErr> {
        if self.0.is_null() {
            return Ok(IsNull::Yes);
        }
        match *ty {
            Type::BOOL => self.json_bool()?.to_sql(ty, out),
            Type::INT2 => i16::try_from(self.json_i64()?)
                .map_err(|e| -> BoxErr { e.to_string().into() })?
                .to_sql(ty, out),
            Type::INT4 => i32::try_from(self.json_i64()?)
                .map_err(|e| -> BoxErr { e.to_string().into() })?
                .to_sql(ty, out),
            Type::INT8 => self.json_i64()?.to_sql(ty, out),
            Type::FLOAT4 | Type::FLOAT8 => self.json_f64()?.to_sql(ty, out),
            Type::JSON | Type::JSONB => self.0.to_sql(ty, out),
            // Everything else reads its own text form (uuid, date, time, timestamps, text, numeric).
            _ => self.json_text()?.to_sql(ty, out),
        }
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }

    tokio_postgres::types::to_sql_checked!();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(mode: Mode) -> Spec {
        Spec {
            kind: "sql".into(),
            transport: crate::resource::Transport::Sql,
            at: None,
            mode,
        }
    }

    fn material(dsn: Option<&str>) -> Material {
        Material {
            base: "127.0.0.1:5432".into(),
            credential: dsn.map(str::to_string),
        }
    }

    #[test]
    fn a_query_with_no_statement_is_refused_before_a_connection_exists() {
        let err = query(
            &spec(Mode::ReadOnly),
            &material(Some("postgres://a@127.0.0.1/none")),
            "   ",
            &[],
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("needs a statement"), "{err}");
    }

    #[test]
    fn a_grant_with_no_credential_says_what_the_credential_is() {
        let err = query(
            &spec(Mode::ReadOnly),
            &material(None),
            "select 1",
            &[],
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("needs a credential"), "{err}");
    }

    /// A real database, when the environment names one. `PG_TEST_DSN` is what CI and a developer
    /// both read; without it the test says so instead of failing for the wrong reason.
    #[test]
    fn against_a_real_postgres_when_one_is_offered() {
        let Some(dsn) = std::env::var("PG_TEST_DSN").ok().filter(|s| !s.is_empty()) else {
            eprintln!("PG_TEST_DSN is not set — the live half of the sql kind did not run");
            return;
        };
        let read = query(
            &spec(Mode::ReadOnly),
            &material(Some(&dsn)),
            "select $1::int + 1 as n, $2::text as word, null::text as nothing",
            &[json!(41), json!("ok")],
            None,
        )
        .expect("a select answers");
        let read: Value = serde_json::from_str(&read).expect("json");
        assert_eq!(read["columns"], json!(["n", "word", "nothing"]));
        assert_eq!(read["rows"][0]["n"], json!(42));
        assert_eq!(read["rows"][0]["word"], json!("ok"));
        assert_eq!(read["rows"][0]["nothing"], Value::Null);

        // A write on a read-only grant is the DATABASE's refusal, not a string check here. The
        // chain is what carries the server's sentence — `{:#}` prints it, `{}` would show only the
        // context this file added.
        let err = query(
            &spec(Mode::ReadOnly),
            &material(Some(&dsn)),
            "create table if not exists ro_probe (n int)",
            &[],
            None,
        )
        .unwrap_err();
        let chain = format!("{err:#}");
        assert!(chain.contains("read-only transaction"), "{chain}");

        // And the same statement on a writable grant lands, so `ro` is a mode and not a stub.
        let wrote = query(
            &spec(Mode::ReadWrite),
            &material(Some(&dsn)),
            "create table ro_probe (n int)",
            &[],
            None,
        )
        .expect("a writable grant writes");
        let wrote: Value = serde_json::from_str(&wrote).expect("json");
        assert_eq!(
            wrote["rows"],
            json!([]),
            "a statement with no columns answers no rows"
        );
        assert_eq!(wrote["rows_affected"], json!(0));

        let inserted = query(
            &spec(Mode::ReadWrite),
            &material(Some(&dsn)),
            "insert into ro_probe (n) values ($1), ($2)",
            &[json!(1), json!(2)],
            None,
        )
        .expect("an insert");
        let inserted: Value = serde_json::from_str(&inserted).expect("json");
        assert_eq!(inserted["rows_affected"], json!(2));

        let counted = query(
            &spec(Mode::ReadOnly),
            &material(Some(&dsn)),
            "select count(*)::int8 as n from ro_probe",
            &[],
            None,
        )
        .expect("count");
        let counted: Value = serde_json::from_str(&counted).expect("json");
        assert_eq!(counted["rows"][0]["n"], json!(2));

        // The types a row most often carries, each answered as the JSON value that does not lie:
        // jsonb as the document, a boolean as a boolean, a float as a float, bytea as base64, and a
        // timestamp as RFC 3339.
        let typed = query(
            &spec(Mode::ReadOnly),
            &material(Some(&dsn)),
            "select '{\"a\":1}'::jsonb as doc, true as flag, 2.5::float8 as ratio, \
             'x'::bytea as blob, now() at time zone 'UTC' as at",
            &[],
            None,
        )
        .expect("a typed row");
        let typed: Value = serde_json::from_str(&typed).expect("json");
        let row = &typed["rows"][0];
        assert_eq!(row["doc"]["a"], json!(1));
        assert_eq!(row["flag"], json!(true));
        assert_eq!(row["ratio"], json!(2.5));
        assert_eq!(row["blob"], json!("eA=="), "one byte, base64");
        assert!(row["at"].is_string(), "{row}");

        // A type with no mapping is refused BY NAME, with the cast that works — never a silent null,
        // which would read as an empty column. `numeric` is the one that will come up first (money),
        // and it is not this node's choice: `postgres-types` ships no NUMERIC codec at all.
        for statement in ["select 1.25::numeric as price", "select '127.0.0.1'::inet as ip"] {
            let unmapped = query(
                &spec(Mode::ReadOnly),
                &material(Some(&dsn)),
                statement,
                &[],
                None,
            )
            .unwrap_err();
            let chain = format!("{unmapped:#}");
            assert!(chain.contains("no mapping"), "{statement}: {chain}");
            assert!(chain.contains("::text"), "the way out is named: {chain}");
        }

        // And the documented way out works, which is the only reason the refusal is acceptable.
        let cast = query(
            &spec(Mode::ReadOnly),
            &material(Some(&dsn)),
            "select 1.25::numeric::text as price",
            &[],
            None,
        )
        .expect("the cast the refusal names does work");
        let cast: Value = serde_json::from_str(&cast).expect("json");
        assert_eq!(cast["rows"][0]["price"], json!("1.25"));

        query(
            &spec(Mode::ReadWrite),
            &material(Some(&dsn)),
            "drop table ro_probe",
            &[],
            None,
        )
        .expect("the probe cleans up after itself");
    }
}
