//! Mail through the tenant's own SMTP server (`MailConfigBootstrapper` in PHP).
//!
//! Laravel Rust reads its mailers when the application boots and has no SMTP transport, so this
//! package brings both pieces: a transport named `tenant`, which sends an email through the SMTP
//! settings stored for the current tenant, and the settings themselves (`Tenants::set_mail`,
//! encrypted). Register it as a mailer, and put it first in a failover so tenants without settings,
//! and the central application, fall through to your normal mailer:
//!
//! ```ignore
//! mail.add_mailer("tenant", MailerConfig::custom("tenant"));
//! mail.add_mailer("smtp", MailerConfig::failover(["tenant", "resend"]));
//! mail.default = "smtp".into();
//! ```
//!
//! The host is chosen by the tenant, so it is checked like any address a tenant supplies: the name is
//! resolved, a private or local address is refused, only the usual submission ports are allowed, and
//! the connection goes to the address that was checked, not to the name again.

use crate::Error;
use crate::config::TenancyConfig;
use crate::storage_disks::is_internal;
use crate::tenancy::Tenancy;
use crate::tenants::{MAIL_KEY, Tenants, assert_safe};
use laravel::mail::{Email, SentMessage, Transport};
use lettre::address::Envelope;
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::time::Duration;

/// How the connection to the server is secured.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailEncryption {
    /// Connect in the clear, then upgrade with `STARTTLS` (usually port 587). Certificate required.
    StartTls,
    /// TLS from the first byte (usually port 465).
    Tls,
    /// No encryption. Only with `mail_allow_private_hosts`: it sends the password in the clear.
    None,
}

/// A tenant's SMTP server.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailSettings {
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    pub encryption: MailEncryption,
}

impl std::fmt::Debug for MailSettings {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MailSettings")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("encryption", &self.encryption)
            .finish()
    }
}

/// Ports that carry mail submission. Anything else is a way to reach some other service.
const SUBMISSION_PORTS: [u16; 4] = [25, 465, 587, 2525];

impl MailSettings {
    /// What is wrong with the settings that can be seen without the network.
    fn problem(&self, allow_private: bool) -> Option<String> {
        let host_ok = !self.host.is_empty()
            && self.host.len() <= 253
            && !self.host.starts_with(['.', '-'])
            && self
                .host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
        if !host_ok {
            return Some("the host must be a name or an IPv4 address".to_owned());
        }
        if !allow_private && !SUBMISSION_PORTS.contains(&self.port) {
            return Some(format!(
                "port {} is not a mail submission port (25, 465, 587, 2525)",
                self.port
            ));
        }
        if !allow_private && self.encryption == MailEncryption::None {
            return Some("the connection must be encrypted".to_owned());
        }
        let clean = |value: &str| {
            !value.is_empty() && value.len() <= 255 && !value.contains(['\r', '\n', '\0'])
        };
        match (&self.username, &self.password) {
            (None, None) => {}
            (Some(user), Some(password)) if clean(user) && clean(password) => {}
            _ => {
                return Some(
                    "give a username and a password together, without line breaks".to_owned(),
                );
            }
        }
        None
    }

    /// The address to connect to: the host resolved once, and checked. Connecting to this address
    /// and not to the name again leaves no window for the name to be pointed somewhere else.
    async fn resolve(&self, allow_private: bool) -> laravel::Result<IpAddr> {
        let invalid = |reason: &str| -> laravel::Error {
            Error::InvalidMailSettings(reason.to_owned()).into()
        };
        let addresses: Vec<IpAddr> = match self.host.parse::<IpAddr>() {
            Ok(ip) => vec![ip],
            Err(_) => tokio::net::lookup_host((self.host.as_str(), self.port))
                .await
                .map_err(|_| invalid("the host could not be resolved"))?
                .map(|address| address.ip())
                .collect(),
        };
        let chosen = if allow_private {
            addresses.first().copied()
        } else if addresses.iter().any(is_internal) {
            return Err(invalid("the host points at a private or local address"));
        } else {
            addresses.first().copied()
        };
        chosen.ok_or_else(|| invalid("the host has no address"))
    }
}

