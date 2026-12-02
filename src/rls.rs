//! Single-database tenancy with PostgreSQL row-level security (see [`RlsConfig`]).
//!
//! The database does the filtering, not the models: every tenant connection logs in as an
//! unprivileged role and starts with the tenant id in a session setting, and each tenant table has a
//! policy that only lets that tenant's rows through. A query with no tenant set fails instead of
//! returning rows, because `current_setting` without a default raises an error.
//!
//! [`Rls::sync`] (the command `tenants:rls`) creates the role and the policies. A table is a tenant
//! table when it has the tenant column, or when a foreign key leads from it to one that does
//! (`comments.task_id -> tasks.project_id -> projects.tenant_id`): the shortest such path wins, as in
//! the PHP `TableRLSManager`.

use crate::config::{CENTRAL_CONNECTION, RlsConfig, TenancyConfig};
use crate::tenancy::Tenancy;
use laravel::db::{self, sqlx::AssertSqlSafe};

/// Tables the role never gets: the package's own, and the framework's bookkeeping.
const NEVER_EXPOSED: [&str; 6] = [
    "tenants",
    "domains",
    "tenant_storage_disks",
    "tenant_impersonation_tokens",
    "tenant_resources",
    "migrations",
];

/// One table that the role may use, and how its rows are tied to a tenant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RlsTable {
    pub name: String,
    /// Steps to a table that has the tenant column: 0 for a table that has it.
    pub depth: usize,
    /// The foreign key that leads towards the tenant, for a table without the tenant column:
    /// `(column, parent table, parent column)`.
    pub via: Option<(String, String, String)>,
}

/// What [`Rls::sync`] did.
#[derive(Clone, Debug)]
pub struct RlsReport {
    pub role: String,
    pub tables: Vec<RlsTable>,
}

/// Row-level security administration.
pub struct Rls;

impl Rls {
    /// The tenant tables of the database, shallowest first, by name within a depth.
    pub async fn plan() -> laravel::Result<Vec<RlsTable>> {
        let config = settings()?;
        let tables = names(
            &format!(
                "SELECT table_name::text AS name FROM information_schema.tables WHERE table_schema = '{}' AND table_type = 'BASE TABLE'",
                config.schema
            ),
            "name",
        )
        .await?;
        let direct = names(
            &format!(
                "SELECT table_name::text AS name FROM information_schema.columns WHERE table_schema = '{}' AND column_name = '{}'",
                config.schema, config.tenant_column
            ),
            "name",
        )
        .await?;
        let keys = foreign_keys(&config).await?;
        Ok(shortest_paths(&config, &tables, &direct, &keys))
    }

    /// Create (or update) the role and the policies, so that the database matches the plan. It is
    /// safe to run again, and it is the way to cover a table that was added later.
    pub async fn sync() -> laravel::Result<RlsReport> {
        let report = Tenancy::central(Self::sync_in_central()).await?;
        // The guard against lost scopes learns of tables that were added.
        if let Ok(tables) = laravel::resolve::<crate::rls_guard::RlsTables>().await {
            tables.replace(report.tables.iter().map(|table| table.name.clone()));
        }
        Ok(report)
    }

