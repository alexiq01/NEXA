//! SQLite for the VM target (v1.0.0 stdlib completion), backing
//! `std::db` through the `__nexa_db_*` intrinsics.
//!
//! The VM links a bundled SQLite via `rusqlite` (the `bundled`
//! feature compiles the SQLite amalgamation, so no system library
//! is needed and every platform behaves identically). The native
//! target implements the same intrinsic contract in the C runtime
//! (`runtime/native/nexa_runtime.c`) by dlopening the system
//! libsqlite3 on first use, mirroring the OpenSSL TLS pattern: a
//! machine without libsqlite3 gets a clear error from `db::open`,
//! not a program that fails to start. On `wasm32` (browser) every
//! operation fails with "database is not available in the
//! browser", matching the filesystem/networking stubs in the VM.
//!
//! Parameters are always bound through the prepared-statement API
//! as TEXT — never interpolated into the SQL string — so a
//! parameter value cannot break out of its `?` placeholder (no SQL
//! injection through parameters). SQLite column affinity converts
//! numeric text for numeric columns; `typeof(?)` on a bare
//! parameter still reads `text`, which `docs/stdlib.md` states.

/// One open SQLite database (VM target). The handle registry lives
/// in the VM; this type is just the connection plus the two
/// operations the intrinsics expose.
#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use rusqlite::types::ValueRef;
    use rusqlite::{params_from_iter, Connection};

    pub struct Database {
        connection: Connection,
    }

    impl Database {
        /// Open (creating if needed) the database at `path`;
        /// `:memory:` is a private in-memory database.
        ///
        /// # Errors
        /// Returns SQLite's message when the file cannot be opened
        /// (missing directory, not a database, permission denied).
        pub fn open(path: &str) -> Result<Self, String> {
            let connection = if path == ":memory:" {
                Connection::open_in_memory()
            } else {
                Connection::open(path)
            }
            .map_err(|error| error.to_string())?;
            Ok(Self { connection })
        }

        /// Run one statement with `params` bound to its `?`
        /// placeholders; returns how many rows it changed.
        ///
        /// # Errors
        /// Returns SQLite's message on bad SQL, a parameter-count
        /// mismatch, or a constraint violation. Only the first
        /// statement in `sql` runs; a second statement is an
        /// error, so a smuggled statement can never execute.
        pub fn exec(&self, sql: &str, params: &[String]) -> Result<i64, String> {
            // Connection::execute (with rusqlite's extra_check
            // feature) rejects a second statement in the tail.
            let changed = self
                .connection
                .execute(sql, params_from_iter(params.iter()))
                .map_err(|error| error.to_string())?;
            Ok(i64::try_from(changed).unwrap_or(i64::MAX))
        }

        /// Run one query with `params` bound to its `?`
        /// placeholders and return the encoded row set the
        /// `__nexa_db_query` intrinsic contract defines: element 0
        /// is the column count as decimal text, then the column
        /// names, then the cells in row-major order, each cell
        /// prefixed `T` (text form of the value) or exactly `N`
        /// (SQL NULL). BLOB cells decode as lossy UTF-8 text.
        ///
        /// # Errors
        /// Returns SQLite's message on bad SQL or a
        /// parameter-count mismatch.
        pub fn query(&self, sql: &str, params: &[String]) -> Result<Vec<String>, String> {
            // prepare() compiles the first statement only; any
            // trailing text never runs (db::exec rejects it
            // outright, query ignores it — see docs/stdlib.md).
            let mut statement = self
                .connection
                .prepare(sql)
                .map_err(|error| error.to_string())?;
            let columns = statement.column_count();
            let mut encoded = Vec::with_capacity(columns + 1);
            encoded.push(columns.to_string());
            for index in 0..columns {
                encoded.push(statement.column_name(index).unwrap_or("").to_owned());
            }
            let mut rows = statement
                .query(params_from_iter(params.iter()))
                .map_err(|error| error.to_string())?;
            while let Some(row) = rows.next().map_err(|error| error.to_string())? {
                for index in 0..columns {
                    let cell = match row.get_ref(index).map_err(|e| e.to_string())? {
                        ValueRef::Null => "N".to_owned(),
                        ValueRef::Integer(value) => format!("T{value}"),
                        ValueRef::Real(value) => format!("T{}", format_real(value)),
                        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => {
                            format!("T{}", String::from_utf8_lossy(bytes))
                        }
                    };
                    encoded.push(cell);
                }
            }
            Ok(encoded)
        }
    }

    /// Text form of a REAL cell. SQLite's own `CAST(x AS TEXT)`
    /// (what the native target reads via `sqlite3_column_text`)
    /// prints integral reals with a trailing `.0` (`2.0`, not
    /// `2`); match it so both targets return identical cells.
    fn format_real(value: f64) -> String {
        // Exact comparison is the point: only integral values get
        // the trailing `.0`.
        #[allow(clippy::float_cmp)]
        if value == value.trunc() && value.is_finite() && value.abs() < 1e15 {
            format!("{value:.1}")
        } else {
            // Rust's shortest-round-trip Display and SQLite's
            // %!.15g can differ in the last digits for extreme
            // values; docs/stdlib.md tells programs to parse
            // numeric cells, not match their exact text.
            format!("{value}")
        }
    }
}

