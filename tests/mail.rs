mod common;

use laravel::config::mail::MailerConfig;
use laravel::foundation::ApplicationBuilder;
use laravel::mail::{self, Message};
use laravel::testing::prelude::*;
use std::sync::{Arc, Mutex};
use tenancy::{Error, MailEncryption, MailSettings, Tenancy, TenancyConfig, Tenants};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

/// What a fake server was handed.
#[derive(Clone, Debug, Default)]
struct Received {
    /// The `AUTH PLAIN` line, as sent.
    auth: Option<String>,
    from: String,
    to: Vec<String>,
    data: String,
}

/// A minimal SMTP server on a free loopback port: it only answers, and keeps what it was sent. It
/// lives in the test process and ends with it.
struct FakeSmtp {
    port: u16,
    received: Arc<Mutex<Vec<Received>>>,
}

impl FakeSmtp {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let received = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&received);
        tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    return;
                };
                let kept = Arc::clone(&kept);
                tokio::spawn(async move {
                    let (read, mut write) = socket.into_split();
                    let mut lines = BufReader::new(read).lines();
                    let mut current = Received::default();
                    let _ = write.write_all(b"220 fake ESMTP\r\n").await;
                    while let Ok(Some(line)) = lines.next_line().await {
                        let upper = line.to_uppercase();
                        let reply: &[u8] = if upper.starts_with("EHLO") || upper.starts_with("HELO")
                        {
                            b"250-fake\r\n250 AUTH PLAIN\r\n"
                        } else if upper.starts_with("AUTH PLAIN") {
                            current.auth = Some(line.clone());
                            b"235 2.7.0 ok\r\n"
                        } else if upper.starts_with("MAIL FROM:") {
                            current.from = line["MAIL FROM:".len()..].trim().to_owned();
                            b"250 ok\r\n"
                        } else if upper.starts_with("RCPT TO:") {
                            current.to.push(line["RCPT TO:".len()..].trim().to_owned());
                            b"250 ok\r\n"
                        } else if upper == "DATA" {
                            let _ = write.write_all(b"354 go\r\n").await;
                            let mut data = String::new();
                            while let Ok(Some(body)) = lines.next_line().await {
                                if body == "." {
                                    break;
                                }
                                data.push_str(&body);
                                data.push('\n');
                            }
                            current.data = data;
                            kept.lock().unwrap().push(current.clone());
                            current = Received {
                                auth: current.auth.clone(),
                                ..Received::default()
                            };
                            b"250 queued\r\n"
                        } else if upper == "QUIT" {
                            let _ = write.write_all(b"221 bye\r\n").await;
                            return;
                        } else {
                            b"250 ok\r\n"
                        };
                        let _ = write.write_all(reply).await;
                    }
                });
            }
        });
        Self { port, received }
    }

    fn messages(&self) -> Vec<Received> {
        self.received.lock().unwrap().clone()
    }

    fn settings(&self, user: &str, password: &str) -> MailSettings {
        MailSettings {
            host: "127.0.0.1".into(),
            port: self.port,
            username: Some(user.into()),
            password: Some(password.into()),
            encryption: MailEncryption::None,
        }
    }
}

/// Standard base64, enough to say what `AUTH PLAIN` should carry.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = u32::from(chunk[0]) << 16
            | u32::from(*chunk.get(1).unwrap_or(&0)) << 8
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn plain_auth(user: &str, password: &str) -> String {
    format!(
        "AUTH PLAIN {}",
        base64(format!("\0{user}\0{password}").as_bytes())
    )
}

fn base(allow_private: bool) -> ApplicationBuilder {
    common::with_notes().with_config(move |config, _| {
        config
            .section_mut::<TenancyConfig>()
            .mail_allow_private_hosts = allow_private;
        config
            .mail
            .add_mailer("tenant", MailerConfig::custom("tenant"));
        // Tenants with settings use them; everyone else falls through to the log.
        config
            .mail
            .add_mailer("smtp", MailerConfig::failover(["tenant", "log"]));
        config.mail.default = "smtp".into();
    })
}

fn create() -> Application {
    base(true).create()
}

fn strict() -> Application {
    base(false).create()
}

async fn send_hello() -> laravel::Result<()> {
    mail::to("reader@example.test")
        .send(
            Message::new()
                .subject("Welcome")
                .text("Hello from the tenant"),
        )
        .await
        .map(|_| ())
}

#[laravel::test(app = create)]
async fn a_tenants_mail_goes_through_its_own_server_with_its_own_login(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let server = FakeSmtp::start().await;
    Tenants::set_mail("acme", &server.settings("acme-user", "acme-pass"))
        .await
        .unwrap();

    Tenancy::run(&acme, send_hello()).await.unwrap().unwrap();

    let received = server.messages();
    assert_eq!(received.len(), 1);
    assert_eq!(
        received[0].auth.as_deref(),
        Some(plain_auth("acme-user", "acme-pass").as_str())
    );
    assert!(
        received[0].to[0].contains("reader@example.test"),
        "{:?}",
        received[0]
    );
    assert!(
        received[0].data.contains("Subject: Welcome"),
        "{}",
        received[0].data
    );
    assert!(received[0].data.contains("Hello from the tenant"));
}

