//! glyx-db — async SQLite bindings for the Glyx runtime.
//!
//! Wraps `sqlx` with a simple open/query/run API.
//! All functions are async and designed to be called from tokio tasks.
//!
//! # Example
//! ```ignore
//! let pool = glyx_db::open("my_app.db").await?;
//! let rows = glyx_db::query(&pool, "SELECT * FROM items WHERE id = ?", vec![json!(1)]).await?;
//! glyx_db::run(&pool, "INSERT INTO items (name) VALUES (?)", vec![json!("hello")]).await?;
//! ```

pub use sqlx::sqlite::SqlitePool;

use anyhow::Result;
use futures_util::TryStreamExt;
use sqlx::{Column, Row};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

// ── Pool management ────────────────────────────────────────────────────────────

/// Open (or create) a SQLite database at the given path and return a connection pool.
///
/// - `":memory:"` opens an in-memory database.
/// - Any other path creates the file if it does not exist (`mode=rwc`).
/// - WAL journal mode and `synchronous=NORMAL` are set on every new pool for
///   fast concurrent writes without risking data loss on unexpected exit.
pub async fn open(path: &str) -> Result<SqlitePool> {
    // Build connect options directly to avoid URL-parsing issues with Windows
    // paths (backslashes confuse sqlx's sqlite: URI parser).
    let opts = if path == ":memory:" {
        SqliteConnectOptions::new()
            .filename(":memory:")
            .in_memory(true)
    } else {
        SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
    };

    let pool = SqlitePoolOptions::new()
        .max_connections(2)
        // Give up acquiring a connection after 5 s instead of blocking forever.
        // This surfaces lock errors quickly (e.g. WAL left by a previous crash).
        .acquire_timeout(std::time::Duration::from_secs(5))
        .connect_with(opts)
        .await?;

    sqlx::query("PRAGMA busy_timeout=5000").execute(&pool).await?;
    sqlx::query("PRAGMA trusted_schema=OFF").execute(&pool).await?;

    log::info!("glyx-db: opened {:?}", path);
    Ok(pool)
}

// ── Query (SELECT) ─────────────────────────────────────────────────────────────

/// Execute a SELECT query and return all rows as JSON objects.
///
/// `params` is a JSON array of values bound to `?` placeholders in order.
/// Each value is bound as an `Option<String>`; SQLite's type affinity converts
/// numeric strings back to integers/reals where the schema declares it.
pub async fn query(
    pool:   &SqlitePool,
    sql:    &str,
    params: Vec<serde_json::Value>,
) -> Result<Vec<serde_json::Map<String, serde_json::Value>>> {
    let mut q = sqlx::query(sql);
    for p in &params {
        q = q.bind(json_to_string(p));
    }

    let rows = q.fetch_all(pool).await?;
    Ok(rows.iter().map(row_to_map).collect())
}

fn row_to_map(row: &sqlx::sqlite::SqliteRow) -> serde_json::Map<String, serde_json::Value> {
    let mut map = serde_json::Map::new();
    for col in row.columns() {
        map.insert(col.name().to_string(), get_cell_value(row, col.ordinal()));
    }
    map
}

// ── Cursor (rows as they are read) ──────────────────────────────────────────────

/// Open an existing database file for reading only, for a cursor. It is a separate connection from the app's own pool, so a long read
/// neither holds one of the app's two connections nor blocks its writes (in WAL mode a reader and a writer do not wait for each other),
/// and it cannot change anything: a statement that writes fails. An in-memory database has no file to open, so it has no cursor.
pub async fn open_read_only(path: &str) -> Result<SqlitePool> {
    if path == ":memory:" {
        anyhow::bail!("a cursor needs a database file: an in-memory database cannot be opened a second time");
    }
    let opts = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .create_if_missing(false)
        .busy_timeout(std::time::Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(5))
        .connect_with(opts)
        .await?;
    sqlx::query("PRAGMA trusted_schema=OFF").execute(&pool).await?;
    Ok(pool)
}

