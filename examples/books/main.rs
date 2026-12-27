//! A small book API. Run it with `cargo run --example books`, then open
//! <http://127.0.0.1:3000/docs>.

mod api;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    api::app().serve().await
}
