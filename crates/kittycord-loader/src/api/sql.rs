use core::ffi::{CStr, c_char, c_int, c_void};
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Number, Value, json};

pub const ROW_LIMIT: usize = 10_000;
pub const TIME_LIMIT: Duration = Duration::from_secs(2);
const BUSY_TIMEOUT: Duration = Duration::from_millis(500);

const SQLITE_OK: c_int = 0;
const SQLITE_INTERRUPT: c_int = 9;
const SQLITE_ROW: c_int = 100;
const SQLITE_DONE: c_int = 101;
const SQLITE_OPEN_READONLY: c_int = 1;
const SQLITE_OPEN_READWRITE: c_int = 2;
const SQLITE_OPEN_CREATE: c_int = 4;
const SQLITE_OPEN_NOMUTEX: c_int = 32768;
const SQLITE_DENY: c_int = 1;
const SQLITE_PRAGMA: c_int = 19;
const SQLITE_READ: c_int = 20;
const SQLITE_SELECT: c_int = 21;
const SQLITE_ATTACH: c_int = 24;
const SQLITE_DETACH: c_int = 25;
const SQLITE_FUNCTION: c_int = 31;
const SQLITE_RECURSIVE: c_int = 33;
const SQLITE_INTEGER: c_int = 1;
const SQLITE_FLOAT: c_int = 2;
const SQLITE_TEXT: c_int = 3;
const SQLITE_BLOB: c_int = 4;
const SQLITE_NULL: c_int = 5;
const SQLITE_DBCONFIG_ENABLE_LOAD_EXTENSION: c_int = 1005;
const SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE: c_int = 1006;
const SQLITE_DBCONFIG_DEFENSIVE: c_int = 1010;
const SQLITE_TRANSIENT: *const c_void = -1isize as *const c_void;
const TIMEOUT_ERROR: &str = "the query took too long and was stopped";

