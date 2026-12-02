//! Fail closed when work loses its tenant connection in row-level-security mode.
//!
//! With a database per tenant, a job that forgot `tenant_scoped` runs against the central database,
//! where the tenant tables do not exist: it fails. With row-level security the tenant tables are in the
//! central database too, and the central connection owns them, so no policy applies to it: the same
//! job would read every tenant's rows without an error. This guard closes that gap. It refuses a query
//! that names a tenant table, on the central connection, while a tenant scope is active (the context
//! names a tenant, so the work is meant for it) and nobody asked for the central connection on
//! purpose with [`Tenancy::central`](crate::Tenancy::central).
//!
//! It reads the statement's text for table names, which is enough to catch the mistake it is for. It is
//! not a defence against SQL written to hide a table name.

use crate::config::CENTRAL_CONNECTION;
use crate::tenancy::Tenancy;
use laravel::db::QueryInfo;
use std::collections::HashSet;
use std::sync::{Arc, RwLock};

/// The tenant tables of this application, as the last `Rls::plan` found them.
#[derive(Clone, Default)]
pub(crate) struct RlsTables(Arc<RwLock<HashSet<String>>>);

impl RlsTables {
    pub(crate) fn replace(&self, names: impl IntoIterator<Item = String>) {
        let names = names.into_iter().map(|name| name.to_lowercase()).collect();
        *self
            .0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = names;
    }

    fn is_empty(&self) -> bool {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    /// The first tenant table `sql` names.
    fn mentioned_in(&self, sql: &str) -> Option<String> {
        let tables = self
            .0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        mentions_table(sql, &tables)
    }
}

/// Refresh the guard's list from the database. Called at boot and after `tenants:rls`. Errors are the
/// caller's to ignore: at the first boot the tables may not exist yet.
pub(crate) async fn refresh() -> laravel::Result<()> {
    let tables = laravel::resolve::<RlsTables>().await?;
    let plan = crate::rls::Rls::plan().await?;
    tables.replace(plan.into_iter().map(|table| table.name));
    Ok(())
}

/// Put the guard in place. Called by the provider at boot, in RLS mode only.
pub(crate) async fn boot() -> laravel::Result<()> {
    let wanted = {
        let app_config = laravel::config::config();
        let config = app_config.section::<crate::TenancyConfig>();
        config.rls.as_ref().is_some_and(|rls| rls.guard_central)
    };
    if !wanted {
        return Ok(());
    }
    let tables = laravel::resolve::<RlsTables>().await?;
    if let Err(error) = refresh().await {
        tracing::warn!(%error, "could not read the row-level security tables; the guard starts empty");
    }
    let tables: RlsTables = (*tables).clone();
    laravel::db::manager().before_executing(move |info: &QueryInfo| check(&tables, info));
    Ok(())
}

fn check(tables: &RlsTables, info: &QueryInfo) -> laravel::Result<()> {
    // The cheap tests first: this runs before every query.
    if info.connection != CENTRAL_CONNECTION || tables.is_empty() {
        return Ok(());
    }
    // Events also come from threads that have no application context.
    if laravel::context::Context::current().is_none() {
        return Ok(());
    }
    let Some(tenant) = Tenancy::tenant_id() else {
        return Ok(());
    };
    if Tenancy::in_central() {
        return Ok(());
    }
    match tables.mentioned_in(&info.sql) {
        Some(table) => Err(crate::Error::TenantScopeLostItsConnection { table, tenant }.into()),
        None => Ok(()),
    }
}

/// The first of `tables` that `sql` names, ignoring comments and string literals, matching names
/// whether they are quoted, schema-qualified or in another case.
pub(crate) fn mentions_table(sql: &str, tables: &HashSet<String>) -> Option<String> {
    let bytes = sql.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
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
            b'\'' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\'' {
                        if bytes.get(i + 1) == Some(&b'\'') {
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b'"' => {
                let start = i + 1;
                i += 1;
                let mut name = String::new();
                while i < bytes.len() {
                    if bytes[i] == b'"' {
                        if bytes.get(i + 1) == Some(&b'"') {
                            name.push('"');
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    i += 1;
                }
                let _ = start;
                name.push_str(&sql[start..i.min(sql.len())].replace("\"\"", "\""));
                let name = name.replace("\"\"", "\"").to_lowercase();
                if tables.contains(&name) {
                    return Some(name);
                }
                i += 1;
            }
            byte if byte.is_ascii_alphabetic() || byte == b'_' => {
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$')
                {
                    i += 1;
                }
                let word = sql[start..i].to_lowercase();
                if tables.contains(&word) {
                    return Some(word);
                }
            }
            _ => i += 1,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tables() -> HashSet<String> {
        ["projects", "tasks"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect()
    }

    #[test]
    fn a_table_is_found_however_it_is_written() {
        for sql in [
            "SELECT * FROM projects",
            "select * from PROJECTS",
            "SELECT * FROM public.projects",
            "SELECT * FROM \"projects\"",
            "SELECT * FROM public.\"Projects\"",
            "SELECT p.id FROM projects p JOIN tasks t ON t.project_id = p.id",
            "DELETE FROM projects WHERE id = 1",
            "INSERT INTO tasks (title) VALUES ($1)",
            "UPDATE projects SET name = $1",
            "WITH x AS (SELECT * FROM tasks) SELECT * FROM x",
            "SELECT 1 /* c */ FROM projects",
            "-- c\nSELECT * FROM projects",
            "SELECT * FROM (SELECT * FROM projects) q",
        ] {
            assert!(mentions_table(sql, &tables()).is_some(), "missed: {sql}");
        }
    }

    #[test]
    fn other_tables_strings_and_comments_are_left_alone() {
        for sql in [
            "SELECT * FROM tenants",
            "SELECT * FROM domains WHERE domain = 'projects'",
            "SELECT 'tasks'",
            "SELECT 1 -- projects",
            "SELECT 1 /* tasks */",
            "SELECT * FROM project_files",
            "SELECT * FROM my_projects",
            "SELECT * FROM \"projects_archive\"",
            "SELECT * FROM x WHERE a = 'it''s projects'",
            "",
        ] {
            assert_eq!(
                mentions_table(sql, &tables()),
                None,
                "false positive: {sql}"
            );
        }
    }
}
