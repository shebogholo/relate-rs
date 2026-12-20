use crate::proto::execute::StatementKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedStatement {
    pub kind: StatementKind,
    pub bind_names: Vec<String>,
    pub is_returning: bool,
    pub return_bind_start: Option<usize>,
    pub keyword: String,
}

pub fn parse(sql: &str) -> ParsedStatement {
    let mut scanner = Scanner {
        chars: sql.chars().collect(),
        position: 0,
    };
    scanner.run()
}

struct Scanner {
    chars: Vec<char>,
    position: usize,
}

impl Scanner {
    fn current(&self) -> Option<char> {
        self.chars.get(self.position).copied()
    }

    fn peek(&self, offset: usize) -> Option<char> {
        self.chars.get(self.position + offset).copied()
    }

    fn run(&mut self) -> ParsedStatement {
        let mut statement = ParsedStatement {
            kind: StatementKind::Other,
            bind_names: Vec::new(),
            is_returning: false,
            return_bind_start: None,
            keyword: String::new(),
        };
        let mut saw_returning = false;
        let mut previous_was_string = false;
        while let Some(ch) = self.current() {
            if ch.is_alphabetic() {
                let word = self.word();
                previous_was_string = self.observe_word(&word, &mut statement, &mut saw_returning);
                continue;
            }
            match ch {
                '\'' => {
                    self.skip_string('\'');
                    previous_was_string = true;
                    continue;
                }
                '"' => self.skip_string('"'),
                '-' if self.peek(1) == Some('-') => self.skip_line_comment(),
                '/' if self.peek(1) == Some('*') => self.skip_block_comment(),
                ':' if !previous_was_string => self.bind(&mut statement),
                _ => self.position += 1,
            }
            previous_was_string = false;
        }
        statement
    }

    fn observe_word(
        &mut self,
        word: &str,
        statement: &mut ParsedStatement,
        saw_returning: &mut bool,
    ) -> bool {
        let upper = word.to_ascii_uppercase();
        if statement.keyword.is_empty() {
            statement.kind = kind_of(&upper);
            statement.keyword = upper;
            return false;
        }
        if (upper == "Q" || upper == "NQ") && self.current() == Some('\'') {
            self.skip_quoted_literal();
            return true;
        }
        if statement.kind == StatementKind::Dml {
            if upper == "RETURNING" || upper == "RETURN" {
                *saw_returning = true;
            } else if *saw_returning && upper == "INTO" {
                statement.is_returning = true;
                statement
                    .return_bind_start
                    .get_or_insert(statement.bind_names.len());
            }
        }
        false
    }

    fn word(&mut self) -> String {
        let start = self.position;
        while self
            .current()
            .is_some_and(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '$' | '#'))
        {
            self.position += 1;
        }
        self.chars
            .get(start..self.position)
            .unwrap_or_default()
            .iter()
            .collect()
    }

    fn skip_string(&mut self, quote: char) {
        self.position += 1;
        while let Some(ch) = self.current() {
            self.position += 1;
            if ch == quote {
                if self.current() == Some(quote) {
                    self.position += 1;
                    continue;
                }
                return;
            }
        }
    }

    fn skip_quoted_literal(&mut self) {
        self.position += 1;
        let Some(open) = self.current() else { return };
        let close = match open {
            '[' => ']',
            '{' => '}',
            '<' => '>',
            '(' => ')',
            other => other,
        };
        self.position += 1;
        while let Some(ch) = self.current() {
            self.position += 1;
            if ch == close && self.current() == Some('\'') {
                self.position += 1;
                return;
            }
        }
    }

    fn skip_line_comment(&mut self) {
        while let Some(ch) = self.current() {
            self.position += 1;
            if ch == '\n' {
                return;
            }
        }
    }

    fn skip_block_comment(&mut self) {
        self.position += 2;
        while let Some(ch) = self.current() {
            self.position += 1;
            if ch == '*' && self.current() == Some('/') {
                self.position += 1;
                return;
            }
        }
    }

    fn bind(&mut self, statement: &mut ParsedStatement) {
        self.position += 1;
        while self.current().is_some_and(char::is_whitespace) {
            self.position += 1;
        }
        let name = match self.current() {
            Some('"') => self.quoted_bind_name(),
            Some(ch) if ch.is_ascii_digit() => self.digits(),
            Some(ch) if ch.is_alphabetic() => Some(self.word().to_ascii_uppercase()),
            _ => None,
        };
        if statement.kind == StatementKind::Ddl {
            return;
        }
        if let Some(name) = name {
            let is_duplicate = statement.bind_names.contains(&name);
            if !(statement.kind == StatementKind::Plsql && is_duplicate) {
                statement.bind_names.push(name);
            }
        }
    }

    fn quoted_bind_name(&mut self) -> Option<String> {
        let start = self.position + 1;
        self.skip_string('"');
        let end = self.position.saturating_sub(1);
        self.chars
            .get(start..end)
            .map(|chars| chars.iter().collect())
    }

    fn digits(&mut self) -> Option<String> {
        let start = self.position;
        while self.current().is_some_and(|ch| ch.is_ascii_digit()) {
            self.position += 1;
        }
        self.chars
            .get(start..self.position)
            .map(|chars| chars.iter().collect())
    }
}