/// Run a query and hand the rows over in batches of up to `batch_rows` as they are read, instead of collecting them all: memory stays
/// at one batch however many rows there are. `on_batch` is awaited for each batch (so a caller can wait for room before the next row is
/// read) and returns `false` to stop (the rest is not read). Answers the number of rows handed over. `params` are bound as in [`query`].
pub async fn query_batches<F>(
    pool:       &SqlitePool,
    sql:        &str,
    params:     Vec<serde_json::Value>,
    batch_rows: usize,
    mut on_batch: impl FnMut(Vec<serde_json::Map<String, serde_json::Value>>) -> F,
) -> Result<u64>
where
    F: std::future::Future<Output = bool>,
{
    let batch_rows = batch_rows.max(1);
    let mut q = sqlx::query(sql);
    for p in &params {
        q = q.bind(json_to_string(p));
    }
    let mut rows = q.fetch(pool);
    let mut batch = Vec::with_capacity(batch_rows.min(1024));
    let mut total = 0u64;
    while let Some(row) = rows.try_next().await? {
        batch.push(row_to_map(&row));
        if batch.len() >= batch_rows {
            total += batch.len() as u64;
            if !on_batch(std::mem::take(&mut batch)).await {
                return Ok(total);
            }
        }
    }
    if !batch.is_empty() {
        total += batch.len() as u64;
        on_batch(batch).await;
    }
    Ok(total)
}

// ── Run (INSERT / UPDATE / DELETE / DDL) ──────────────────────────────────────

/// Execute a non-SELECT statement and return `(rows_affected, last_insert_rowid)`.
///
/// `params` is a JSON array of values bound to `?` placeholders in order.
pub async fn run(
    pool:   &SqlitePool,
    sql:    &str,
    params: Vec<serde_json::Value>,
) -> Result<(u64, i64)> {
    let mut q = sqlx::query(sql);
    for p in &params {
        q = q.bind(json_to_string(p));
    }

    let result = q.execute(pool).await?;
    Ok((result.rows_affected(), result.last_insert_rowid()))
}

// ── Transaction ───────────────────────────────────────────────────────────────

/// A single SQL statement with its bound parameters for use in a transaction.
pub struct TxStmt {
    pub sql:    String,
    pub params: Vec<serde_json::Value>,
}