impl Tenants {
    /// Store the SMTP server a tenant's mail goes through, encrypted, replacing earlier settings.
    /// The settings are checked now (and again each time mail is sent): see the module docs.
    pub async fn set_mail(id: &str, settings: &MailSettings) -> laravel::Result<()> {
        assert_safe(id)?;
        let allow_private = laravel::config::config()
            .section::<TenancyConfig>()
            .mail_allow_private_hosts;
        if let Some(problem) = settings.problem(allow_private) {
            return Err(Error::InvalidMailSettings(problem).into());
        }
        settings.resolve(allow_private).await?;
        let encrypted = laravel::crypt::encrypt_string(
            &serde_json::to_string(settings)
                .map_err(|error| laravel::Error::msg(error.to_string()))?,
        )?;
        Self::edit_data(id, |data| {
            data.insert(MAIL_KEY.to_owned(), serde_json::Value::String(encrypted));
        })
        .await
    }

    /// Remove a tenant's SMTP settings: its mail falls through to the next mailer.
    pub async fn forget_mail(id: &str) -> laravel::Result<()> {
        assert_safe(id)?;
        Self::edit_data(id, |data| {
            data.remove(MAIL_KEY);
        })
        .await
    }

    /// A tenant's SMTP settings, if it has any.
    pub async fn mail(id: &str) -> laravel::Result<Option<MailSettings>> {
        let Some(tenant) = Self::find(id).await? else {
            return Ok(None);
        };
        let Some(serde_json::Value::String(encrypted)) =
            tenant.data.as_ref().and_then(|data| data.0.get(MAIL_KEY))
        else {
            return Ok(None);
        };
        let json = laravel::crypt::decrypt_string(encrypted)?;
        serde_json::from_str(&json)
            .map(Some)
            .map_err(|error| laravel::Error::msg(error.to_string()))
    }
}

/// The `tenant` mail transport: sends through the SMTP server of the tenant the work runs for, and
/// fails when there is none, so a failover mailer can take over.
pub(crate) struct TenantSmtp;

impl Transport for TenantSmtp {
    async fn send(&self, email: &Email) -> laravel::Result<SentMessage> {
        let id = Tenancy::tenant_id().ok_or(Error::MailNotConfigured)?;
        let settings = Tenants::mail(&id).await?.ok_or(Error::MailNotConfigured)?;
        let allow_private = laravel::config::config()
            .section::<TenancyConfig>()
            .mail_allow_private_hosts;
        if let Some(problem) = settings.problem(allow_private) {
            return Err(Error::InvalidMailSettings(problem).into());
        }
        let address = settings.resolve(allow_private).await?;

        let failed = |what: &str, error: &dyn std::fmt::Display| -> laravel::Error {
            // The messages of the SMTP library carry no credentials.
            laravel::Error::msg(format!("tenant mail: {what}: {error}"))
        };
        let tls =
            || TlsParameters::new(settings.host.clone()).map_err(|error| failed("tls", &error));
        let mut builder =
            AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(address.to_string())
                .port(settings.port)
                .timeout(Some(Duration::from_secs(20)));
        builder = match settings.encryption {
            MailEncryption::StartTls => builder.tls(Tls::Required(tls()?)),
            MailEncryption::Tls => builder.tls(Tls::Wrapper(tls()?)),
            MailEncryption::None => builder.tls(Tls::None),
        };
        if let (Some(user), Some(password)) = (&settings.username, &settings.password) {
            builder = builder.credentials(Credentials::new(user.clone(), password.clone()));
        }

        let parse = |address: &str| {
            address
                .parse::<lettre::Address>()
                .map_err(|error| failed("address", &error))
        };
        let from = parse(email.from().email())?;
        let mut recipients = Vec::new();
        for address in email.to().iter().chain(email.cc()).chain(email.bcc()) {
            recipients.push(parse(address.email())?);
        }
        let envelope =
            Envelope::new(Some(from), recipients).map_err(|error| failed("envelope", &error))?;
        let raw = email.to_mime().await?;

        builder
            .build()
            .send_raw(&envelope, &raw)
            .await
            .map_err(|error| failed("could not send", &error))?;
        Ok(SentMessage::new(email.id()))
    }
}
