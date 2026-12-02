//! A boot check for the framework's database-backed drivers.
//!
//! Inside `Tenancy::run`, the default database connection is the tenant's. A session, queue or
//! cache driver that has no connection of its own uses the default one, so it would write to the
//! tenant's database: a job dispatched in a tenant lands in `jobs` of the tenant's database (where
//! the table does not exist, or no worker looks), and a session row lands there too. This check
//! refuses to boot until each such driver is pinned to a connection.

use laravel::config::cache::{Cache, StoreConfig};
use laravel::config::queue::{ConnectionConfig, Queue};
use laravel::config::session::{Driver, Session};

/// What is wrong with the drivers' connections: one entry per driver, each saying how to fix it.
pub(crate) fn problems(session: &Session, queue: &Queue, cache: &Cache) -> Vec<String> {
    let mut problems = Vec::new();

    if session.driver == Driver::Database && session.connection.is_none() {
        problems.push(
            "the `database` session driver has no connection: set SESSION_CONNECTION (or `session.connection`) to a central connection"
                .to_owned(),
        );
    }

    match queue.connections.get(&queue.default) {
        Some(ConnectionConfig::Database(database)) if database.connection.is_none() => {
            problems.push(
                "the default queue connection is `database` and has no connection: set DB_QUEUE_CONNECTION to a central connection"
                    .to_owned(),
            );
        }
        _ => {}
    }
    let queued = !matches!(
        queue.connections.get(&queue.default),
        None | Some(ConnectionConfig::Sync) | Some(ConnectionConfig::Discard)
    );
    if queued && queue.batches.connection.is_none() {
        problems.push(
            "job batches have no connection: set `queue.batches.connection` to a central connection"
                .to_owned(),
        );
    }

    let mut seen = Vec::new();
    if let Some(name) = unpinned_cache_store(cache, &cache.default, &mut seen) {
        problems.push(format!(
            "the default cache store (`{name}`) is a database store with no connection: set DB_CACHE_CONNECTION to a central connection, or use the `tenant` cache driver over another store"
        ));
    }

    problems
}

/// The name of the first database store without a connection that the store `name` reaches,
/// following failover stores.
fn unpinned_cache_store(cache: &Cache, name: &str, seen: &mut Vec<String>) -> Option<String> {
    if seen.iter().any(|seen| seen == name) {
        return None;
    }
    seen.push(name.to_owned());
    match cache.stores.get(name)? {
        StoreConfig::Database(store) if store.connection.is_none() => Some(name.to_owned()),
        StoreConfig::Failover(failover) => failover
            .stores
            .iter()
            .find_map(|inner| unpinned_cache_store(cache, inner, seen)),
        _ => None,
    }
}

/// The error `boot` returns for `problems`, or `None` when there is nothing to fix.
pub(crate) fn error(problems: &[String]) -> Option<laravel::Error> {
    if problems.is_empty() {
        return None;
    }
    let list: String = problems
        .iter()
        .map(|problem| format!("\n  - {problem}"))
        .collect();
    Some(laravel::Error::msg(format!(
        "tenancy: database-backed drivers would follow the tenant's connection, and write to the tenant's database:{list}\n(set `check_driver_connections = false` or TENANCY_CHECK_DRIVER_CONNECTIONS=false to skip this check)"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use laravel::config::cache::DatabaseStore;
    use laravel::config::queue::DatabaseQueue;

    fn safe() -> (Session, Queue, Cache) {
        let queue = Queue {
            default: "sync".into(),
            ..Queue::default()
        };
        let cache = Cache {
            default: "memory".into(),
            ..Cache::default()
        };
        (Session::default(), queue, cache)
    }

    fn check(parts: &(Session, Queue, Cache)) -> Vec<String> {
        problems(&parts.0, &parts.1, &parts.2)
    }

    #[test]
    fn a_safe_setup_has_no_problems() {
        assert!(check(&safe()).is_empty());
    }

    #[test]
    fn a_database_session_driver_must_name_a_connection() {
        let mut parts = safe();
        parts.0.driver = Driver::Database;
        let found = check(&parts);
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("SESSION_CONNECTION"), "{found:?}");

        parts.0.connection = Some("central".into());
        assert!(check(&parts).is_empty());
    }

    #[test]
    fn other_session_drivers_need_nothing() {
        for driver in [Driver::File, Driver::Cookie, Driver::Memory] {
            let mut parts = safe();
            parts.0.driver = driver;
            assert!(check(&parts).is_empty());
        }
    }

    #[test]
    fn a_database_queue_must_name_a_connection_and_so_must_its_batches() {
        let mut parts = safe();
        parts.1.default = "database".into();
        let found = check(&parts);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.iter().any(|p| p.contains("DB_QUEUE_CONNECTION")));
        assert!(found.iter().any(|p| p.contains("batches")));

        parts
            .1
            .add_connection("database", DatabaseQueue::new().connection("central"));
        let found = check(&parts);
        assert_eq!(found.len(), 1, "only the batches are left: {found:?}");
        assert!(found[0].contains("batches"));

        parts.1.batches.connection = Some("central".into());
        assert!(check(&parts).is_empty());
    }

    #[test]
    fn a_sync_or_discard_queue_needs_nothing() {
        for name in ["sync", "discard"] {
            let mut parts = safe();
            parts.1.default = name.into();
            assert!(check(&parts).is_empty(), "{name}");
        }
    }

    #[test]
    fn a_database_cache_store_must_name_a_connection() {
        let mut parts = safe();
        parts.2.default = "database".into();
        let found = check(&parts);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("DB_CACHE_CONNECTION"));

        parts
            .2
            .add_store("database", DatabaseStore::new().connection("central"));
        assert!(check(&parts).is_empty());
    }

    #[test]
    fn a_failover_store_is_checked_through_its_members() {
        let mut parts = safe();
        // The default `failover` store tries `database` (unpinned) and then `memory`.
        parts.2.default = "failover".into();
        let found = check(&parts);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains("`database`"),
            "names the store at fault: {found:?}"
        );
    }

    #[test]
    fn the_error_lists_every_problem_and_the_way_out() {
        let mut parts = safe();
        parts.0.driver = Driver::Database;
        parts.2.default = "database".into();
        let message = error(&check(&parts)).unwrap().to_string();
        assert!(message.contains("SESSION_CONNECTION"));
        assert!(message.contains("DB_CACHE_CONNECTION"));
        assert!(message.contains("TENANCY_CHECK_DRIVER_CONNECTIONS"));
        assert!(error(&[]).is_none());
    }
}