/// Browser stub: no filesystem, so no database can exist.
#[cfg(target_arch = "wasm32")]
mod imp {
    const BROWSER: &str = "database is not available in the browser";

    pub struct Database {
        _private: (),
    }

    impl Database {
        /// # Errors
        /// Always fails in the browser.
        pub fn open(_path: &str) -> Result<Self, String> {
            Err(BROWSER.to_owned())
        }

        /// # Errors
        /// Always fails in the browser.
        pub fn exec(&self, _sql: &str, _params: &[String]) -> Result<i64, String> {
            Err(BROWSER.to_owned())
        }

        /// # Errors
        /// Always fails in the browser.
        pub fn query(&self, _sql: &str, _params: &[String]) -> Result<Vec<String>, String> {
            Err(BROWSER.to_owned())
        }
    }
}

pub use imp::Database;

#[cfg(test)]
mod tests {
    use super::*;

    fn params(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn crud_params_and_encoding() {
        let db = Database::open(":memory:").expect("open memory db");
        db.exec(
            "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT, score REAL, note TEXT)",
            &[],
        )
        .expect("create");
        // A quote (and a would-be injection) inside a bound
        // parameter is inert data.
        let changed = db
            .exec(
                "INSERT INTO users (name, score, note) VALUES (?, ?, ?)",
                &params(&["O'Brien'); DROP TABLE users; --", "2.5", "hi"]),
            )
            .expect("insert");
        assert_eq!(changed, 1);
        db.exec(
            "INSERT INTO users (name, score, note) VALUES (?, ?, NULL)",
            &params(&["sara", "2"]),
        )
        .expect("insert 2");
        let rows = db
            .query("SELECT id, name, score, note FROM users ORDER BY id", &[])
            .expect("select");
        assert_eq!(
            rows,
            vec![
                "4",
                "id",
                "name",
                "score",
                "note",
                "T1",
                "TO'Brien'); DROP TABLE users; --",
                "T2.5",
                "Thi",
                "T2",
                "Tsara",
                "T2.0",
                "N",
            ]
        );
        // Numeric text parameter + column affinity: matches id 2.
        let rows = db
            .query("SELECT name FROM users WHERE id = ?", &params(&["2"]))
            .expect("select by id");
        assert_eq!(rows, vec!["1", "name", "Tsara"]);
        let changed = db
            .exec(
                "UPDATE users SET score = ? WHERE name = ?",
                &params(&["9", "sara"]),
            )
            .expect("update");
        assert_eq!(changed, 1);
        let changed = db
            .exec("DELETE FROM users WHERE id = ?", &params(&["1"]))
            .expect("delete");
        assert_eq!(changed, 1);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn errors_are_messages_not_panics() {
        let db = Database::open(":memory:").expect("open memory db");
        assert!(db.exec("SELEC oops", &[]).is_err());
        assert!(db.query("SELECT * FROM missing", &[]).is_err());
        assert!(db.exec("SELECT ? + ?", &params(&["1"])).is_err());
        // A second smuggled statement is rejected, never run.
        db.exec("CREATE TABLE t (x INTEGER)", &[]).expect("create");
        assert!(db
            .exec("INSERT INTO t VALUES (1); DROP TABLE t", &[])
            .is_err());
        let rows = db.query("SELECT count(*) FROM t", &[]).expect("count");
        assert_eq!(rows, vec!["1", "count(*)", "T0"]);
        // Transactions are plain statements through exec.
        db.exec("BEGIN", &[]).expect("begin");
        db.exec("INSERT INTO t VALUES (?)", &params(&["7"]))
            .expect("insert in tx");
        db.exec("ROLLBACK", &[]).expect("rollback");
        let rows = db.query("SELECT count(*) FROM t", &[]).expect("count");
        assert_eq!(rows[2], "T0");
    }
}
