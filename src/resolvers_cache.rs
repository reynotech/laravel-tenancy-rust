//! Keeps the resolver cache honest: any change to a domain or a tenant made through its model
//! drops every cached resolution.

use crate::models::{Domain, Tenant};
use laravel::event::Event;
use laravel::model::{Deleted, Updated};

pub(crate) fn register(app: &mut laravel::container::Registrar) {
    app.events()
        .listen_at_dispatch(|_: Event<Updated<Domain>>| async move {
            crate::resolvers::forget_cached().await
        });
    app.events()
        .listen_at_dispatch(|_: Event<Deleted<Domain>>| async move {
            crate::resolvers::forget_cached().await
        });
    app.events()
        .listen_at_dispatch(|_: Event<Updated<Tenant>>| async move {
            crate::resolvers::forget_cached().await
        });
    app.events()
        .listen_at_dispatch(|_: Event<Deleted<Tenant>>| async move {
            crate::resolvers::forget_cached().await
        });
}
