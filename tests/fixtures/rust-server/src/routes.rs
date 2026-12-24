use axum::extract::Path;
use axum::routing::{get, post};
use axum::Router;

use crate::{db, prices, report};

pub fn all() -> Router {
    Router::new()
        .route("/price/{cents}", get(price))
        .route("/orders/{cents}", post(add).get(count))
        .route("/reports/{month}", get(sales))
}

async fn price(Path(cents): Path<i64>) -> String {
    prices::with_tax(cents).to_string()
}

async fn add(Path(cents): Path<i64>) -> String {
    let c = db::open().unwrap();
    db::add_order(&c, cents).unwrap().to_string()
}

async fn count() -> String {
    db::visits(&db::open().unwrap()).unwrap().to_string()
}

async fn sales(Path(month): Path<String>) -> String {
    report::load(&month).unwrap_or_default()
}