#[cfg_attr(windows, link(name = "winsqlite3"))]
#[cfg_attr(
    target_os = "linux",
    link(name = "libsqlite3.so.0", kind = "dylib", modifiers = "+verbatim")
)]
#[cfg_attr(target_os = "macos", link(name = "sqlite3"))]
unsafe extern "C" {
    fn sqlite3_open_v2(path: *const c_char, db: *mut *mut c_void, flags: c_int, vfs: *const c_char) -> c_int;
    fn sqlite3_close(db: *mut c_void) -> c_int;
    fn sqlite3_errmsg(db: *mut c_void) -> *const c_char;
    fn sqlite3_prepare_v2(
        db: *mut c_void,
        sql: *const c_char,
        len: c_int,
        stmt: *mut *mut c_void,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_finalize(stmt: *mut c_void) -> c_int;
    fn sqlite3_step(stmt: *mut c_void) -> c_int;
    fn sqlite3_stmt_readonly(stmt: *mut c_void) -> c_int;
    fn sqlite3_bind_parameter_count(stmt: *mut c_void) -> c_int;
    fn sqlite3_bind_null(stmt: *mut c_void, index: c_int) -> c_int;
    fn sqlite3_bind_int64(stmt: *mut c_void, index: c_int, value: i64) -> c_int;
    fn sqlite3_bind_double(stmt: *mut c_void, index: c_int, value: f64) -> c_int;
    fn sqlite3_bind_text(
        stmt: *mut c_void,
        index: c_int,
        text: *const c_char,
        len: c_int,
        destroy: *const c_void,
    ) -> c_int;
    fn sqlite3_column_count(stmt: *mut c_void) -> c_int;
    fn sqlite3_column_name(stmt: *mut c_void, index: c_int) -> *const c_char;
    fn sqlite3_column_type(stmt: *mut c_void, index: c_int) -> c_int;
    fn sqlite3_column_int64(stmt: *mut c_void, index: c_int) -> i64;
    fn sqlite3_column_double(stmt: *mut c_void, index: c_int) -> f64;
    fn sqlite3_column_text(stmt: *mut c_void, index: c_int) -> *const u8;
    fn sqlite3_column_blob(stmt: *mut c_void, index: c_int) -> *const u8;
    fn sqlite3_column_bytes(stmt: *mut c_void, index: c_int) -> c_int;
    fn sqlite3_set_authorizer(
        db: *mut c_void,
        authorizer: Option<
            unsafe extern "C" fn(
                *mut c_void,
                c_int,
                *const c_char,
                *const c_char,
                *const c_char,
                *const c_char,
            ) -> c_int,
        >,
        arg: *mut c_void,
    ) -> c_int;
    fn sqlite3_progress_handler(
        db: *mut c_void,
        steps: c_int,
        handler: Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
        arg: *mut c_void,
    );
    fn sqlite3_busy_timeout(db: *mut c_void, ms: c_int) -> c_int;
    fn sqlite3_enable_load_extension(db: *mut c_void, onoff: c_int) -> c_int;
    fn sqlite3_db_config(db: *mut c_void, op: c_int, ...) -> c_int;
}

struct Db(*mut c_void);

impl Db {
    fn open(path: &Path, read_only: bool, vfs: Option<&CStr>) -> Result<Self, String> {
        let text = path
            .to_str()
            .ok_or_else(|| "the cache database path is not valid UTF-8".to_owned())?;
        let path = CString::new(text).map_err(|_| "the cache database path contains a NUL byte".to_owned())?;
        let flags = match read_only {
            true => SQLITE_OPEN_READONLY | SQLITE_OPEN_NOMUTEX,
            false => SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_NOMUTEX,
        };
        let mut db = std::ptr::null_mut();
        let code = unsafe {
            sqlite3_open_v2(
                path.as_ptr(),
                &mut db,
                flags,
                vfs.map_or(std::ptr::null(), CStr::as_ptr),
            )
        };
        if db.is_null() {
            return Err("the cache database could not be opened".to_owned());
        }
        let db = Self(db);
        match code {
            SQLITE_OK => Ok(db),
            _ => Err(format!("could not open {}: {}", path.to_string_lossy(), db.message())),
        }
    }

    fn message(&self) -> String {
        let message = unsafe { sqlite3_errmsg(self.0) };
        match message.is_null() {
            true => "the cache database returned an error".to_owned(),
            false => unsafe { CStr::from_ptr(message) }.to_string_lossy().into_owned(),
        }
    }

    fn exec(&self, sql: &str) -> Result<(), String> {
        let sql = CString::new(sql).map_err(|_| "the statement contains a NUL byte".to_owned())?;
        let mut stmt = std::ptr::null_mut();
        let code = unsafe { sqlite3_prepare_v2(self.0, sql.as_ptr(), -1, &mut stmt, std::ptr::null_mut()) };
        let stmt = Stmt(stmt);
        if code != SQLITE_OK {
            return Err(self.message());
        }
        if stmt.0.is_null() {
            return Ok(());
        }
        loop {
            match unsafe { sqlite3_step(stmt.0) } {
                SQLITE_ROW => continue,
                SQLITE_DONE => return Ok(()),
                _ => return Err(self.message()),
            }
        }
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                sqlite3_close(self.0);
            }
        }
    }
}

struct Stmt(*mut c_void);

impl Drop for Stmt {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                sqlite3_finalize(self.0);
            }
        }
    }
}

enum SqlArg {
    Null,
    Integer(i64),
    Float(f64),
    Text(String),
}

struct Limits {
    row_limit: usize,
    time_limit: Duration,
    busy_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            row_limit: ROW_LIMIT,
            time_limit: TIME_LIMIT,
            busy_timeout: BUSY_TIMEOUT,
        }
    }
}

fn denied_function(name: *const c_char) -> bool {
    if name.is_null() {
        return true;
    }
    unsafe { CStr::from_ptr(name) }
        .to_bytes()
        .eq_ignore_ascii_case(b"load_extension")
}

