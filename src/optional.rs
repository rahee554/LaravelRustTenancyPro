//! What the application may or may not have registered in the container.

use laravel::container::Inject;

/// The registered `T`, or `None` when nothing is registered as `T`. A registered service that cannot
/// be built is an error: it must not look like one that is not there.
pub(crate) async fn optional<T: ?Sized + Send + Sync + 'static>()
-> laravel::Result<Option<Inject<T>>> {
    match laravel::resolve::<T>().await {
        Ok(service) => Ok(Some(service)),
        Err(error) => {
            // The container has no public "is registered"; this is its message for that case
            // (`laravel-rust-core-0.5.0/src/container/mod.rs:389-395`). Any other text fails.
            let absent = format!("there's no `{}` service: ", std::any::type_name::<T>());
            if format!("{error:#}").contains(&absent) {
                Ok(None)
            } else {
                Err(error)
            }
        }
    }
}