    async fn sync_in_central() -> laravel::Result<RlsReport> {
        let config = settings()?;
        let tables = Self::plan().await?;
        let role = quote(&config.role);
        let connection = db::connection(CENTRAL_CONNECTION)?;

        let exists = connection
            .query(AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM pg_roles WHERE rolname = '{}'",
                config.role
            )))
            .scalar::<i64>()
            .await?
            .unwrap_or(0)
            > 0;
        let password = config.password.replace('\'', "''");
        let attributes = "LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS";
        let verb = if exists { "ALTER" } else { "CREATE" };
        let database = connection
            .query("SELECT current_database()")
            .scalar::<String>()
            .await?
            .unwrap_or_default();

        let schema = quote(&config.schema);
        let mut sql = vec![
            format!("{verb} ROLE {role} {attributes} PASSWORD '{password}'"),
            format!("GRANT CONNECT ON DATABASE {} TO {role}", quote(&database)),
            format!("GRANT USAGE ON SCHEMA {schema} TO {role}"),
            // Start from nothing, so a table that stopped qualifying loses its access.
            format!("REVOKE ALL ON ALL TABLES IN SCHEMA {schema} FROM {role}"),
            format!("REVOKE ALL ON ALL SEQUENCES IN SCHEMA {schema} FROM {role}"),
        ];
        for table in &tables {
            let name = format!("{schema}.{}", quote(&table.name));
            let policy = quote(&format!("tenancy_rls_{}", table.name));
            let predicate = predicate(&config, table);
            sql.push(format!(
                "GRANT SELECT, INSERT, UPDATE, DELETE ON {name} TO {role}"
            ));
            sql.push(format!("ALTER TABLE {name} ENABLE ROW LEVEL SECURITY"));
            sql.push(format!("DROP POLICY IF EXISTS {policy} ON {name}"));
            sql.push(format!(
                "CREATE POLICY {policy} ON {name} FOR ALL TO {role} USING ({predicate}) WITH CHECK ({predicate})"
            ));
            if table.via.is_none() {
                // A new row belongs to the tenant that inserts it, unless it says otherwise (and
                // then the policy refuses it).
                sql.push(format!(
                    "ALTER TABLE {name} ALTER COLUMN {} SET DEFAULT current_setting('{}')",
                    quote(&config.tenant_column),
                    config.setting
                ));
            }
            for sequence in sequences(&config, &table.name).await? {
                sql.push(format!(
                    "GRANT USAGE, SELECT ON SEQUENCE {sequence} TO {role}"
                ));
            }
        }
        // One simple query is one transaction: either everything changes or nothing does.
        connection
            .query(AssertSqlSafe(sql.join(";\n")))
            .unprepared()
            .await?;
        Ok(RlsReport {
            role: config.role,
            tables,
        })
    }

    /// Delete a tenant's rows from every tenant table, children first. It runs as the owner of
    /// the tables with the tenant spelled out, so it does not depend on the role existing yet.
    pub(crate) async fn delete_rows(tenant_id: &str) -> laravel::Result<()> {
        Tenancy::central(Self::delete_rows_in_central(tenant_id)).await
    }

    async fn delete_rows_in_central(tenant_id: &str) -> laravel::Result<()> {
        let config = settings()?;
        let mut tables = Self::plan().await?;
        tables.sort_by(|a, b| b.depth.cmp(&a.depth).then(a.name.cmp(&b.name)));
        for table in &tables {
            let sql = format!(
                "DELETE FROM {}.{} WHERE {}",
                quote(&config.schema),
                quote(&table.name),
                explicit_predicate(&config, &tables, table, tenant_id)
            );
            db::connection(CENTRAL_CONNECTION)?
                .query(AssertSqlSafe(sql))
                .statement()
                .await?;
        }
        Ok(())
    }

    /// The statement a tenant connection runs when it opens.
    pub(crate) fn initialize_sql(config: &RlsConfig, tenant_id: &str) -> String {
        format!(
            "SELECT set_config('{}', '{}', false)",
            config.setting,
            tenant_id.replace('\'', "''")
        )
    }
}

/// The RLS settings, or an error when the package is not in RLS mode.
fn settings() -> laravel::Result<RlsConfig> {
    laravel::config::config()
        .section::<TenancyConfig>()
        .rls
        .clone()
        .ok_or_else(|| crate::Error::InvalidRlsConfig("`rls` is not configured".to_owned()).into())
}

/// A name, quoted for use in SQL.
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The `USING` / `WITH CHECK` expression of a table's policy.
fn predicate(config: &RlsConfig, table: &RlsTable) -> String {
    match &table.via {
        None => format!(
            "{}::text = current_setting('{}')",
            quote(&config.tenant_column),
            config.setting
        ),
        // The parent has its own policy, which applies inside this subquery too.
        Some((column, parent, parent_column)) => format!(
            "{} IN (SELECT {} FROM {})",
            quote(column),
            quote(parent_column),
            quote(parent)
        ),
    }
}

