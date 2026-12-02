//! `CreateStorageSymlinks` / `RemoveStorageSymlinks`: a link per tenant from a public directory to
//! the folder of the tenant's files that may be served, so a web server can send them without the
//! application (`tenants:link`). Only the folder named by `tenant_link_subdir` is exposed.

use crate::config::TenancyConfig;
use crate::tenants::assert_safe;
use crate::{Error, TenantDisk};
use laravel::config::filesystems::{DiskConfig, Filesystems};
use std::path::{Path, PathBuf};

/// Storage links of the tenants.
pub struct StorageLinks;

impl StorageLinks {
    /// Where a tenant's link goes and what it points at, without touching the disk.
    pub fn paths(id: &str) -> laravel::Result<(PathBuf, PathBuf)> {
        assert_safe(id)?;
        let app_config = laravel::config::config();
        let config = app_config.section::<TenancyConfig>();
        let dir = config
            .tenant_link_dir
            .clone()
            .ok_or_else(|| Error::StorageLink("`tenant_link_dir` is not set".to_owned()))?;
        let disk = config
            .storage_disk
            .as_deref()
            .ok_or_else(|| Error::StorageLink("`storage_disk` is not set".to_owned()))?;
        let root = match app_config.section::<Filesystems>().disks.get(disk) {
            Some(DiskConfig::Local(local)) => local.root.clone(),
            Some(_) => {
                return Err(
                    Error::StorageLink(format!("disk `{disk}` is not a local disk")).into(),
                );
            }
            None => return Err(Error::StorageLink(format!("no disk `{disk}`")).into()),
        };
        let subdir = &config.tenant_link_subdir;
        if subdir.is_empty()
            || !subdir
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(Error::StorageLink(format!(
                "`tenant_link_subdir` must be a plain folder name, not `{subdir}`"
            ))
            .into());
        }
        let absolute = |path: PathBuf| {
            if path.is_absolute() {
                path
            } else {
                app_config.app.base_path.join(path)
            }
        };
        let target = absolute(root).join(TenantDisk::root_of(id)).join(subdir);
        Ok((absolute(dir).join(id), target))
    }

    /// Make the tenant's link, and the folder it points at if it is missing. Running it again
    /// is harmless. A real file or folder where the link should go is an error, never replaced.
    pub fn link(id: &str) -> laravel::Result<PathBuf> {
        let (link, target) = Self::paths(id)?;
        std::fs::create_dir_all(&target).map_err(io)?;
        if let Some(parent) = link.parent() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        match std::fs::symlink_metadata(&link) {
            Ok(meta) if meta.file_type().is_symlink() => {
                if std::fs::read_link(&link).map_err(io)? == target {
                    return Ok(link);
                }
                std::fs::remove_file(&link).map_err(io)?;
            }
            Ok(_) => {
                return Err(Error::StorageLink(format!(
                    "{} exists and is not a link",
                    link.display()
                ))
                .into());
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io(error)),
        }
        symlink(&target, &link).map_err(io)?;
        Ok(link)
    }

    /// Remove the tenant's link. It never touches the files behind it, nor anything that is not a
    /// link. Returns whether there was one.
    pub fn unlink(id: &str) -> laravel::Result<bool> {
        let (link, _) = Self::paths(id)?;
        match std::fs::symlink_metadata(&link) {
            Ok(meta) if meta.file_type().is_symlink() => {
                std::fs::remove_file(&link).map_err(io)?;
                Ok(true)
            }
            Ok(_) => Err(Error::StorageLink(format!(
                "{} is not a link, so it was left alone",
                link.display()
            ))
            .into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(io(error)),
        }
    }

    /// Whether links are configured at all.
    pub(crate) fn enabled() -> bool {
        laravel::config::config()
            .section::<TenancyConfig>()
            .tenant_link_dir
            .is_some()
    }
}

fn io(error: std::io::Error) -> laravel::Error {
    Error::StorageLink(error.to_string()).into()
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(target, link)
}
