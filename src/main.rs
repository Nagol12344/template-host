mod config;
mod models;
mod pxls;
mod routes;
mod store;

use std::net::SocketAddr;

use crate::config::Config;
use crate::store::AppState;

#[tokio::main]
async fn main() {
    let config = Config::from_env();
    let state = AppState::new(&config).expect("failed to initialize data dir");
    let app = routes::app(state);

    let addr = SocketAddr::from(([0, 0, 0, 0], config.port));
    println!(
        "template-hoster listening on http://{addr} (data dir: {})",
        config.data_dir.display()
    );

    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    axum::serve(listener, app).await.unwrap();
}