/// The rows of one tenant, spelled out for a connection that RLS does not filter: the same path as
/// [`predicate`], with the tenant id in place of the session setting and every parent filtered too.
fn explicit_predicate(
    config: &RlsConfig,
    tables: &[RlsTable],
    table: &RlsTable,
    tenant_id: &str,
) -> String {
    match &table.via {
        None => format!(
            "{}::text = '{}'",
            quote(&config.tenant_column),
            tenant_id.replace('\'', "''")
        ),
        Some((column, parent, parent_column)) => {
            let filter = tables
                .iter()
                .find(|candidate| &candidate.name == parent)
                // A parent that is not in the plan cannot happen: the path came from the plan.
                .map_or_else(
                    || "FALSE".to_owned(),
                    |parent| explicit_predicate(config, tables, parent, tenant_id),
                );
            format!(
                "{} IN (SELECT {} FROM {} WHERE {filter})",
                quote(column),
                quote(parent_column),
                quote(parent)
            )
        }
    }
}

/// Which tables are tenant tables, and the shortest path of each to one with the tenant column.
fn shortest_paths(
    config: &RlsConfig,
    tables: &[String],
    direct: &[String],
    keys: &[ForeignKey],
) -> Vec<RlsTable> {
    let hidden = |name: &str| {
        NEVER_EXPOSED.contains(&name) || config.exclude.iter().any(|excluded| excluded == name)
    };
    let mut found: Vec<RlsTable> = tables
        .iter()
        .filter(|name| !hidden(name) && direct.contains(name))
        .map(|name| RlsTable {
            name: name.clone(),
            depth: 0,
            via: None,
        })
        .collect();
    // Grow outwards one step at a time: a table joins at the first depth where one of its
    // foreign keys reaches a table that is already in.
    loop {
        let depth = found.iter().map(|table| table.depth).max().unwrap_or(0) + 1;
        let mut next = Vec::new();
        for name in tables.iter().filter(|name| !hidden(name)) {
            if found.iter().any(|table| &table.name == name)
                || next.iter().any(|table: &RlsTable| &table.name == name)
            {
                continue;
            }
            let reaching = keys.iter().find(|key| {
                &key.child == name
                    && found
                        .iter()
                        .any(|table| table.name == key.parent && table.depth == depth - 1)
            });
            if let Some(key) = reaching {
                next.push(RlsTable {
                    name: name.clone(),
                    depth,
                    via: Some((
                        key.child_column.clone(),
                        key.parent.clone(),
                        key.parent_column.clone(),
                    )),
                });
            }
        }
        if next.is_empty() {
            break;
        }
        found.extend(next);
    }
    found.sort_by(|a, b| a.depth.cmp(&b.depth).then(a.name.cmp(&b.name)));
    found
}

#[derive(Clone, Debug)]
struct ForeignKey {
    child: String,
    child_column: String,
    parent: String,
    parent_column: String,
}

/// The single-column foreign keys between tables of the schema.
async fn foreign_keys(config: &RlsConfig) -> laravel::Result<Vec<ForeignKey>> {
    let sql = format!(
        "SELECT cl.relname::text AS child, a.attname::text AS child_column, pcl.relname::text AS parent, pa.attname::text AS parent_column \
         FROM pg_constraint c \
         JOIN pg_class cl ON cl.oid = c.conrelid \
         JOIN pg_namespace n ON n.oid = cl.relnamespace \
         JOIN pg_class pcl ON pcl.oid = c.confrelid \
         JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = c.conkey[1] \
         JOIN pg_attribute pa ON pa.attrelid = c.confrelid AND pa.attnum = c.confkey[1] \
         WHERE c.contype = 'f' AND array_length(c.conkey, 1) = 1 AND n.nspname = '{}' \
         ORDER BY cl.relname, a.attname",
        config.schema
    );
    let rows = db::connection(CENTRAL_CONNECTION)?
        .query(AssertSqlSafe(sql))
        .select()
        .await?;
    rows.iter()
        .map(|row| {
            Ok(ForeignKey {
                child: row.try_get("child")?,
                child_column: row.try_get("child_column")?,
                parent: row.try_get("parent")?,
                parent_column: row.try_get("parent_column")?,
            })
        })
        .collect()
}