/// Execute a batch of SQL statements atomically.
///
/// All statements run inside a single SQLite transaction.  If any statement
/// fails the transaction is automatically rolled back; on success it is
/// committed.  Results of individual statements are discarded — this is for
/// INSERT / UPDATE / DELETE / DDL only, not SELECT.
pub async fn transaction(pool: &SqlitePool, stmts: Vec<TxStmt>) -> Result<()> {
    let mut tx = pool.begin().await?;
    for stmt in stmts {
        let mut q = sqlx::query(&stmt.sql);
        for p in &stmt.params {
            q = q.bind(json_to_string(&p));
        }
        q.execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

// ── Internal helpers ──────────────────────────────────────────────────────────

/// Convert a JSON value to `Option<String>` for binding.
/// NULL → None; everything else → Some(string representation).
/// SQLite's type affinity converts numeric strings to numbers when inserting
/// into columns with INTEGER/REAL affinity.
fn json_to_string(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::Null      => None,
        serde_json::Value::Bool(b)   => Some(if *b { "1" } else { "0" }.to_owned()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::String(s) => Some(s.clone()),
        _                            => Some(v.to_string()),
    }
}

// ── Vector Store ──────────────────────────────────────────────────────────────

/// An embedded vector store backed by SQLite.
///
/// Vectors are stored as raw f32 little-endian bytes in a BLOB column.
/// Similarity search is brute-force cosine similarity — correct and fast enough
/// for typical in-app vector datasets (< 100 k vectors).
#[derive(Clone)]
pub struct VectorStore {
    pub pool: SqlitePool,
}

/// Open (or create) a vector store database at the given path.
///
/// Accepts the same path format as [`open`], including `":memory:"`.
/// Creates the internal `__glyx_vectors` table if it does not already exist.
pub async fn open_vector_store(path: &str) -> Result<VectorStore> {
    let pool = open(path).await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS __glyx_vectors (
            table_name TEXT NOT NULL,
            id         TEXT NOT NULL,
            vector     BLOB NOT NULL,
            metadata   TEXT,
            PRIMARY KEY (table_name, id)
        )",
    )
    .execute(&pool)
    .await?;
    log::info!("glyx-db: vector store opened {:?}", path);
    Ok(VectorStore { pool })
}

/// Insert or replace a vector record in the given logical table.
///
/// - `table`    — namespace / collection name (e.g. `"embeddings"`).
/// - `id`       — unique string key for this record.
/// - `vector`   — embedding as a slice of `f32` values.
/// - `metadata` — optional JSON string stored alongside the vector.
pub async fn vector_upsert(
    store:    &VectorStore,
    table:    &str,
    id:       &str,
    vector:   &[f32],
    metadata: Option<&str>,
) -> Result<()> {
    let bytes: Vec<u8> = vector.iter().flat_map(|f| f.to_le_bytes()).collect();
    sqlx::query(
        "INSERT OR REPLACE INTO __glyx_vectors (table_name, id, vector, metadata) \
         VALUES (?, ?, ?, ?)",
    )
    .bind(table)
    .bind(id)
    .bind(bytes)
    .bind(metadata)
    .execute(&store.pool)
    .await?;
    Ok(())
}

/// Return the `limit` nearest records to `query` in the given table.
///
/// Results are sorted by descending cosine similarity (1.0 = identical direction).
/// Each entry is `(id, score, metadata_json_or_null)`.
pub async fn vector_search(
    store: &VectorStore,
    table: &str,
    query: &[f32],
    limit: usize,
) -> Result<Vec<(String, f32, Option<String>)>> {
    let rows = sqlx::query(
        "SELECT id, vector, metadata FROM __glyx_vectors WHERE table_name = ?",
    )
    .bind(table)
    .fetch_all(&store.pool)
    .await?;

    let mut scored: Vec<(String, f32, Option<String>)> = rows
        .iter()
        .filter_map(|row| {
            let id:   String         = row.try_get(0).ok()?;
            let bytes: Vec<u8>       = row.try_get(1).ok()?;
            let meta: Option<String> = row.try_get(2).ok()?;
            let vec = bytes_to_f32(&bytes);
            let score = cosine_similarity(query, &vec);
            Some((id, score, meta))
        })
        .collect();

    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    scored.truncate(limit);
    Ok(scored)
}

// ── Vector helpers ────────────────────────────────────────────────────────────

fn bytes_to_f32(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let dot:   f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let mag_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let mag_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if mag_a == 0.0 || mag_b == 0.0 { 0.0 } else { dot / (mag_a * mag_b) }
}

// ── Internal helpers ──────────────────────────────────────────────────────────

/// Read a single cell from a `SqliteRow` and convert it to a `serde_json::Value`.
///
/// Strategy: try `i64` first (INTEGER storage class), then `f64` (REAL), then
/// `String` (TEXT), then fall back to Null. sqlx enforces SQLite storage-class
/// type checking, so this sequence is always correct:
/// - NULL cells  → `try_get::<Option<i64>>` returns `Ok(None)` → Null
/// - INTEGER cells → `try_get::<Option<i64>>` returns `Ok(Some(n))`
/// - REAL cells    → `try_get::<Option<i64>>` returns `Err`, f64 returns `Ok(Some(f))`
/// - TEXT cells    → both numeric tries return `Err`, String returns `Ok(Some(s))`
fn get_cell_value(row: &sqlx::sqlite::SqliteRow, idx: usize) -> serde_json::Value {
    // NULL or INTEGER
    if let Ok(v) = row.try_get::<Option<i64>, _>(idx) {
        return match v {
            Some(n) => serde_json::Value::Number(n.into()),
            None    => serde_json::Value::Null,
        };
    }
    // REAL
    if let Ok(v) = row.try_get::<Option<f64>, _>(idx) {
        return match v {
            Some(f) => serde_json::Number::from_f64(f)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null),
            None => serde_json::Value::Null,
        };
    }
    // TEXT
    if let Ok(v) = row.try_get::<Option<String>, _>(idx) {
        return match v {
            Some(s) => serde_json::Value::String(s),
            None    => serde_json::Value::Null,
        };
    }
    serde_json::Value::Null
}

#[cfg(test)]
mod cursor_tests {
    use super::*;

