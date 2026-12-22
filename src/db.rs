use crate::error::{AppError, Result};
use redb::{Database, ReadTransaction, ReadableDatabase, ReadableTable, TableDefinition, WriteTransaction};
use serde::{de::DeserializeOwned, Serialize};
use std::path::Path;

/// JSON records, grouped by collection name and numbered within it.
const RECORDS: TableDefinition<(&str, u64), &[u8]> = TableDefinition::new("records");
const COUNTERS: TableDefinition<&str, u64> = TableDefinition::new("counters");

/// One embedded database file. Writers run one at a time, and each `write`
/// is saved completely or not at all.
pub struct Db(Database);

pub struct Reader(pub ReadTransaction);
pub struct Writer(pub WriteTransaction);

impl Db {
    pub fn open(path: &Path) -> std::result::Result<Self, String> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|e| format!("cannot create {}: {e}", folder.display()))?;
        }
        let db = Database::create(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        let db = Self(db);
        db.write(|w| {
            w.0.open_table(RECORDS)?;
            w.0.open_table(COUNTERS)?;
            Ok(())
        })
        .map_err(|e| e.message)?;
        Ok(db)
    }

    pub fn read<T>(&self, f: impl FnOnce(&Reader) -> Result<T>) -> Result<T> {
        f(&Reader(self.0.begin_read()?))
    }

    /// Commits when `f` succeeds and discards every change when it fails.
    pub fn write<T>(&self, f: impl FnOnce(&Writer) -> Result<T>) -> Result<T> {
        let writer = Writer(self.0.begin_write()?);
        let value = f(&writer)?;
        writer.0.commit()?;
        Ok(value)
    }
}

fn get_from<T: DeserializeOwned>(
    table: &impl ReadableTable<(&'static str, u64), &'static [u8]>, name: &'static str, id: u64,
) -> Result<Option<T>> {
    match table.get((name, id))? {
        Some(bytes) => Ok(Some(serde_json::from_slice(bytes.value())?)),
        None => Ok(None),
    }
}

fn list_from<T: DeserializeOwned>(
    table: &impl ReadableTable<(&'static str, u64), &'static [u8]>, name: &'static str,
) -> Result<Vec<T>> {
    table
        .range((name, 0)..=(name, u64::MAX))?
        .map(|row| Ok(serde_json::from_slice(row?.1.value())?))
        .collect()
}

impl Reader {
    pub fn get<T: DeserializeOwned>(&self, name: &'static str, id: u64) -> Result<Option<T>> {
        get_from(&self.0.open_table(RECORDS)?, name, id)
    }
    pub fn list<T: DeserializeOwned>(&self, name: &'static str) -> Result<Vec<T>> {
        list_from(&self.0.open_table(RECORDS)?, name)
    }
}

impl Writer {
    pub fn get<T: DeserializeOwned>(&self, name: &'static str, id: u64) -> Result<Option<T>> {
        get_from(&self.0.open_table(RECORDS)?, name, id)
    }
    pub fn list<T: DeserializeOwned>(&self, name: &'static str) -> Result<Vec<T>> {
        list_from(&self.0.open_table(RECORDS)?, name)
    }
    pub fn put<T: Serialize>(&self, name: &'static str, id: u64, value: &T) -> Result<()> {
        let bytes = serde_json::to_vec(value)?;
        self.0.open_table(RECORDS)?.insert((name, id), bytes.as_slice())?;
        Ok(())
    }
    pub fn delete(&self, name: &'static str, id: u64) -> Result<bool> {
        let mut table = self.0.open_table(RECORDS)?;
        let existed = table.remove((name, id))?.is_some();
        Ok(existed)
    }
    /// Ids start at 1 and are never reused, even after a delete.
    pub fn next_id(&self, name: &'static str) -> Result<u64> {
        let mut table = self.0.open_table(COUNTERS)?;
        let id = table.get(name)?.map_or(0, |v| v.value()) + 1;
        table.insert(name, id)?;
        Ok(id)
    }
}

pub fn require<T>(value: Option<T>, what: &str) -> Result<T> {
    value.ok_or_else(|| AppError::not_found(what))
}