#[laravel::test(app = create)]
async fn each_tenant_uses_its_own_server(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    let (acme_server, beta_server) = (FakeSmtp::start().await, FakeSmtp::start().await);
    Tenants::set_mail("acme", &acme_server.settings("acme-user", "acme-pass"))
        .await
        .unwrap();
    Tenants::set_mail("beta", &beta_server.settings("beta-user", "beta-pass"))
        .await
        .unwrap();

    Tenancy::run(&acme, send_hello()).await.unwrap().unwrap();
    Tenancy::run(&beta, send_hello()).await.unwrap().unwrap();
    Tenancy::run(&beta, send_hello()).await.unwrap().unwrap();

    assert_eq!(acme_server.messages().len(), 1);
    assert_eq!(beta_server.messages().len(), 2);
    assert_eq!(
        beta_server.messages()[0].auth.as_deref(),
        Some(plain_auth("beta-user", "beta-pass").as_str())
    );
}

#[laravel::test(app = create)]
async fn without_settings_and_in_the_central_context_the_mail_falls_through(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let other = Tenants::create("other", &[]).await.unwrap();
    let server = FakeSmtp::start().await;
    Tenants::set_mail("other", &server.settings("u", "p"))
        .await
        .unwrap();

    // `log` takes it: nothing fails and nothing reaches a server.
    Tenancy::run(&acme, send_hello()).await.unwrap().unwrap();
    send_hello().await.unwrap();

    assert!(server.messages().is_empty());
    let _ = other;
}

#[laravel::test(app = create)]
async fn forgetting_the_settings_sends_the_tenant_back_to_the_next_mailer(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let server = FakeSmtp::start().await;
    Tenants::set_mail("acme", &server.settings("u", "p"))
        .await
        .unwrap();
    Tenancy::run(&acme, send_hello()).await.unwrap().unwrap();
    assert_eq!(server.messages().len(), 1);

    Tenants::forget_mail("acme").await.unwrap();
    Tenancy::run(&acme, send_hello()).await.unwrap().unwrap();

    assert_eq!(server.messages().len(), 1, "no second delivery");
    assert!(Tenants::mail("acme").await.unwrap().is_none());
}

#[laravel::test(app = create)]
async fn a_server_that_is_down_falls_through_instead_of_failing_the_send(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };
    Tenants::set_mail(
        "acme",
        &MailSettings {
            host: "127.0.0.1".into(),
            port: closed,
            username: None,
            password: None,
            encryption: MailEncryption::None,
        },
    )
    .await
    .unwrap();

    assert!(Tenancy::run(&acme, send_hello()).await.unwrap().is_ok());
}

#[laravel::test(app = create)]
async fn the_settings_are_stored_encrypted_and_read_back(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let server = FakeSmtp::start().await;
    let settings = server.settings("acme-user", "hunter2-secret");
    Tenants::set_mail("acme", &settings).await.unwrap();

    let stored = Tenants::find("acme")
        .await
        .unwrap()
        .unwrap()
        .data
        .unwrap()
        .0
        .to_string();
    assert!(stored.contains("tenancy_mail"));
    assert!(!stored.contains("hunter2-secret"), "{stored}");
    assert_eq!(Tenants::mail("acme").await.unwrap(), Some(settings.clone()));
    assert!(
        !format!("{settings:?}").contains("hunter2-secret"),
        "Debug hides the password"
    );
}

