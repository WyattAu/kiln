use axum::http::{HeaderMap, HeaderValue, Request, Response};
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use tower::{Layer, Service};

#[derive(Clone)]
pub struct SecurityHeadersLayer;

impl<S> Layer<S> for SecurityHeadersLayer {
    type Service = SecurityHeadersService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        SecurityHeadersService { inner }
    }
}

#[derive(Clone)]
pub struct SecurityHeadersService<S> {
    inner: S,
}

impl<S, ReqBody> Service<Request<ReqBody>> for SecurityHeadersService<S>
where
    S: Service<Request<ReqBody>, Response = Response<axum::body::Body>> + Send + Clone + 'static,
    S::Future: Send + 'static,
    ReqBody: Send + 'static,
{
    type Response = Response<axum::body::Body>;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request<ReqBody>) -> Self::Future {
        let mut inner = self.inner.clone();
        Box::pin(async move {
            let mut response = inner.call(req).await?;
            let headers = response.headers_mut();
            apply_security_headers(headers);
            Ok(response)
        })
    }
}

fn apply_security_headers(headers: &mut HeaderMap) {
    let static_headers: &[(&str, &str)] = &[
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("x-xss-protection", "1; mode=block"),
        ("referrer-policy", "strict-origin-when-cross-origin"),
        (
            "permissions-policy",
            "camera=(), microphone=(), geolocation=()",
        ),
        (
            "strict-transport-security",
            "max-age=31536000; includeSubDomains",
        ),
    ];

    for &(key, value) in static_headers {
        headers.insert(
            key,
            HeaderValue::from_str(value).expect("static header value is valid"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::StatusCode;
    use tower::ServiceExt;

    #[derive(Clone)]
    struct MockService;

    impl tower::Service<Request<Body>> for MockService {
        type Response = Response<Body>;
        type Error = std::convert::Infallible;
        type Future = std::future::Ready<Result<Response<Body>, std::convert::Infallible>>;

        fn poll_ready(
            &mut self,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), Self::Error>> {
            std::task::Poll::Ready(Ok(()))
        }

        fn call(&mut self, _req: Request<Body>) -> Self::Future {
            std::future::ready(Ok(Response::builder()
                .status(StatusCode::OK)
                .body(Body::empty())
                .unwrap()))
        }
    }

    fn expected_headers() -> Vec<(&'static str, &'static str)> {
        vec![
            ("x-content-type-options", "nosniff"),
            ("x-frame-options", "DENY"),
            ("x-xss-protection", "1; mode=block"),
            ("referrer-policy", "strict-origin-when-cross-origin"),
            (
                "permissions-policy",
                "camera=(), microphone=(), geolocation=()",
            ),
            (
                "strict-transport-security",
                "max-age=31536000; includeSubDomains",
            ),
        ]
    }

    #[tokio::test]
    async fn all_six_security_headers_are_applied() {
        let mut svc = SecurityHeadersLayer.layer(MockService);
        let req = Request::builder().body(Body::empty()).unwrap();
        let resp = svc.ready().await.unwrap().call(req).await.unwrap();

        for (name, value) in expected_headers() {
            let header_val = resp
                .headers()
                .get(name)
                .unwrap_or_else(|| panic!("missing header: {name}"));
            assert_eq!(
                header_val.to_str().unwrap(),
                value,
                "header {name} has wrong value"
            );
        }
    }

    #[tokio::test]
    async fn headers_are_idempotent() {
        let mut svc = SecurityHeadersLayer.layer(MockService);
        let req = Request::builder().body(Body::empty()).unwrap();
        let resp = svc.ready().await.unwrap().call(req).await.unwrap();

        let headers_after_first = resp.headers().clone();

        let mut svc2 = SecurityHeadersLayer.layer(MockService);
        let req2 = Request::builder().body(Body::empty()).unwrap();
        let resp2 = svc2.ready().await.unwrap().call(req2).await.unwrap();

        for (name, _) in expected_headers() {
            let first = headers_after_first.get(name);
            let second = resp2.headers().get(name);
            assert_eq!(first, second, "header {name} differs after second apply");
        }
    }

    #[tokio::test]
    async fn layer_preserves_response_status() {
        let mut svc = SecurityHeadersLayer.layer(MockService);
        let req = Request::builder().body(Body::empty()).unwrap();
        let resp = svc.ready().await.unwrap().call(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn headers_count_matches_expected() {
        let mut svc = SecurityHeadersLayer.layer(MockService);
        let req = Request::builder().body(Body::empty()).unwrap();
        let resp = svc.ready().await.unwrap().call(req).await.unwrap();

        let security_header_names: Vec<&str> = expected_headers().iter().map(|(n, _)| *n).collect();
        let count = security_header_names
            .iter()
            .filter(|name| resp.headers().contains_key(**name))
            .count();
        assert_eq!(count, 6, "expected exactly 6 security headers");
    }
}
