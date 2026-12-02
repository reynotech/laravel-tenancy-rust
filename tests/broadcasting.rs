mod common;

use laravel::broadcast::Channels;
use laravel::config::broadcasting::Reverb;
use laravel::crypt::{Cipher, Encrypter};
use laravel::foundation::ApplicationBuilder;
use laravel::http::Request;
use laravel::routing::Params;
use laravel::testing::prelude::*;
use serde_json::json;
use tenancy::{Tenancy, Tenants};

/// Channels named after their tenant, authorised with `Tenancy::is`.
fn authorize(channels: &mut Channels) {
    channels.private(
        "tenant.{tenant}.orders.{order}",
        |Params((tenant, _order)): Params<(String, u64)>| async move { Ok(Tenancy::is(&tenant)) },
    );
}

fn base() -> ApplicationBuilder {
    common::with_notes()
        .with_config(|config, _| {
            config.app.key = Some(Encrypter::generate_key(Cipher::Aes256Cbc));
            config.session.driver = laravel::config::session::Driver::Memory;
            config.broadcasting.default = "reverb".into();
            config
                .broadcasting
                .add_connection("reverb", Reverb::new("app", "key", "secret"));
        })
        .with_routing(|routing, _| {
            routing.channels(authorize);
            routing.web(|routes| {
                routes.get("/token", |request: Request| async move {
                    Ok::<_, laravel::Error>(request.session()?.token())
                });
                routes.get("/whoami", || async {
                    Tenancy::tenant_id().unwrap_or_else(|| "no tenant".to_owned())
                });
            });
        })
}

fn create() -> Application {
    base().create()
}

fn without_the_scope() -> Application {
    base()
        .with_env("TENANCY_IDENTIFY_BROADCAST_AUTH", "false")
        .create()
}

/// Ask `host` to authorise `channel`, the way Echo does: a page first (for the session and the
/// token), then the POST.
async fn ask(app: &Application, host: &str, channel: &str) -> laravel::testing::TestResponse {
    let page = app.get(format!("http://{host}/token")).await;
    let token = page.text();
    app.post(format!("http://{host}/broadcasting/auth"))
        .with_cookies_from(&page)
        .header("sec-fetch-site", "cross-site")
        .header("x-csrf-token", &token)
        .json(json!({"socket_id": "91.4", "channel_name": channel}))
        .await
}

async fn tenants(app: &Application) {
    common::prepare(app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    Tenants::create("beta", &["beta.test"]).await.unwrap();
}

#[laravel::test(app = create)]
async fn a_tenant_can_join_its_own_channel(app: Application) {
    tenants(&app).await;

    ask(&app, "acme.test", "private-tenant.acme.orders.1")
        .await
        .assert_ok()
        .assert_see("\"auth\":\"key:");
}

#[laravel::test(app = create)]
async fn a_tenant_cannot_join_the_channel_of_another(app: Application) {
    tenants(&app).await;

    ask(&app, "acme.test", "private-tenant.beta.orders.1")
        .await
        .assert_forbidden();
    ask(&app, "beta.test", "private-tenant.acme.orders.1")
        .await
        .assert_forbidden();
}

#[laravel::test(app = create)]
async fn a_request_from_no_tenants_host_joins_no_tenant_channel(app: Application) {
    tenants(&app).await;

    // A central domain, and a host nobody owns: no tenant, so no tenant channel, and no error page.
    ask(&app, "central.test", "private-tenant.acme.orders.1")
        .await
        .assert_forbidden();
    ask(&app, "nobody.test", "private-tenant.acme.orders.1")
        .await
        .assert_forbidden();
}

#[laravel::test(app = without_the_scope)]
async fn without_the_scope_even_the_right_tenant_is_refused(app: Application) {
    tenants(&app).await;

    // The endpoint runs before any tenant is known: this is why the middleware exists.
    ask(&app, "acme.test", "private-tenant.acme.orders.1")
        .await
        .assert_forbidden();
}

#[laravel::test(app = create)]
async fn other_requests_are_left_alone_by_the_scope(app: Application) {
    tenants(&app).await;

    // A web route with no tenant middleware of its own must not run inside a tenant just because
    // its host is a tenant's: only the channel endpoint is scoped.
    app.get("http://acme.test/whoami")
        .await
        .assert_ok()
        .assert_see("no tenant");
}
