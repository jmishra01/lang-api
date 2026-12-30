//! Takes connections, with a limit on how long one may wait to send a request.

use std::time::Duration;

use axum::Router;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::net::TcpListener;

/// Serves a router, as `axum::serve` does over HTTP/1, but closes a connection that has not sent
/// the headers of a request within `headers_within`, one waiting between requests included.
pub async fn serve(listener: TcpListener, router: Router, headers_within: Duration) {
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(error) => {
                // Out of file descriptors, most often, which closing connections will mend.
                eprintln!("could not accept a connection: {error}");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let service = TowerToHyperService::new(router.clone());
        tokio::spawn(async move {
            // A connection that fails concerns only its client.
            let _ = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(headers_within)
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}
