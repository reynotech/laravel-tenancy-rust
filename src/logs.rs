//! A log file per tenant (`LogChannelBootstrapper`).
//!
//! The framework tags every line with the context, and the tenant id is in it already. This layer
//! goes one step further: it writes the lines logged while a tenant scope is active to
//! `<dir>/<id>/<YYYY-MM-DD>.log` as one JSON object per line, so a tenant's activity can be read,
//! shipped or deleted on its own. The application's own channels still receive every line.

use crate::tenancy::Tenancy;
use laravel::time::Timestamp;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

/// How many tenants' files stay open at once. Past it, the open files are closed and reopened on
/// the next line.
const OPEN_FILES: usize = 64;

/// Writes each line logged inside a tenant scope to that tenant's file.
pub struct TenantLogLayer {
    dir: PathBuf,
    open: Mutex<HashMap<String, (String, File)>>,
}

impl TenantLogLayer {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            open: Mutex::new(HashMap::new()),
        }
    }

    /// Append one line to the tenant's file for `day`. Logging never fails the work it is part of:
    /// an error here is dropped.
    fn write(&self, tenant: &str, day: &str, line: &str) {
        let Ok(mut open) = self.open.lock() else {
            return;
        };
        if open.len() >= OPEN_FILES && !open.contains_key(tenant) {
            open.clear();
        }
        let stale = open.get(tenant).is_none_or(|(opened, _)| opened != day);
        if stale {
            let folder = self.dir.join(tenant);
            if std::fs::create_dir_all(&folder).is_err() {
                return;
            }
            let Ok(file) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(folder.join(format!("{day}.log")))
            else {
                return;
            };
            open.insert(tenant.to_owned(), (day.to_owned(), file));
        }
        if let Some((_, file)) = open.get_mut(tenant) {
            let _ = writeln!(file, "{line}");
        }
    }
}

/// An id that is safe as a folder name. Ids come from the tenants table, but the layer writes to
/// the file system, so it checks anyway.
fn safe_folder(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

impl<S: Subscriber> Layer<S> for TenantLogLayer {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        // Events come from everywhere, including threads of the database driver that have no
        // application context, and reading the context there panics. A log layer must not.
        if laravel::context::Context::current().is_none() {
            return;
        }
        let Some(tenant) = Tenancy::tenant_id().filter(|id| safe_folder(id)) else {
            return;
        };
        let now = Timestamp::now().to_string();
        let mut fields = Collect::default();
        event.record(&mut fields);
        let metadata = event.metadata();
        let line = json!({
            "time": now,
            "level": metadata.level().as_str().to_lowercase(),
            "target": metadata.target(),
            "message": fields.message,
            "fields": Value::Object(fields.rest),
            "tenant": tenant,
        });
        // `2026-12-02T10:11:12Z` -> `2026-12-02`
        let day = now.split('T').next().unwrap_or(&now);
        self.write(&tenant, day, &line.to_string());
    }
}

/// The fields of an event: the message apart, the rest as JSON.
#[derive(Default)]
struct Collect {
    message: String,
    rest: Map<String, Value>,
}

impl Visit for Collect {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        } else {
            self.rest
                .insert(field.name().to_owned(), Value::String(format!("{value:?}")));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_owned();
        } else {
            self.rest
                .insert(field.name().to_owned(), Value::String(value.to_owned()));
        }
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.rest.insert(field.name().to_owned(), json!(value));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.rest.insert(field.name().to_owned(), json!(value));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.rest.insert(field.name().to_owned(), json!(value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_day_opens_a_new_file_and_the_old_one_keeps_its_lines() {
        let dir = std::env::temp_dir().join(format!("tenancy-logs-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let layer = TenantLogLayer::new(&dir);

        layer.write("acme", "2026-12-01", "monday");
        layer.write("acme", "2026-12-01", "monday again");
        layer.write("acme", "2026-12-02", "tuesday");

        let read = |day: &str| {
            std::fs::read_to_string(dir.join("acme").join(format!("{day}.log"))).unwrap()
        };
        assert_eq!(read("2026-12-01"), "monday\nmonday again\n");
        assert_eq!(read("2026-12-02"), "tuesday\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
