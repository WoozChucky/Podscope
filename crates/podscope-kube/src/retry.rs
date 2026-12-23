//! Which requests to the API server are sent again when it is busy.

use std::time::Duration;

use http::{Method, Request, Response, StatusCode};
use kube::client::retry::RetryPolicy;
use kube::client::Body;
use tower::retry::Policy;
use tower::BoxError;

/// A few retries, only of requests that cannot take effect twice.
///
/// - Reading can always be repeated.
/// - A change is repeated after a 429, which the API server answers before it
///   does anything. After other errors, the change may have been made: sending
///   it again could create a second Job.
/// - An eviction is never repeated. The API server also answers 429 when a
///   disruption budget forbids it, which the caller has to know.
#[derive(Clone)]
pub struct RetryWhenSafe(RetryPolicy);

impl Default for RetryWhenSafe {
    fn default() -> Self {
        let policy = RetryPolicy::new(
            Duration::from_millis(100),
            Duration::from_secs(5),
            4,
            // Wait as long as the server says.
            true,
        );
        Self(policy.expect("the delays are valid"))
    }
}

impl<Res> Policy<Request<Body>, Response<Res>, BoxError> for RetryWhenSafe {
    type Future = tokio::time::Sleep;

    fn retry(
        &mut self,
        request: &mut Request<Body>,
        result: &mut Result<Response<Res>, BoxError>,
    ) -> Option<Self::Future> {
        let is_read = matches!(*request.method(), Method::GET | Method::HEAD);
        let is_refused = result
            .as_ref()
            .is_ok_and(|response| response.status() == StatusCode::TOO_MANY_REQUESTS);
        if request.uri().path().ends_with("/eviction") || !(is_read || is_refused) {
            return None;
        }
        self.0.retry(request, result)
    }

    fn clone_request(&mut self, request: &Request<Body>) -> Option<Request<Body>> {
        <RetryPolicy as Policy<Request<Body>, Response<Res>, BoxError>>::clone_request(
            &mut self.0,
            request,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tower::{ServiceBuilder, ServiceExt};

    /// How often a request is sent to a server that answers `status` for the
    /// first `busy` times.
    async fn sent(method: Method, path: &str, status: u16, busy: usize) -> usize {
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        let service = ServiceBuilder::new()
            .retry(RetryWhenSafe::default())
            .service_fn(move |_: Request<Body>| {
                let is_busy = seen.fetch_add(1, Ordering::SeqCst) < busy;
                let status = if is_busy { status } else { 200 };
                async move {
                    let response = Response::builder().status(status).body(())?;
                    Ok::<_, BoxError>(response)
                }
            });
        let request = Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .unwrap();
        service.oneshot(request).await.unwrap();
        count.load(Ordering::SeqCst)
    }

    const POD: &str = "/api/v1/namespaces/a/pods/b";

    #[tokio::test]
    async fn evictions_are_not_repeated() {
        let eviction = format!("{POD}/eviction");
        assert_eq!(sent(Method::POST, &eviction, 429, 1).await, 1);
        let other = "/api/v1/namespaces/a/pods/eviction-b?x=1";
        assert_eq!(sent(Method::GET, other, 429, 1).await, 2);
    }

    #[tokio::test]
    async fn changes_are_repeated_only_when_they_were_refused() {
        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            assert_eq!(sent(method.clone(), POD, 429, 1).await, 2);
            assert_eq!(sent(method.clone(), POD, 503, 1).await, 1);
            assert_eq!(sent(method, POD, 504, 1).await, 1);
        }
        assert_eq!(sent(Method::GET, POD, 503, 1).await, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_server_is_not_asked_forever() {
        assert_eq!(sent(Method::GET, POD, 429, usize::MAX).await, 5);
    }
}
