use std::sync::Arc;

use laravel::Application;
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;

use super::*;
use crate::resolver::{ResolverKind, build};

/// Has a message for every host.
struct Always;

impl SuspensionNotice for Always {
    fn message<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Option<String>> {
        Box::pin(async { Some("Unpaid".to_owned()) })
    }
}

struct Provider;

impl ServiceProvider for Provider {
    fn register(&self, app: &mut Registrar) {
        app.instance_as::<dyn SuspensionNotice>(Arc::new(Always));
    }
}

#[laravel::test]
async fn only_a_tenant_named_by_its_domain_gets_a_message() {
    let app = Application::configure()
        .with_providers(|providers| {
            providers.add(Provider);
        })
        .create();
    app.boot().await.expect("boots");
    let parts = RequestParts {
        host: Some("acme.test".to_owned()),
        path: "/acme/ping".to_owned(),
        headers: Vec::new(),
        peer: None,
        query: None,
    };
    app.scope(async || {
        for (kind, status) in [(ResolverKind::Domain, 403), (ResolverKind::Path, 404)] {
            let resolver = build(kind, "");
            let http = refused(resolver.as_ref(), &parts).await.into_http();
            assert_eq!(http.status(), status, "{kind:?}");
        }
    })
    .await;
}
