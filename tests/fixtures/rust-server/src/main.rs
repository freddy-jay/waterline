use std::path::PathBuf;

use clap::{Parser, Subcommand};
use shop_server::{db, prices, report, routes};

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// Print the version of the price list.
    #[arg(long)]
    price_version: bool,
}

#[derive(Subcommand)]
enum Cmd {
    Serve,
    /// Writes the sales of a month.
    Report {
        month: String,
        #[arg(long)]
        dry_run: bool,
    },
    Import {
        file: PathBuf,
    },
    #[command(name = "price")]
    ShowPrice {
        cents: i64,
    },
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    if cli.price_version {
        println!("{}", prices::version());
        return Ok(());
    }
    match cli.cmd {
        Some(Cmd::Serve) => {
            let l = tokio::net::TcpListener::bind("127.0.0.1:3000").await?;
            axum::serve(l, routes::all()).await?;
        }
        Some(Cmd::Report { month, dry_run }) => {
            if dry_run {
                println!("{}", report::heading(&month));
            } else {
                let text = report::sales(&db::open()?, &month)?;
                report::save(&month, &text)?;
            }
        }
        Some(Cmd::Import { file }) => {
            let c = db::open()?;
            for cents in prices::read(&file)? {
                db::add_order(&c, cents)?;
            }
        }
        Some(Cmd::ShowPrice { cents }) => println!("{}", prices::with_tax(cents)),
        None => println!("shop serve | report | import | price"),
    }
    Ok(())
}