    fn temp_db(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("glyx-db-cursor-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("t.db").to_string_lossy().into_owned()
    }

    async fn seeded(name: &str, rows: i64) -> String {
        let path = temp_db(name);
        let pool = open(&path).await.unwrap();
        run(&pool, "CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT, score REAL)", vec![]).await.unwrap();
        for i in 1..=rows {
            run(&pool, "INSERT INTO t (id, name, score) VALUES (?, ?, ?)", vec![serde_json::json!(i), serde_json::json!(format!("n{i}")), serde_json::json!(i as f64 / 2.0)]).await.unwrap();
        }
        pool.close().await;
        path
    }

    #[tokio::test]
    async fn rows_come_in_batches_of_the_size_asked_for() {
        let path = seeded("batches", 7).await;
        let pool = open_read_only(&path).await.unwrap();
        let mut sizes = Vec::new();
        let mut ids = Vec::new();
        let total = query_batches(&pool, "SELECT * FROM t ORDER BY id", vec![], 3, |rows| {
            sizes.push(rows.len());
            ids.extend(rows.iter().map(|r| r["id"].as_i64().unwrap()));
            async { true }
        }).await.unwrap();
        assert_eq!(sizes, vec![3, 3, 1]);
        assert_eq!(ids, vec![1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(total, 7);
        pool.close().await;
    }

    #[tokio::test]
    async fn a_row_has_the_same_shape_as_with_query() {
        let path = seeded("shape", 2).await;
        let pool = open_read_only(&path).await.unwrap();
        let via_query = query(&pool, "SELECT * FROM t ORDER BY id", vec![]).await.unwrap();
        let mut via_cursor = Vec::new();
        query_batches(&pool, "SELECT * FROM t ORDER BY id", vec![], 100, |rows| { via_cursor.extend(rows); async { true } }).await.unwrap();
        assert_eq!(via_query, via_cursor);
        assert_eq!(via_cursor[1]["name"], "n2");
        assert_eq!(via_cursor[1]["score"], 1.0);
        pool.close().await;
    }

    #[tokio::test]
    async fn returning_false_stops_and_the_rest_is_not_read() {
        let path = seeded("stop", 50).await;
        let pool = open_read_only(&path).await.unwrap();
        let mut batches = 0;
        let total = query_batches(&pool, "SELECT * FROM t ORDER BY id", vec![], 10, |_| { batches += 1; let more = batches < 2; async move { more } }).await.unwrap();
        assert_eq!(batches, 2, "asked again until it said stop");
        assert_eq!(total, 20);
        pool.close().await;
    }

    #[tokio::test]
    async fn parameters_are_bound_and_an_empty_result_is_no_batch() {
        let path = seeded("params", 10).await;
        let pool = open_read_only(&path).await.unwrap();
        let mut seen = Vec::new();
        query_batches(&pool, "SELECT id FROM t WHERE id > ? ORDER BY id", vec![serde_json::json!(8)], 5, |rows| { seen.extend(rows); async { true } }).await.unwrap();
        assert_eq!(seen.len(), 2);
        let mut calls = 0;
        let total = query_batches(&pool, "SELECT id FROM t WHERE id > ?", vec![serde_json::json!(999)], 5, |_| { calls += 1; async { true } }).await.unwrap();
        assert_eq!((calls, total), (0, 0));
        pool.close().await;
    }

    #[tokio::test]
    async fn a_cursor_cannot_write_and_a_bad_statement_is_an_error() {
        let path = seeded("readonly", 1).await;
        let pool = open_read_only(&path).await.unwrap();
        let err = query_batches(&pool, "INSERT INTO t (id, name) VALUES (99, 'x')", vec![], 5, |_| async { true }).await.unwrap_err().to_string();
        assert!(err.to_lowercase().contains("readonly") || err.to_lowercase().contains("read-only") || err.to_lowercase().contains("read only"), "{err}");
        assert!(query_batches(&pool, "SELEKT nonsense", vec![], 5, |_| async { true }).await.is_err());
        pool.close().await;
        let again = open(&path).await.unwrap();
        assert_eq!(query(&again, "SELECT COUNT(*) AS n FROM t", vec![]).await.unwrap()[0]["n"], 1);
        again.close().await;
    }

    #[tokio::test]
    async fn there_is_no_cursor_on_a_memory_database_or_a_missing_file() {
        assert!(open_read_only(":memory:").await.unwrap_err().to_string().contains("database file"));
        assert!(open_read_only(&temp_db("missing")).await.is_err(), "a cursor does not create the file");
    }

    #[tokio::test]
    async fn a_cursor_reads_while_the_app_writes() {
        let path = seeded("concurrent", 5).await;
        let app = open(&path).await.unwrap();
        let reader = open_read_only(&path).await.unwrap();
        let mut n = 0;
        query_batches(&reader, "SELECT * FROM t ORDER BY id", vec![], 2, |rows| { n += rows.len(); async { true } }).await.unwrap();
        run(&app, "INSERT INTO t (id, name) VALUES (100, 'later')", vec![]).await.unwrap();
        assert_eq!(n, 5);
        let rows = query(&reader, "SELECT COUNT(*) AS n FROM t", vec![]).await.unwrap();
        assert_eq!(rows[0]["n"], 6, "a new read sees the write");
        reader.close().await;
        app.close().await;
    }
}
