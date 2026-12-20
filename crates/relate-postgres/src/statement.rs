use std::collections::HashMap;
use std::sync::Arc;

use crate::row::Column;
use crate::types::{Format, Type};

#[derive(Debug)]
pub struct Statement {
    name: String,
    parameters: Vec<Type>,
    columns: Arc<[Column]>,
    result_formats: Vec<Format>,
}

impl Statement {
    pub(crate) fn new(name: String, parameters: Vec<Type>, columns: Vec<Column>) -> Self {
        let result_formats = columns.iter().map(Column::format).collect();
        Self {
            name,
            parameters,
            columns: columns.into(),
            result_formats,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn parameters(&self) -> &[Type] {
        &self.parameters
    }

    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    pub(crate) fn shared_columns(&self) -> Arc<[Column]> {
        self.columns.clone()
    }

    pub(crate) fn result_formats(&self) -> &[Format] {
        &self.result_formats
    }
}

#[derive(Debug)]
struct Entry {
    statement: Arc<Statement>,
    last_used: u64,
}

#[derive(Debug)]
pub(crate) struct StatementCache {
    capacity: usize,
    entries: HashMap<String, Entry>,
    clock: u64,
    evicted: Vec<String>,
}

impl StatementCache {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: HashMap::with_capacity(capacity),
            clock: 0,
            evicted: Vec::new(),
        }
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.capacity > 0
    }

    pub(crate) fn get(&mut self, sql: &str) -> Option<Arc<Statement>> {
        self.clock += 1;
        let clock = self.clock;
        self.entries.get_mut(sql).map(|entry| {
            entry.last_used = clock;
            entry.statement.clone()
        })
    }

    pub(crate) fn insert(&mut self, sql: String, statement: Arc<Statement>) {
        if !self.is_enabled() {
            return;
        }
        if self.entries.len() >= self.capacity && !self.entries.contains_key(&sql) {
            self.evict_least_recent();
        }
        self.clock += 1;
        let previous = self.entries.insert(
            sql,
            Entry {
                statement,
                last_used: self.clock,
            },
        );
        if let Some(previous) = previous {
            self.evicted.push(previous.statement.name.clone());
        }
    }

    pub(crate) fn remove(&mut self, sql: &str) {
        if let Some(entry) = self.entries.remove(sql) {
            self.evicted.push(entry.statement.name.clone());
        }
    }

    pub(crate) fn close_later(&mut self, name: String) {
        self.evicted.push(name);
    }

    pub(crate) fn clear_forgotten(&mut self) {
        self.entries.clear();
        self.evicted.clear();
    }

    pub(crate) fn take_evicted(&mut self) -> Vec<String> {
        std::mem::take(&mut self.evicted)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    fn evict_least_recent(&mut self) {
        let oldest = self
            .entries
            .iter()
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(sql, _)| sql.clone());
        if let Some(sql) = oldest {
            self.remove(&sql);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn statement(name: &str) -> Arc<Statement> {
        Arc::new(Statement::new(name.to_owned(), Vec::new(), Vec::new()))
    }

    #[test]
    fn should_evictLeastRecentlyUsed_when_full() {
        let mut cache = StatementCache::new(2);
        cache.insert("a".into(), statement("s1"));
        cache.insert("b".into(), statement("s2"));
        cache.get("a");

        cache.insert("c".into(), statement("s3"));

        assert!(cache.get("b").is_none());
        assert!(cache.get("a").is_some());
        assert_eq!(cache.take_evicted(), vec!["s2".to_owned()]);
        assert!(cache.take_evicted().is_empty());
    }

    #[test]
    fn should_storeNothing_when_capacityIsZero() {
        let mut cache = StatementCache::new(0);

        cache.insert("a".into(), statement("s1"));

        assert_eq!(cache.len(), 0);
    }
}