unsafe extern "C" fn authorizer(
    _user: *mut c_void,
    action: c_int,
    _first: *const c_char,
    second: *const c_char,
    _database: *const c_char,
    _trigger: *const c_char,
) -> c_int {
    if matches!(action, SQLITE_ATTACH | SQLITE_DETACH | SQLITE_PRAGMA) {
        return SQLITE_DENY;
    }
    match action {
        SQLITE_SELECT | SQLITE_READ | SQLITE_RECURSIVE => SQLITE_OK,
        SQLITE_FUNCTION if !denied_function(second) => SQLITE_OK,
        _ => SQLITE_DENY,
    }
}

unsafe extern "C" fn check_deadline(arg: *mut c_void) -> c_int {
    if arg.is_null() {
        return 1;
    }
    let deadline = unsafe { &*arg.cast::<Instant>() };
    c_int::from(Instant::now() > *deadline)
}

fn parse_args(json: &str) -> Result<Vec<SqlArg>, String> {
    let value: Value = serde_json::from_str(json).map_err(|err| format!("arguments must be JSON: {err}"))?;
    let Value::Array(items) = value else {
        return Err("arguments must be an array".to_owned());
    };
    let mut args = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Value::Null => args.push(SqlArg::Null),
            Value::Number(number) => match number.as_i64() {
                Some(value) => args.push(SqlArg::Integer(value)),
                None => match number.as_f64() {
                    Some(value) => args.push(SqlArg::Float(value)),
                    None => return Err("arguments contain a number that cannot be bound".to_owned()),
                },
            },
            Value::String(text) => args.push(SqlArg::Text(text)),
            _ => return Err("arguments must be strings, numbers or null".to_owned()),
        }
    }
    Ok(args)
}

fn validate(sql: &str) -> Result<(), String> {
    if sql.is_empty() {
        return Err("the query is empty".to_owned());
    }
    if sql.contains('\0') {
        return Err("the query contains a NUL byte".to_owned());
    }
    let mut rest = sql;
    loop {
        rest = rest.trim_start_matches(char::is_whitespace);
        if let Some(after) = rest.strip_prefix("--") {
            rest = after.split_once('\n').map_or("", |(_, tail)| tail);
        } else if let Some(after) = rest.strip_prefix("/*") {
            let Some((_, tail)) = after.split_once("*/") else {
                return Err("the query has an unterminated comment".to_owned());
            };
            rest = tail;
        } else {
            break;
        }
    }
    let keyword_len = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
    let keyword = &rest[..keyword_len];
    if !keyword.eq_ignore_ascii_case("select") && !keyword.eq_ignore_ascii_case("with") {
        return Err("only SELECT and WITH ... SELECT queries are allowed".to_owned());
    }
    Ok(())
}

fn has_more_statements(mut rest: &[u8]) -> bool {
    loop {
        while let Some((&first, tail)) = rest.split_first() {
            if first.is_ascii_whitespace() || first == b';' {
                rest = tail;
            } else {
                break;
            }
        }
        if let Some(after) = rest.strip_prefix(b"--") {
            rest = after.split(|byte| *byte == b'\n').nth(1).unwrap_or(&[]);
            continue;
        }
        if let Some(after) = rest.strip_prefix(b"/*") {
            match after.windows(2).position(|window| window == b"*/") {
                Some(position) => {
                    rest = &after[position + 2..];
                    continue;
                }
                None => return false,
            }
        }
        return !rest.is_empty();
    }
}

fn main_account(files: &Path) -> Option<String> {
    let bytes = std::fs::read(files.join("device_prefs.json")).ok()?;
    let prefs: Value = serde_json::from_slice(&bytes).ok()?;
    let id = prefs.get("desktop.main_account")?.as_str()?;
    (!id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())).then(|| id.to_owned())
}

fn database_in(files: &Path) -> Result<PathBuf, String> {
    let dir = files.join("store");
    if let Some(path) = main_account(files)
        .map(|id| dir.join(id).join("cache.sqlite"))
        .filter(|path| path.is_file())
    {
        return Ok(path);
    }
    std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("cache.sqlite"))
        .filter_map(|path| Some((std::fs::metadata(&path).ok()?.modified().ok()?, path)))
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, path)| path)
        .ok_or_else(|| format!("no cache database under {}", dir.display()))
}