/// The sequences that feed the columns of a table, qualified and quoted.
async fn sequences(config: &RlsConfig, table: &str) -> laravel::Result<Vec<String>> {
    let columns = names(
        &format!(
            "SELECT column_name::text AS name FROM information_schema.columns WHERE table_schema = '{}' AND table_name = '{}'",
            config.schema,
            table.replace('\'', "''")
        ),
        "name",
    )
    .await?;
    let mut found = Vec::new();
    for column in columns {
        let sql = format!(
            "SELECT pg_get_serial_sequence('{}.{}', '{}') AS name",
            quote(&config.schema).replace('\'', "''"),
            quote(table).replace('\'', "''"),
            column.replace('\'', "''")
        );
        let row = db::connection(CENTRAL_CONNECTION)?
            .query(AssertSqlSafe(sql))
            .scalar::<Option<String>>()
            .await?
            .flatten();
        if let Some(sequence) = row {
            found.push(sequence);
        }
    }
    Ok(found)
}

/// One text column of every row of a query.
async fn names(sql: &str, column: &str) -> laravel::Result<Vec<String>> {
    let rows = db::connection(CENTRAL_CONNECTION)?
        .query(AssertSqlSafe(sql.to_owned()))
        .select()
        .await?;
    rows.iter()
        .map(|row| row.try_get::<String>(column))
        .collect()
}

