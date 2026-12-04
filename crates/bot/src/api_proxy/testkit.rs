//! Test rigs the proxy tests share: a router served on a fresh loopback port.

use axum::Router;

/// Serves the router `make` builds for the bound port on `127.0.0.1:<port>`; returns the port.
/// The server lives as long as the test runtime.
pub async fn serve_on(make: impl FnOnce(u16) -> Router) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = make(port);
    tokio::spawn(async move {
        // silent-ok: the server dies with the test runtime
        let _ = axum::serve(listener, app).await;
    });
    port
}

/// [`serve_on`] for a router that does not need its port (a stub upstream): `http://127.0.0.1:<port>`.
pub async fn serve(app: Router) -> String {
    let port = serve_on(|_| app).await;
    format!("http://127.0.0.1:{port}")
}