fn kind_of(keyword: &str) -> StatementKind {
    match keyword {
        "SELECT" | "WITH" => StatementKind::Query,
        "DECLARE" | "BEGIN" | "CALL" => StatementKind::Plsql,
        "INSERT" | "UPDATE" | "DELETE" | "MERGE" => StatementKind::Dml,
        "CREATE" | "ALTER" | "DROP" | "GRANT" | "REVOKE" | "ANALYZE" | "AUDIT" | "COMMENT"
        | "TRUNCATE" => StatementKind::Ddl,
        _ => StatementKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_findBinds_when_ignoringLiteralsAndComments() {
        let sql = "select ':no', \"a:b\" -- :comment\n /* :block */ from t where a = :1 and b = :Name and c = :\"Quoted\"";

        let parsed = parse(sql);

        assert_eq!(parsed.kind, StatementKind::Query);
        assert_eq!(parsed.bind_names, ["1", "NAME", "Quoted"]);
    }

    #[test]
    fn should_keepDuplicateBinds_when_statementIsSql() {
        let parsed = parse("update t set a = :x where b = :x");

        assert_eq!(parsed.bind_names, ["X", "X"]);
        assert_eq!(parsed.kind, StatementKind::Dml);
    }

    #[test]
    fn should_collapseDuplicateBinds_when_statementIsPlsql() {
        let parsed = parse("begin :x := :x + 1; end;");

        assert_eq!(parsed.bind_names, ["X"]);
        assert_eq!(parsed.kind, StatementKind::Plsql);
    }

    #[test]
    fn should_skipQQuotedLiteral_when_scanning() {
        let parsed = parse("select q'[it's :not a bind]' from dual where x = :real");

        assert_eq!(parsed.bind_names, ["REAL"]);
    }

    #[test]
    fn should_detectReturningInto_when_dmlReturnsValues() {
        assert!(parse("insert into t values (:1) returning id into :2").is_returning);
        assert!(
            parse("create or replace trigger t before insert on x for each row begin :new.id := :old.id; end;")
                .bind_names
                .is_empty()
        );
        assert_eq!(
            parse("update t set a = :a where b = :b returning c, d into :c, :d").return_bind_start,
            Some(2)
        );
        assert!(!parse("select returning into from t").is_returning);
    }

    #[test]
    fn should_classifyDdl_when_firstKeywordIsCreate() {
        assert_eq!(
            parse("  CREATE TABLE t (a number)").kind,
            StatementKind::Ddl
        );
        assert_eq!(
            parse("with x as (select 1 from dual) select * from x").kind,
            StatementKind::Query
        );
    }

    proptest::proptest! {
        #[test]
        fn should_neverPanic_when_scanningArbitraryText(sql: String) {
            let _ = parse(&sql);
        }
    }
}