#[laravel::test(app = strict)]
async fn a_tenant_cannot_point_its_mail_at_the_machines_own_network(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    // Each refusal must come from the check it is meant to test, so the reason is compared too.
    let refused = |settings: MailSettings, reason: &'static str| async move {
        let error = Tenants::set_mail("acme", &settings).await.unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<Error>(),
                Some(Error::InvalidMailSettings(_))
            ),
            "{settings:?}: {error}"
        );
        assert!(
            error.to_string().contains(reason),
            "{settings:?}: expected `{reason}`, got `{error}`"
        );
    };
    let good = MailSettings {
        host: "93.184.216.34".into(), // a public address, so the host itself is fine
        port: 587,
        username: Some("u".into()),
        password: Some("p".into()),
        encryption: MailEncryption::StartTls,
    };

    // Private and local addresses, by number and by name.
    for host in [
        "127.0.0.1",
        "10.0.0.5",
        "192.168.1.10",
        "169.254.169.254",
        "0.0.0.0",
        "localhost",
    ] {
        refused(
            MailSettings {
                host: host.into(),
                ..good.clone()
            },
            "private or local address",
        )
        .await;
    }
    // Ports of other services, and no encryption.
    for port in [22, 3306, 5432, 6379, 80] {
        refused(
            MailSettings {
                port,
                ..good.clone()
            },
            "submission port",
        )
        .await;
    }
    refused(
        MailSettings {
            encryption: MailEncryption::None,
            ..good.clone()
        },
        "must be encrypted",
    )
    .await;
    // Hosts that are not names, and half a login.
    for host in ["", "a b", "x/y", "-x.test", "host\r\nRCPT TO:x", "a@b"] {
        refused(
            MailSettings {
                host: host.into(),
                ..good.clone()
            },
            "must be a name",
        )
        .await;
    }
    refused(
        MailSettings {
            password: None,
            ..good.clone()
        },
        "username and a password",
    )
    .await;
    refused(
        MailSettings {
            username: Some("u\r\nQUIT".into()),
            ..good.clone()
        },
        "username and a password",
    )
    .await;
    assert!(
        Tenants::mail("acme").await.unwrap().is_none(),
        "nothing was stored"
    );

    // A public address with proper settings is accepted.
    Tenants::set_mail("acme", &good).await.unwrap();
    assert!(Tenants::mail("acme").await.unwrap().is_some());
}

#[laravel::test(app = create)]
async fn the_generic_data_setters_cannot_touch_the_settings(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();

    let set = Tenants::set("acme", tenancy::MAIL_KEY, "x")
        .await
        .unwrap_err();
    assert!(matches!(
        set.downcast_ref::<Error>(),
        Some(Error::ReservedDataKey(_))
    ));
    let forget = Tenants::forget("acme", tenancy::MAIL_KEY)
        .await
        .unwrap_err();
    assert!(matches!(
        forget.downcast_ref::<Error>(),
        Some(Error::ReservedDataKey(_))
    ));
}

// ---- queued mail: the worker has no request, and the tenant has to come with the job

fn queued() -> Application {
    common::with_database_queue(true)
        .with_config(|config, _| {
            config
                .section_mut::<TenancyConfig>()
                .mail_allow_private_hosts = true;
            config
                .mail
                .add_mailer("tenant", MailerConfig::custom("tenant"));
            config
                .mail
                .add_mailer("smtp", MailerConfig::failover(["tenant", "log"]));
            config.mail.default = "smtp".into();
        })
        .create()
}

#[laravel::test(app = queued)]
async fn queued_mail_leaves_through_the_server_of_the_tenant_that_queued_it(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    let (acme_server, beta_server) = (FakeSmtp::start().await, FakeSmtp::start().await);
    Tenants::set_mail("acme", &acme_server.settings("acme-user", "acme-pass"))
        .await
        .unwrap();
    Tenants::set_mail("beta", &beta_server.settings("beta-user", "beta-pass"))
        .await
        .unwrap();

    for tenant in [&acme, &beta] {
        Tenancy::run(tenant, async {
            mail::to("reader@example.test")
                .queue(Message::new().subject("Queued").text("From the queue"))
                .await
                .unwrap();
        })
        .await
        .unwrap();
    }
    mail::to("central@example.test")
        .queue(Message::new().subject("Central").text("No tenant"))
        .await
        .unwrap();
    assert!(
        acme_server.messages().is_empty(),
        "nothing before the worker runs"
    );

    app.command("queue:work --stop-when-empty")
        .await
        .assert_successful();

    assert_eq!(acme_server.messages().len(), 1);
    assert_eq!(beta_server.messages().len(), 1);
    assert_eq!(
        acme_server.messages()[0].auth.as_deref(),
        Some(plain_auth("acme-user", "acme-pass").as_str())
    );
    assert_eq!(
        beta_server.messages()[0].auth.as_deref(),
        Some(plain_auth("beta-user", "beta-pass").as_str())
    );
    assert!(acme_server.messages()[0].data.contains("Subject: Queued"));
}

#[laravel::test(app = create)]
async fn every_recipient_is_in_the_envelope_and_the_blind_ones_are_not_in_the_headers(
    app: Application,
) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let server = FakeSmtp::start().await;
    Tenants::set_mail("acme", &server.settings("u", "p"))
        .await
        .unwrap();

    Tenancy::run(&acme, async {
        mail::to("first@example.test")
            .cc("copy@example.test")
            .bcc("blind@example.test")
            .send(Message::new().subject("Group").text("Hi all"))
            .await
            .unwrap();
    })
    .await
    .unwrap();

    let received = server.messages().remove(0);
    let envelope = received.to.join(" ");
    for address in [
        "first@example.test",
        "copy@example.test",
        "blind@example.test",
    ] {
        assert!(envelope.contains(address), "{address} in {envelope}");
    }
    assert!(
        !received.data.contains("blind@example.test"),
        "no Bcc header: {}",
        received.data
    );
}
