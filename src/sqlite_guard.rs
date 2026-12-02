//! `DisallowSqliteAttach`: refuse `ATTACH DATABASE` on a tenant's SQLite connection.
//!
//! PHP does it with SQLite's authorizer. sqlx has no authorizer API, but the framework calls
//! `before_executing` with the SQL of every query it runs, and a query can be vetoed there. Native
//! sqlx queries (a pool taken out of the framework) do not pass through it.

use crate::config::TenancyConfig;
use laravel::db::{Driver, QueryInfo};

/// Register the check on the database manager. Called by the provider at boot.
pub(crate) fn register() {
    laravel::db::manager().before_executing(|info: &QueryInfo| {
        if info.driver != Driver::Sqlite {
            return Ok(());
        }
        let app_config = laravel::config::config();
        let config = app_config.section::<TenancyConfig>();
        if config.disallow_sqlite_attach
            && config.is_tenant_connection(&info.connection)
            && contains_attach(&info.sql)
        {
            return Err(crate::Error::SqliteAttachRefused.into());
        }
        Ok(())
    });
}

/// Whether any statement in `sql` is an `ATTACH`.
///
/// A statement starts at the beginning of the text or after a `;` that is not inside a string,
/// quoted name or comment. Leading whitespace and comments do not hide the keyword. When in doubt
/// the answer is `true`: an unterminated quote counts as still being a statement start.
pub(crate) fn contains_attach(sql: &str) -> bool {
    let bytes = sql.as_bytes();
    let mut i = 0;
    let mut at_start = true;
    while i < bytes.len() {
        let byte = bytes[i];
        match byte {
            b' ' | b'\t' | b'\n' | b'\r' | 0x0c => i += 1,
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i < bytes.len() && !(bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b';' => {
                at_start = true;
                i += 1;
            }
            quote @ (b'\'' | b'"' | b'`') => {
                at_start = false;
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == quote {
                        if bytes.get(i + 1) == Some(&quote) {
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b'[' => {
                at_start = false;
                while i < bytes.len() && bytes[i] != b']' {
                    i += 1;
                }
                i += 1;
            }
            _ => {
                if at_start {
                    let word: String = sql[i..]
                        .chars()
                        .take_while(|c| c.is_ascii_alphabetic())
                        .collect();
                    if word.eq_ignore_ascii_case("attach") {
                        return true;
                    }
                    at_start = false;
                }
                i += 1;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::contains_attach;

    #[test]
    fn plain_and_disguised_attach_statements_are_found() {
        for sql in [
            "ATTACH DATABASE 'other.sqlite' AS other",
            "attach 'x' as y",
            "  \n\tAttach database 'x' as y",
            "/* hi */ ATTACH 'x' AS y",
            "-- comment\nATTACH 'x' AS y",
            "SELECT 1; ATTACH 'x' AS y",
            "SELECT ';'; ATTACH 'x' AS y",
            "SELECT 1;/* ; */ATTACH 'x' AS y",
            "SELECT '/*'; ATTACH 'x' AS y; SELECT '*/'",
            "SELECT \"a;b\"; ATTACH 'x' AS y",
            "SELECT 'it''s'; ATTACH 'x' AS y",
            "SELECT 1;;ATTACH 'x' AS y",
        ] {
            assert!(contains_attach(sql), "missed: {sql}");
        }
    }

    #[test]
    fn ordinary_queries_are_left_alone() {
        for sql in [
            "SELECT * FROM notes",
            "INSERT INTO notes (body) VALUES ('ATTACH DATABASE x')",
            "SELECT 'a; ATTACH x'",
            "UPDATE attachments SET name = 'x'",
            "SELECT attach FROM t",
            "CREATE TABLE attach_log (id integer)",
            "SELECT 1 -- ATTACH x",
            "SELECT 1 /* ; ATTACH x */",
            "",
        ] {
            assert!(!contains_attach(sql), "false positive: {sql}");
        }
    }
}
