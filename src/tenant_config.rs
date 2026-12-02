//! Per-tenant configuration (`TenantConfig` in PHP).
//!
//! PHP maps tenant attributes onto `config()` keys while tenancy is initialised. Laravel Rust's
//! configuration is typed and fixed once the application has booted, so there is nothing to
//! overwrite. Instead, a tenant stores **overrides** for a section, and [`Tenancy::config`] returns
//! that section as the application configured it with the tenant's values laid over it. The overrides
//! are kept encrypted in the tenant's `data`, because a per-tenant value is usually a secret (an API
//! key).

use crate::Error;
use crate::tenancy::Tenancy;
use crate::tenants::{CONFIG_PREFIX, Tenants, assert_safe};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// A name for a set of overrides: letters, digits and `_`.
fn check_name(name: &str) -> laravel::Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if ok {
        Ok(())
    } else {
        Err(Error::InvalidConfigName(name.chars().take(64).collect()).into())
    }
}

fn key_of(name: &str) -> String {
    format!("{CONFIG_PREFIX}{name}")
}

impl Tenants {
    /// Store overrides for a configuration section under `name`, replacing earlier ones. `overrides`
    /// is a JSON object with the fields of the section that differ for this tenant, nested objects
    /// included. Read them back with [`Tenancy::config`]. They are stored encrypted.
    pub async fn set_config(
        id: &str,
        name: &str,
        overrides: impl Serialize,
    ) -> laravel::Result<()> {
        assert_safe(id)?;
        check_name(name)?;
        let value = serde_json::to_value(overrides)
            .map_err(|error| laravel::Error::msg(error.to_string()))?;
        if !value.is_object() {
            return Err(Error::InvalidConfigOverrides(name.to_owned()).into());
        }
        let encrypted = laravel::crypt::encrypt_string(&value.to_string())?;
        Self::edit_data(id, |data| {
            data.insert(key_of(name), Value::String(encrypted));
        })
        .await
    }

    /// Remove a tenant's overrides for `name`: the section is the application's again.
    pub async fn forget_config(id: &str, name: &str) -> laravel::Result<()> {
        assert_safe(id)?;
        check_name(name)?;
        Self::edit_data(id, |data| {
            data.remove(&key_of(name));
        })
        .await
    }
}

impl Tenancy {
    /// The configuration section `S`, with the overrides the current tenant stored under `name`
    /// ([`Tenants::set_config`]) laid over it. Outside a tenant scope, or for a tenant with no
    /// overrides, it is the section as the application configured it.
    ///
    /// `S` is one of the application's own sections: a type that is `Serialize` and `Deserialize`,
    /// which is how the overrides are laid over it. An override naming a field the section does not
    /// have, or with the wrong type, is an error, never silently ignored. It reads the tenant row
    /// each time, so keep the result if you need it often.
    pub async fn config<S>(name: &str) -> laravel::Result<S>
    where
        S: Clone + Serialize + DeserializeOwned + Send + Sync + 'static,
    {
        check_name(name)?;
        let central: S = laravel::config::config().section::<S>().clone();
        // Boxed: in a debug build the database futures are large, and scopes nest.
        let Some(tenant) = Box::pin(Self::tenant()).await? else {
            return Ok(central);
        };
        let Some(Value::String(encrypted)) = tenant
            .data
            .as_ref()
            .and_then(|data| data.0.get(key_of(name).as_str()))
        else {
            return Ok(central);
        };
        let overrides: Value = serde_json::from_str(&laravel::crypt::decrypt_string(encrypted)?)
            .map_err(|error| laravel::Error::msg(error.to_string()))?;
        let mut merged = serde_json::to_value(&central)
            .map_err(|error| laravel::Error::msg(error.to_string()))?;
        lay_over(&mut merged, &overrides, name, "")?;
        serde_json::from_value(merged)
            .map_err(|error| Error::InvalidConfigOverrides(format!("{name}: {error}")).into())
    }
}

/// Lay `overrides` over `base`, field by field, going into nested objects. A field `base` lacks is
/// an error, so a typo does not pass for a setting.
fn lay_over(base: &mut Value, overrides: &Value, name: &str, path: &str) -> laravel::Result<()> {
    let (Some(base_map), Some(override_map)) = (base.as_object_mut(), overrides.as_object()) else {
        *base = overrides.clone();
        return Ok(());
    };
    merge_objects(base_map, override_map, name, path)
}

fn merge_objects(
    base: &mut Map<String, Value>,
    overrides: &Map<String, Value>,
    name: &str,
    path: &str,
) -> laravel::Result<()> {
    for (key, value) in overrides {
        let here = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        match base.get_mut(key) {
            None => {
                return Err(
                    Error::InvalidConfigOverrides(format!("{name}: no field `{here}`")).into(),
                );
            }
            Some(existing) => lay_over(existing, value, name, &here)?,
        }
    }
    Ok(())
}
