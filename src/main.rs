use axum::{Router, routing::get};
use error::{Error, Result};
use std::net::SocketAddr;
use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::EnvFilter;

mod config;
mod database;
mod discord;
mod error;
mod keystone_replica;
mod keystone_sql;
mod keystones;
mod krillion;
mod krillion_deployment;
mod league;
mod team_runs;
mod valorant;
mod wrapped;
mod wrapped_discord;

#[tokio::main]
async fn main() -> Result<()> {
    install_rustls_crypto_provider();
    if std::env::args().nth(1).as_deref() == Some("--krillion-preview") {
        return krillion::preview().await;
    }
    if std::env::args().nth(1).as_deref() == Some("--krillion-proxy-preview") {
        return krillion::proxy_preview().await;
    }
    dotenv::dotenv().ok();
    init_tracing();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--keystones") {
        return keystones::run(&args[1..]).await;
    }

    if args.first().map(String::as_str) == Some("--team-runs") {
        return team_runs::run(&args[1..]).await;
    }

    if args.first().map(String::as_str) == Some("--wrapped") {
        return run_wrapped_cli(&args[1..]).await;
    }

    if args.first().map(String::as_str) == Some("--discord-registration-info") {
        if args.len() != 1 {
            return Err(Error::Config(
                "--discord-registration-info takes no arguments".into(),
            ));
        }
        return discord::registration_info().await;
    }

    let krillion_channel_ready = krillion::check_channel_configuration()?;
    if krillion_channel_ready {
        krillion::preflight()?;
    }
    let krillion_guard = if krillion_channel_ready {
        krillion_deployment::guard()?
    } else {
        None
    };
    let config = config::load()?;
    let database = database::BotDatabase::initialize_from_env().await?;
    let wrapped_service = database
        .clone()
        .map(|db| {
            wrapped::WrappedService::new(
                db,
                config.schedule.time_zone,
                league_links(&config.league_players),
                std::env::var("DISCORD_BOT_TOKEN").ok(),
                wrapped::origin_from_env(),
            )
            .map(std::sync::Arc::new)
        })
        .transpose()?;
    if krillion_guard.is_some() {
        let db = database
            .as_ref()
            .ok_or_else(|| Error::Config("Krillion requires Turso".into()))?;
        let _guard = db.lock().await;
        db.refresh_replica().await?; // Active-writer handover must read persisted latest intent.
    }
    let keystone_service = keystones::KeystoneService::initialize(database.clone()).await?;
    let league_service = league::initialize_from_env(
        config.schedule.clone(),
        config.league_players,
        database.clone(),
    )
    .await?;
    let valorant_service =
        valorant::initialize_from_env(config.schedule, config.valorant_player, database.clone())?;
    team_runs::initialize(database.clone())?;
    let krillion_service = krillion::initialize(database.clone(), krillion_guard).await?;
    let krillion_proxy = krillion_service.clone();
    let wrapped_routes = wrapped_service
        .clone()
        .map(wrapped::routes)
        .unwrap_or_default();
    let interaction_routes = discord::initialize_from_env(
        league_service,
        valorant_service,
        keystone_service,
        krillion_service,
        wrapped_service,
    )
    .await?;
    let port = std::env::var("PORT")
        .unwrap_or_else(|_| "8080".to_string())
        .parse::<u16>()
        .map_err(|_| Error::Config("PORT must be an integer from 0 to 65535".to_string()))?;
    let address = SocketAddr::from(([0, 0, 0, 0], port));
    let app = Router::new()
        .route("/health", get(health))
        .route("/ready", get(health))
        .merge(interaction_routes)
        .merge(wrapped_routes);
    let app = krillion::isolate_hosts(app, krillion_proxy)?;
    let listener = TcpListener::bind(address).await?;

    info!(%address, "chunguschillercord Axum server is listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

fn league_links(
    players: &[config::LeaguePlayerConfig],
) -> std::collections::HashMap<String, String> {
    players
        .iter()
        .filter_map(|p| Some((p.riot_id.clone(), p.discord_user_id?.get().to_string())))
        .collect()
}

/// `--wrapped preview [YEAR]` writes each person's page from the real database (read-only);
/// `--wrapped crawl [YEAR]` reads the server's Discord history into per-person aggregates;
/// `--wrapped link USER_ID [YEAR]` prints that person's private link (same as `/wrapped`);
/// `--wrapped register` upserts only the `/wrapped` slash command.
/// `--discord-db PATH` keeps Discord aggregates in a local file; `--db PATH` uses a local
/// file for everything (testing without touching Turso).
async fn run_wrapped_cli(args: &[String]) -> Result<()> {
    let mut args = args.to_vec();
    let mut local_db = async |flag: &str| -> Result<Option<database::BotDatabase>> {
        let Some(i) = args.iter().position(|a| a == flag) else {
            return Ok(None);
        };
        let path = args
            .get(i + 1)
            .cloned()
            .ok_or_else(|| Error::Config(format!("{flag} needs a PATH")))?;
        args.drain(i..=i + 1);
        Ok(Some(database::BotDatabase::new_local(std::path::Path::new(&path)).await?))
    };
    // `--db PATH` runs entirely against a local SQLite copy (no Turso sync or migration push).
    let main_db = local_db("--db").await?;
    let discord_db = local_db("--discord-db").await?;
    let command = args.first().map(String::as_str);
    if command == Some("register") {
        return discord::register_wrapped_command().await;
    }
    if !matches!(command, Some("preview" | "crawl" | "link")) {
        return Err(Error::Config(
            "usage: --wrapped preview|crawl [YEAR] [--db PATH] [--discord-db PATH] | --wrapped link USER_ID [YEAR] | --wrapped register".into(),
        ));
    }
    let config = config::load()?;
    let guild = std::env::var("DISCORD_GUILD_ID")
        .map_err(|_| Error::Config("--wrapped needs DISCORD_GUILD_ID".into()))?;
    let token = std::env::var("DISCORD_BOT_TOKEN").ok();
    let database = match main_db {
        Some(db) => db,
        None => database::BotDatabase::required_from_env().await?,
    };
    let mut service = wrapped::WrappedService::new(
        database,
        config.schedule.time_zone,
        league_links(&config.league_players),
        token.clone(),
        wrapped::origin_from_env(),
    )?;
    if let Some(db) = discord_db {
        service = service.with_discord_db(db);
    }
    // `link USER_ID [YEAR]` shifts the year argument by one.
    let year_arg = if command == Some("link") { 2 } else { 1 };
    let year = match args.get(year_arg) {
        Some(year) => year
            .parse()
            .map_err(|_| Error::Config("YEAR must be a number".into()))?,
        None => service.current_year(),
    };
    if command == Some("link") {
        let user = args
            .get(1)
            .ok_or_else(|| Error::Config("--wrapped link needs a USER_ID".into()))?;
        let (url, expiry) = service
            .link(&guild, user, year, chrono::Utc::now().timestamp())
            .ok_or_else(|| Error::Config("links need DISCORD_BOT_TOKEN and an origin".into()))?;
        println!("{url}\n(expires {})", chrono::DateTime::from_timestamp(expiry, 0).unwrap_or_default());
        return Ok(());
    }
    if command == Some("crawl") {
        let token = token.ok_or_else(|| Error::Config("--wrapped crawl needs DISCORD_BOT_TOKEN".into()))?;
        println!("Reading {year} Discord history (this takes a few minutes)…");
        let crawl = wrapped_discord::crawl(&token, &guild, year, service.time_zone()).await?;
        wrapped_discord::save(service.discord_db(), &guild, year, &crawl).await?;
        println!(
            "Saved {} people, {} messages, {} feuds.",
            crawl.users.len(),
            crawl.server["messages"],
            crawl.server["feuds"]
        );
        return Ok(());
    }
    wrapped::preview(&service, &guild, year).await
}

fn install_rustls_crypto_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

fn init_tracing() {
    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("warn,chunguschillercord=info"));
    tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_target(true)
        .init();
}

async fn health() -> &'static str {
    "ok"
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut signal = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        tokio::select! {_ = signal.recv() => {}, _ = tokio::signal::ctrl_c() => {}}
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