/// The boot check of RLS mode: a configuration that cannot work stops the application from starting.
pub(crate) fn check() -> laravel::Result<()> {
    let app_config = laravel::config::config();
    let config = app_config.section::<TenancyConfig>();
    let Some(rls) = &config.rls else {
        return Ok(());
    };
    let problem = rls.problem().or_else(|| {
        if config.schema_per_tenant {
            Some("it cannot be combined with `schema_per_tenant`".to_owned())
        } else if config.database_users {
            Some("it cannot be combined with `database_users`".to_owned())
        } else {
            None
        }
    });
    match problem {
        Some(problem) => Err(crate::Error::InvalidRlsConfig(problem).into()),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(child: &str, column: &str, parent: &str) -> ForeignKey {
        ForeignKey {
            child: child.into(),
            child_column: column.into(),
            parent: parent.into(),
            parent_column: "id".into(),
        }
    }

    fn strings(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn tables_join_at_the_shortest_path_to_the_tenant_column() {
        let config = RlsConfig::default();
        let tables = strings(&[
            "projects", "tasks", "comments", "plain", "tenants", "domains",
        ]);
        let direct = strings(&["projects", "domains"]);
        let keys = [
            key("tasks", "project_id", "projects"),
            key("comments", "task_id", "tasks"),
            key("domains", "tenant_id", "tenants"),
        ];

        let plan = shortest_paths(&config, &tables, &direct, &keys);

        let shape: Vec<(&str, usize)> = plan
            .iter()
            .map(|table| (table.name.as_str(), table.depth))
            .collect();
        assert_eq!(
            shape,
            [("projects", 0), ("tasks", 1), ("comments", 2)],
            "`plain` has no path, `tenants` and `domains` are never exposed"
        );
        assert_eq!(
            plan[2].via,
            Some(("task_id".into(), "tasks".into(), "id".into()))
        );
    }

    #[test]
    fn the_shorter_of_two_paths_wins() {
        let config = RlsConfig::default();
        let tables = strings(&["projects", "tasks", "comments"]);
        let direct = strings(&["projects", "comments"]);
        // `comments` has the column itself, so it stays depth 0 even though it also reaches
        // `tasks`.
        let keys = [
            key("tasks", "project_id", "projects"),
            key("comments", "task_id", "tasks"),
        ];
        let plan = shortest_paths(&config, &tables, &direct, &keys);
        assert_eq!(plan.iter().find(|t| t.name == "comments").unwrap().depth, 0);
        assert!(
            plan.iter()
                .find(|t| t.name == "comments")
                .unwrap()
                .via
                .is_none()
        );
    }

    #[test]
    fn a_cycle_with_no_way_out_is_left_out_and_does_not_loop() {
        let config = RlsConfig::default();
        let tables = strings(&["projects", "a", "b"]);
        let direct = strings(&["projects"]);
        let keys = [key("a", "b_id", "b"), key("b", "a_id", "a")];
        let plan = shortest_paths(&config, &tables, &direct, &keys);
        assert_eq!(plan.len(), 1);
    }

    #[test]
    fn excluded_tables_never_join() {
        let config = RlsConfig {
            exclude: strings(&["secrets"]),
            ..RlsConfig::default()
        };
        let tables = strings(&["projects", "secrets", "audit"]);
        let direct = strings(&["projects", "secrets"]);
        let keys = [key("audit", "secret_id", "secrets")];
        let plan = shortest_paths(&config, &tables, &direct, &keys);
        assert_eq!(
            plan.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            ["projects"],
            "`audit` only reaches the tenant through an excluded table"
        );
    }

    #[test]
    fn predicates_compare_the_column_or_follow_the_key() {
        let config = RlsConfig::default();
        let direct = RlsTable {
            name: "projects".into(),
            depth: 0,
            via: None,
        };
        assert_eq!(
            predicate(&config, &direct),
            "\"tenant_id\"::text = current_setting('tenancy.tenant_id')"
        );
        let child = RlsTable {
            name: "tasks".into(),
            depth: 1,
            via: Some(("project_id".into(), "projects".into(), "id".into())),
        };
        assert_eq!(
            predicate(&config, &child),
            "\"project_id\" IN (SELECT \"id\" FROM \"projects\")"
        );
    }

    #[test]
    fn the_explicit_predicate_filters_every_level() {
        let config = RlsConfig::default();
        let tables = vec![
            RlsTable {
                name: "projects".into(),
                depth: 0,
                via: None,
            },
            RlsTable {
                name: "tasks".into(),
                depth: 1,
                via: Some(("project_id".into(), "projects".into(), "id".into())),
            },
        ];
        assert_eq!(
            explicit_predicate(&config, &tables, &tables[1], "a'cme"),
            "\"project_id\" IN (SELECT \"id\" FROM \"projects\" WHERE \"tenant_id\"::text = 'a''cme')"
        );
    }

    #[test]
    fn the_initialize_statement_sets_the_tenant_and_escapes_quotes() {
        let config = RlsConfig::default();
        assert_eq!(
            Rls::initialize_sql(&config, "acme"),
            "SELECT set_config('tenancy.tenant_id', 'acme', false)"
        );
        assert!(Rls::initialize_sql(&config, "a'b").contains("'a''b'"));
    }

    #[test]
    fn the_configuration_is_checked() {
        let good = RlsConfig {
            url: "postgres://{user}:{password}@localhost/app".into(),
            password: "secret".into(),
            ..RlsConfig::default()
        };
        assert_eq!(good.problem(), None);
        let bad = |change: fn(&mut RlsConfig)| {
            let mut config = good.clone();
            change(&mut config);
            config.problem().expect("a problem")
        };
        assert!(bad(|c| c.url = "mysql://{user}:{password}@h/d".into()).contains("PostgreSQL"));
        assert!(bad(|c| c.url = "postgres://u:p@h/d".into()).contains("{user}"));
        assert!(bad(|c| c.password.clear()).contains("password"));
        assert!(bad(|c| c.role = "ro le; DROP".into()).contains("role"));
        assert!(bad(|c| c.setting = "nodots".into()).contains("setting"));
        assert!(bad(|c| c.setting = "a.b'c".into()).contains("setting"));
        assert!(bad(|c| c.schema = "x\"y".into()).contains("schema"));
        assert!(bad(|c| c.pool_size = 0).contains("pool_size"));
        assert!(bad(|c| c.exclude = strings(&["a b"])).contains("exclude"));
        assert_eq!(
            good.connection_url(),
            "postgres://tenancy_rls:secret@localhost/app"
        );
    }
}
