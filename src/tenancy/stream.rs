//! A stream that is polled, and dropped, in the tenant it was made in.

use std::fmt;
use std::pin::Pin;
use std::task::{Context as Poller, Poll};

use laravel::stream::Stream;
use laravel_core::context::Internals as _;

use super::hold::{HeldTenant, hold};
use super::state::NoTenant;

/// `stream`, polled in the tenant of the running code for its whole life.
///
/// A response body is read after the handler and the tenancy middleware have returned, so code in
/// it has no tenant any more. Wrap the stream in the handler:
///
/// ```ignore
/// use laravel::http::Streamed;
/// use laravel::stream::stream;
/// use laravel_rust_tenancy_pro::tenancy;
///
/// async fn export() -> laravel::Result<Streamed> {
///     Ok(Streamed::new(tenancy::stream(stream! {
///         for page in 1..=3 {
///             yield orders_as_csv(page).await;
///         }
///     })?))
/// }
/// ```
///
/// It fits everything that takes a stream: `Streamed::new`, `JsonStream`, `EventStream::new` and
/// `Download::stream`. For `Streamed::channel` and `EventStream::channel` use [`hold()`].
///
/// The tenant's pool stays open until the stream ends or is dropped, which is also what happens
/// when the client disconnects. A slow client therefore holds one of
/// `TENANCY_PRO_MAX_ACTIVE_POOLS`: do not wrap a stream that needs no database.
///
/// # Errors
///
/// [`NoTenant`] as for [`hold()`].
pub fn stream<S: Stream>(stream: S) -> Result<TenantStream<S>, NoTenant> {
    Ok(TenantStream(Some((hold()?, Box::pin(stream)))))
}

/// A stream that belongs to one tenant. Made by [`stream()`].
#[must_use = "a stream does nothing unless it is polled"]
pub struct TenantStream<S>(Option<(HeldTenant, Pin<Box<S>>)>);

impl<S> fmt::Debug for TenantStream<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tenant = self.0.as_ref().map(|(held, _)| held.tenant());
        f.debug_tuple("TenantStream").field(&tenant).finish()
    }
}

impl<S> TenantStream<S> {
    /// Drops the inner stream in its tenant, then gives the pool back.
    fn close(&mut self) {
        if let Some((held, stream)) = self.0.take() {
            held.context.clone().sync_scope(|| drop(stream));
        }
    }
}

impl<S: Stream> Stream for TenantStream<S> {
    type Item = S::Item;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Poller<'_>) -> Poll<Option<S::Item>> {
        let this = self.get_mut();
        let Some((held, stream)) = &mut this.0 else {
            return Poll::Ready(None);
        };
        let polled = held
            .context
            .clone()
            .sync_scope(|| stream.as_mut().poll_next(cx));
        if matches!(polled, Poll::Ready(None)) {
            this.close();
        }
        polled
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0
            .as_ref()
            .map_or((0, Some(0)), |(_, stream)| stream.size_hint())
    }
}

impl<S> Drop for TenantStream<S> {
    fn drop(&mut self) {
        self.close();
    }
}