fn data_root() -> Option<PathBuf> {
    std::env::var_os("LIBDISCORD_DATA_DIR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(crate::phoenix_home)
}

fn open_read_only(path: &Path, busy_timeout: Duration) -> Result<Db, String> {
    let vfs = if cfg!(windows) { None } else { Some(c"unix-none") };
    let db = Db::open(path, true, vfs)?;
    if !cfg!(windows) {
        let mut out = 0;
        let code = unsafe {
            sqlite3_db_config(
                db.0,
                SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                1 as c_int,
                std::ptr::addr_of_mut!(out),
            )
        };
        if code != SQLITE_OK {
            return Err(db.message());
        }
        db.exec("PRAGMA locking_mode = EXCLUSIVE")?;
    }
    let mut out = 0;
    let code = unsafe {
        sqlite3_db_config(
            db.0,
            SQLITE_DBCONFIG_ENABLE_LOAD_EXTENSION,
            0 as c_int,
            std::ptr::addr_of_mut!(out),
        )
    };
    if code != SQLITE_OK {
        return Err(db.message());
    }
    let code = unsafe { sqlite3_db_config(db.0, SQLITE_DBCONFIG_DEFENSIVE, 1 as c_int, std::ptr::addr_of_mut!(out)) };
    if code != SQLITE_OK {
        return Err(db.message());
    }
    if unsafe { sqlite3_enable_load_extension(db.0, 0) } != SQLITE_OK {
        return Err(db.message());
    }
    db.exec("PRAGMA query_only = ON")?;
    let busy = busy_timeout.as_millis().min(c_int::MAX as u128) as c_int;
    if unsafe { sqlite3_busy_timeout(db.0, busy) } != SQLITE_OK {
        return Err(db.message());
    }
    if unsafe { sqlite3_set_authorizer(db.0, Some(authorizer), std::ptr::null_mut()) } != SQLITE_OK {
        return Err(db.message());
    }
    Ok(db)
}

fn bind(db: &Db, stmt: &Stmt, args: &[SqlArg]) -> Result<(), String> {
    let expected = unsafe { sqlite3_bind_parameter_count(stmt.0) } as usize;
    if args.len() != expected {
        return Err(format!("expected {expected} arguments, got {}", args.len()));
    }
    for (index, arg) in args.iter().enumerate() {
        let at = (index + 1) as c_int;
        let code = match arg {
            SqlArg::Null => unsafe { sqlite3_bind_null(stmt.0, at) },
            SqlArg::Integer(value) => unsafe { sqlite3_bind_int64(stmt.0, at, *value) },
            SqlArg::Float(value) => unsafe { sqlite3_bind_double(stmt.0, at, *value) },
            SqlArg::Text(text) => {
                let len = c_int::try_from(text.len()).map_err(|_| "an argument is too long".to_owned())?;
                unsafe { sqlite3_bind_text(stmt.0, at, text.as_ptr().cast(), len, SQLITE_TRANSIENT) }
            }
        };
        if code != SQLITE_OK {
            return Err(db.message());
        }
    }
    Ok(())
}

fn cell(stmt: &Stmt, index: c_int) -> Result<Value, String> {
    match unsafe { sqlite3_column_type(stmt.0, index) } {
        SQLITE_NULL => Ok(Value::Null),
        SQLITE_INTEGER => Ok(Value::from(unsafe { sqlite3_column_int64(stmt.0, index) })),
        SQLITE_FLOAT => {
            let value = unsafe { sqlite3_column_double(stmt.0, index) };
            Ok(Number::from_f64(value).map_or(Value::Null, Value::Number))
        }
        SQLITE_TEXT => {
            let ptr = unsafe { sqlite3_column_text(stmt.0, index) };
            let len = unsafe { sqlite3_column_bytes(stmt.0, index) };
            if ptr.is_null() || len <= 0 {
                return Ok(Value::String(String::new()));
            }
            let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
            Ok(Value::String(String::from_utf8_lossy(bytes).into_owned()))
        }
        SQLITE_BLOB => {
            let ptr = unsafe { sqlite3_column_blob(stmt.0, index) };
            let len = unsafe { sqlite3_column_bytes(stmt.0, index) };
            let bytes = match (ptr.is_null(), len > 0) {
                (false, true) => unsafe { std::slice::from_raw_parts(ptr, len as usize) },
                _ => &[][..],
            };
            Ok(json!({ "base64": crate::api::local_net::base64_encode(bytes) }))
        }
        _ => Err("the query returned a column of an unknown type".to_owned()),
    }
}

fn execute(db: &Db, sql: &str, args: &[SqlArg], limits: &Limits, deadline: Instant) -> Result<Value, String> {
    let sql = CString::new(sql).map_err(|_| "the query contains a NUL byte".to_owned())?;
    let mut stmt = std::ptr::null_mut();
    let mut tail = std::ptr::null();
    let code = unsafe { sqlite3_prepare_v2(db.0, sql.as_ptr(), -1, &mut stmt, &mut tail) };
    let stmt = Stmt(stmt);
    if code == SQLITE_INTERRUPT {
        return Err(TIMEOUT_ERROR.to_owned());
    }
    if code != SQLITE_OK {
        return Err(db.message());
    }
    if stmt.0.is_null() {
        return Err("the query has no statement".to_owned());
    }
    if unsafe { sqlite3_stmt_readonly(stmt.0) } == 0 {
        return Err("only read-only SELECT and WITH ... SELECT queries are allowed".to_owned());
    }
    if !tail.is_null() && has_more_statements(unsafe { CStr::from_ptr(tail) }.to_bytes()) {
        return Err("only one statement is allowed".to_owned());
    }
    bind(db, &stmt, args)?;
    let column_count = unsafe { sqlite3_column_count(stmt.0) };
    let columns = (0..column_count)
        .map(|index| {
            let name = unsafe { sqlite3_column_name(stmt.0, index) };
            match name.is_null() {
                true => format!("column{index}"),
                false => unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned(),
            }
        })
        .collect::<Vec<_>>();
    let mut rows = Vec::new();
    while rows.len() < limits.row_limit {
        if Instant::now() > deadline {
            return Err(TIMEOUT_ERROR.to_owned());
        }
        let code = unsafe { sqlite3_step(stmt.0) };
        match code {
            SQLITE_ROW => {
                let mut cells = Vec::with_capacity(columns.len());
                for index in 0..column_count {
                    cells.push(cell(&stmt, index)?);
                }
                rows.push(Value::Array(cells));
            }
            SQLITE_DONE => break,
            SQLITE_INTERRUPT => return Err(TIMEOUT_ERROR.to_owned()),
            _ => return Err(db.message()),
        }
    }
    Ok(json!({ "columns": columns, "rows": rows }))
}

fn query_in(root: &Path, sql: &str, args: &[SqlArg], limits: &Limits) -> Result<Value, String> {
    validate(sql)?;
    let database = database_in(root)?;
    let db = open_read_only(&database, limits.busy_timeout)?;
    let Some(mut deadline) = Instant::now().checked_add(limits.time_limit) else {
        return Err("the query time limit is too large".to_owned());
    };
    unsafe {
        sqlite3_progress_handler(
            db.0,
            1000,
            Some(check_deadline),
            std::ptr::addr_of_mut!(deadline).cast(),
        );
    }
    let result = execute(&db, sql, args, limits, deadline);
    unsafe {
        sqlite3_progress_handler(db.0, 0, None, std::ptr::null_mut());
    }
    result
}

pub fn query(sql: &str, args_json: &str) -> Result<Value, String> {
    let args = parse_args(args_json)?;
    let root = data_root().ok_or_else(|| "the Phoenix data folder was not found".to_owned())?;
    query_in(&root, sql, &args, &Limits::default())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct Fixture {
        root: PathBuf,
        database: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "kittycord-sql-{name}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&root);
            let directory = root.join("store").join("1");
            std::fs::create_dir_all(&directory).unwrap();
            Self {
                database: directory.join("cache.sqlite"),
                root,
            }
        }

        fn populate(&self, statements: &[&str]) {
            let db = Db::open(&self.database, false, None).unwrap();
            for statement in statements {
                db.exec(statement).unwrap();
            }
        }

        fn query(&self, sql: &str, args: &[Value]) -> Result<Value, String> {
            let args = parse_args(&Value::Array(args.to_vec()).to_string()).unwrap();
            query_in(&self.root, sql, &args, &Limits::default())
        }

        fn query_with(&self, sql: &str, limits: &Limits) -> Result<Value, String> {
            query_in(&self.root, sql, &[], limits)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn fixture(name: &str) -> Fixture {
        let fixture = Fixture::new(name);
        fixture.populate(&[
            "CREATE TABLE meta (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL) WITHOUT ROWID",
            "INSERT INTO meta (k, v) VALUES ('me', '{\"id\":\"1\"}')",
            "CREATE TABLE types (name TEXT, value)",
            "INSERT INTO types (name, value) VALUES ('count', 42)",
            "INSERT INTO types (name, value) VALUES ('name', 'text')",
            "INSERT INTO types (name, value) VALUES ('nothing', NULL)",
            "INSERT INTO types (name, value) VALUES ('pi', 3.5)",
            "CREATE TABLE blobs (k TEXT PRIMARY KEY NOT NULL, v BLOB NOT NULL) WITHOUT ROWID",
            "INSERT INTO blobs (k, v) VALUES ('b', X'00FF10')",
            "INSERT INTO blobs (k, v) VALUES ('e', X'')",
        ]);
        fixture
    }

    #[test]
    fn a_plain_select_returns_columns_and_typed_cells() {
        let fixture = fixture("select");
        let result = fixture
            .query("SELECT name, value FROM types ORDER BY name", &[])
            .unwrap();
        assert_eq!(
            result,
            json!({
                "columns": ["name", "value"],
                "rows": [
                    ["count", 42],
                    ["name", "text"],
                    ["nothing", null],
                    ["pi", 3.5],
                ],
            })
        );
        let text = fixture
            .query("SELECT CAST(v AS TEXT) AS v FROM meta WHERE k = 'me';", &[])
            .unwrap();
        assert_eq!(text["rows"], json!([["{\"id\":\"1\"}"]]));
    }

    #[test]
    fn arguments_bind_without_being_interpolated() {
        let fixture = fixture("bind");
        let found = fixture.query("SELECT v FROM meta WHERE k = ?", &[json!("me")]).unwrap();
        assert_eq!(found["rows"], json!([["{\"id\":\"1\"}"]]));
        let injected = fixture
            .query("SELECT v FROM meta WHERE k = ?", &[json!("' OR 1=1 --")])
            .unwrap();
        assert_eq!(injected["rows"], json!([]));
        let number = fixture.query("SELECT ? + 1 AS n", &[json!(41)]).unwrap();
        assert_eq!(number["rows"], json!([[42]]));
        let null = fixture.query("SELECT ? IS NULL AS n", &[Value::Null]).unwrap();
        assert_eq!(null["rows"], json!([[1]]));
        let wrong = fixture.query("SELECT ? AS n", &[]).unwrap_err();
        assert!(wrong.contains("expected 1 arguments, got 0"), "{wrong}");
    }

    #[test]
    fn writes_pragmas_attaches_and_extra_statements_are_rejected() {
        let fixture = fixture("reject");
        for sql in [
            "INSERT INTO meta (k, v) VALUES ('x', 'y')",
            "UPDATE meta SET v = 'y' WHERE k = 'me'",
            "DELETE FROM meta",
            "DROP TABLE meta",
            "CREATE TABLE extra (a)",
            "PRAGMA table_info(meta)",
            "ATTACH DATABASE ':memory:' AS other",
            "WITH x AS (SELECT 1) INSERT INTO meta (k, v) VALUES ('x', 'y')",
            "SELECT 1; SELECT 2",
            "SELECT 1; DELETE FROM meta",
            "  -- comment\n  DELETE FROM meta",
            "/* c */ PRAGMA table_info(meta)",
            "SELECT load_extension('anything')",
        ] {
            let error = fixture.query(sql, &[]).unwrap_err();
            assert!(
                error.contains("only")
                    || error.contains("authorized")
                    || error.contains("one statement")
                    || error.contains("not allowed"),
                "{sql}: {error}"
            );
        }
        let count = fixture.query("SELECT COUNT(*) AS n FROM meta", &[]).unwrap();
        assert_eq!(count["rows"], json!([[1]]));
    }

    #[test]
    fn rows_stop_at_the_cap() {
        let fixture = fixture("cap");
        let result = fixture
            .query(
                "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 10050) SELECT x FROM n",
                &[],
            )
            .unwrap();
        let rows = result["rows"].as_array().unwrap();
        assert_eq!(rows.len(), ROW_LIMIT);
        assert_eq!(rows.first(), Some(&json!([1])));
        assert_eq!(rows.last(), Some(&json!([ROW_LIMIT])));
    }

    #[test]
    fn a_long_query_stops_at_the_time_limit() {
        let fixture = fixture("timeout");
        let limits = Limits {
            row_limit: ROW_LIMIT,
            time_limit: Duration::from_millis(50),
            busy_timeout: Duration::from_millis(50),
        };
        let started = Instant::now();
        let error = fixture
            .query_with(
                "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 1000000000) SELECT max(x) FROM n",
                &limits,
            )
            .unwrap_err();
        assert!(error.contains("took too long"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_missing_database_returns_an_error() {
        let root = std::env::temp_dir().join(format!("kittycord-sql-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let limits = Limits::default();
        let error = query_in(&root, "SELECT 1", &[], &limits).unwrap_err();
        assert!(error.contains("no cache database under"), "{error}");
        std::fs::create_dir_all(root.join("store")).unwrap();
        let error = query_in(&root, "SELECT 1", &[], &limits).unwrap_err();
        assert!(error.contains("no cache database under"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn blobs_come_back_as_base64() {
        let fixture = fixture("blob");
        let result = fixture.query("SELECT k, v FROM blobs ORDER BY k", &[]).unwrap();
        assert_eq!(
            result["rows"],
            json!([
                ["b", { "base64": "AP8Q" }],
                ["e", { "base64": "" }],
            ])
        );
    }

    #[test]
    fn the_main_account_wins_over_the_newest_cache() {
        let fixture = Fixture::new("accounts");
        let root = fixture.root.clone();
        let cache = |id: &str, age: u64| {
            let dir = root.join("store").join(id);
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("cache.sqlite");
            std::fs::File::create(&file).unwrap();
            let modified = std::time::SystemTime::now() - Duration::from_secs(age);
            std::fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(modified)
                .unwrap();
            file
        };
        let front = cache("1", 60);
        let newest = cache("2", 0);
        assert_eq!(database_in(&root).unwrap(), newest);
        let prefs = |main: &str| {
            std::fs::write(
                root.join("device_prefs.json"),
                format!(r#"{{"desktop.main_account":"{main}","other":1}}"#),
            )
            .unwrap();
        };
        prefs("1");
        assert_eq!(database_in(&root).unwrap(), front);
        for unusable in ["3", "../2", ""] {
            prefs(unusable);
            assert_eq!(database_in(&root).unwrap(), newest);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_database_returns_an_error() {
        let fixture = fixture("locked");
        let lock = Db::open(&fixture.database, false, None).unwrap();
        lock.exec("PRAGMA locking_mode = EXCLUSIVE").unwrap();
        lock.exec("BEGIN EXCLUSIVE").unwrap();
        let limits = Limits {
            row_limit: ROW_LIMIT,
            time_limit: TIME_LIMIT,
            busy_timeout: Duration::from_millis(50),
        };
        let error = fixture.query_with("SELECT k FROM meta", &limits).unwrap_err();
        assert!(
            error.to_lowercase().contains("locked") || error.to_lowercase().contains("busy"),
            "{error}"
        );
        lock.exec("ROLLBACK").unwrap();
    }
}
