use std::{path::Path, time::Duration};

use colossus_ports::StoreError;
use rusqlite::{OpenFlags, Params, Transaction, TransactionBehavior};

pub(crate) struct Row<'a, 'stmt>(&'a rusqlite::Row<'stmt>);

impl<'a> Row<'a, '_> {
    pub(crate) fn sequence(&self, column: usize) -> Result<u64, StoreError> {
        let value: i64 = self.0.get(column).map_err(invalid_column)?;
        u64::try_from(value).map_err(invalid_column)
    }

    pub(crate) fn bytes(&self, column: usize) -> Result<&'a [u8], StoreError> {
        self.0
            .get_ref(column)
            .map_err(invalid_column)?
            .as_blob()
            .map_err(invalid_column)
    }

    pub(crate) fn text(&self, column: usize) -> Result<&'a str, StoreError> {
        self.0
            .get_ref(column)
            .map_err(invalid_column)?
            .as_str()
            .map_err(invalid_column)
    }
}

fn invalid_column(_: impl std::fmt::Debug) -> StoreError {
    StoreError::Verification("invalid SQLite journal column encoding".into())
}

fn sqlite_error(error: rusqlite::Error) -> StoreError {
    match error.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase) => {
            StoreError::Verification("invalid SQLite journal database".into())
        }
        code => StoreError::Adapter(format!("SQLite journal operation failed ({code:?})")),
    }
}

pub(crate) struct Connection(rusqlite::Connection);

impl Connection {
    /// The caller already securely created and retained the database file.
    pub(crate) fn open(path: &Path) -> Result<Self, StoreError> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let db = rusqlite::Connection::open_with_flags(path, flags).map_err(sqlite_error)?;
        db.busy_timeout(Duration::from_secs(5))
            .map_err(sqlite_error)?;
        db.set_prepared_statement_cache_capacity(64);
        let connection = Self(db);
        connection.execute("PRAGMA trusted_schema = OFF", [])?;
        Ok(connection)
    }

    pub(crate) fn execute(&self, sql: &str, params: impl Params) -> Result<(), StoreError> {
        self.0
            .prepare_cached(sql)
            .map_err(sqlite_error)?
            .execute(params)
            .map_err(sqlite_error)?;
        Ok(())
    }

    pub(crate) fn visit(
        &self,
        sql: &str,
        params: impl Params,
        mut visit: impl FnMut(Row<'_, '_>) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let mut statement = self.0.prepare_cached(sql).map_err(sqlite_error)?;
        let mut rows = statement.query(params).map_err(sqlite_error)?;
        while let Some(row) = rows.next().map_err(sqlite_error)? {
            visit(Row(row))?;
        }
        Ok(())
    }

    pub(crate) fn one<T>(
        &self,
        sql: &str,
        params: impl Params,
        decode: impl FnOnce(Row<'_, '_>) -> Result<T, StoreError>,
    ) -> Result<Option<T>, StoreError> {
        let mut statement = self.0.prepare_cached(sql).map_err(sqlite_error)?;
        let mut rows = statement.query(params).map_err(sqlite_error)?;
        let Some(row) = rows.next().map_err(sqlite_error)? else {
            return Ok(None);
        };
        let value = decode(Row(row))?;
        if rows.next().map_err(sqlite_error)?.is_some() {
            return Err(StoreError::Verification(
                "SQLite journal query returned duplicate rows".into(),
            ));
        }
        Ok(Some(value))
    }

    /// A failed commit or rollback can leave durable effects unconfirmed.
    pub(crate) fn write<T>(
        &self,
        operation: impl FnOnce() -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let transaction = Transaction::new_unchecked(&self.0, TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        match operation() {
            Ok(value) => {
                transaction.commit().map_err(|_| {
                    StoreError::OutcomeUnknown(
                        "SQLite journal commit could not be confirmed".into(),
                    )
                })?;
                Ok(value)
            }
            Err(error) => {
                if !transaction.is_autocommit() {
                    transaction.rollback().map_err(|_| {
                        StoreError::OutcomeUnknown(
                            "SQLite journal rollback could not be confirmed".into(),
                        )
                    })?;
                }
                Err(error)
            }
        }
    }
}
