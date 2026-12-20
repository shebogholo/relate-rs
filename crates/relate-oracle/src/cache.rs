use std::collections::HashMap;
use std::sync::Arc;

use crate::proto::describe::ColumnInfo;
use crate::statement::ParsedStatement;
use crate::types::Column;

#[derive(Debug, Clone)]
pub(crate) struct CachedStatement {
    pub cursor_id: u32,
    pub parsed: Arc<ParsedStatement>,
    pub columns: Option<Arc<[ColumnInfo]>>,
    pub public_columns: Option<Arc<[Column]>>,
    pub is_defined: bool,
    last_used: u64,
}

impl CachedStatement {
    pub fn new(parsed: Arc<ParsedStatement>) -> Self {
        Self {
            cursor_id: 0,
            parsed,
            columns: None,
            public_columns: None,
            is_defined: false,
            last_used: 0,
        }
    }

    pub fn set_columns(&mut self, columns: Arc<[ColumnInfo]>) {
        self.public_columns = Some(columns.iter().map(ColumnInfo::to_column).collect());
        self.columns = Some(columns);
    }

    pub fn forget_cursor(&mut self) -> Option<u32> {
        let cursor_id = std::mem::take(&mut self.cursor_id);
        self.columns = None;
        self.public_columns = None;
        self.is_defined = false;
        (cursor_id != 0).then_some(cursor_id)
    }
}

#[derive(Debug, Default)]
pub(crate) struct StatementCache {
    capacity: usize,
    entries: HashMap<String, CachedStatement>,
    tick: u64,
}

impl StatementCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: HashMap::new(),
            tick: 0,
        }
    }

    pub fn take(&mut self, sql: &str) -> Option<CachedStatement> {
        self.entries.remove(sql)
    }

    pub fn put(&mut self, sql: String, mut statement: CachedStatement) -> Vec<u32> {
        if self.capacity == 0 || statement.cursor_id == 0 {
            return statement.forget_cursor().into_iter().collect();
        }
        self.tick += 1;
        statement.last_used = self.tick;
        let mut evicted = Vec::new();
        while self.entries.len() >= self.capacity {
            match self.oldest_key() {
                Some(key) => {
                    if let Some(mut old) = self.entries.remove(&key) {
                        evicted.extend(old.forget_cursor());
                    }
                }
                None => break,
            }
        }
        if let Some(mut replaced) = self.entries.insert(sql, statement) {
            evicted.extend(replaced.forget_cursor());
        }
        evicted
    }

    pub fn drain_cursors(&mut self) -> Vec<u32> {
        self.entries
            .drain()
            .filter_map(|(_, mut entry)| entry.forget_cursor())
            .collect()
    }

    pub fn owns_cursor(&self, cursor_id: u32) -> bool {
        cursor_id != 0
            && self
                .entries
                .values()
                .any(|entry| entry.cursor_id == cursor_id)
    }

    fn oldest_key(&self) -> Option<String> {
        self.entries
            .iter()
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(key, _)| key.clone())
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::statement::parse;

    fn statement(cursor_id: u32) -> CachedStatement {
        let mut entry = CachedStatement::new(Arc::new(parse("select 1 from dual")));
        entry.cursor_id = cursor_id;
        entry
    }

    #[test]
    fn should_evictLeastRecentlyUsed_when_full() {
        let mut cache = StatementCache::new(2);
        cache.put("a".into(), statement(1));
        cache.put("b".into(), statement(2));
        let reused = cache.take("a").unwrap();
        cache.put("a".into(), reused);

        let evicted = cache.put("c".into(), statement(3));

        assert_eq!(evicted, vec![2]);
        assert_eq!(cache.len(), 2);
        assert!(cache.take("b").is_none());
    }

    #[test]
    fn should_returnCursorToClose_when_cacheDisabled() {
        let mut cache = StatementCache::new(0);

        let evicted = cache.put("a".into(), statement(9));

        assert_eq!(evicted, vec![9]);
    }
}
