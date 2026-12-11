use order_api_mock::{MockOrderServer, build_order_api_router};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() {
    let mut port: u16 = 18080;
    let mut prefix = "ord".to_string();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                if let Some(p) = args.next() {
                    port = p.parse().expect("valid --port u16");
                }
            }
            "--prefix" => {
                if let Some(px) = args.next() {
                    prefix = px;
                }
            }
            _ => {}
        }
    }

    let state = Arc::new(Mutex::new(MockOrderServer::new(&prefix)));
    let app = build_order_api_router(state);
    let addr = format!("127.0.0.1:{port}");
    let listener = TcpListener::bind(&addr)
        .await
        .expect("failed to bind mock server port");
    println!("Mock Order API listening on http://{addr} (prefix: {prefix})");
    axum::serve(listener, app).await.unwrap();
}
