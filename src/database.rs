use crate::error::{Error, Result};
use chrono::Utc;
use std::{fs, sync::Arc};
use tokio::sync::{Mutex as AsyncMutex, MutexGuard};
use tracing::info;

const DEFAULT_DATABASE_PATH: &str = "/tmp/chunguschillercord.db";
const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "create_schema_migrations",
        sql: include_str!("../migrations/0001_create_schema_migrations.sql"),
    },
    Migration {
        version: 2,
        name: "create_league_rank_snapshots",
        sql: include_str!("../migrations/0002_create_league_rank_snapshots.sql"),
    },
    Migration {
        version: 3,
        name: "create_valorant_rank_snapshots",
        sql: include_str!("../migrations/0003_create_valorant_rank_snapshots.sql"),
    },
    Migration {
        version: 4,
        name: "create_wow_keystone_snapshots",
        sql: include_str!("../migrations/0004_create_wow_keystone_snapshots.sql"),
    },
    Migration {
        version: 5,
        name: "create_wow_team_runs",
        sql: include_str!("../migrations/0005_create_wow_team_runs.sql"),
    },
    Migration {
        version: 6,
        name: "create_wow_keystone_consent",
        sql: include_str!("../migrations/0006_create_wow_keystone_consent.sql"),
    },
    Migration {
        version: 7,
        name: "create_wow_keystone_owner_state",
        sql: include_str!("../migrations/0007_create_wow_keystone_owner_state.sql"),
    },
    Migration {
        version: 8,
        name: "create_krillion",
        sql: include_str!("../migrations/0008_create_krillion.sql"),
    },
    Migration {
        version: 9,
        name: "krillion_play_messages",
        sql: include_str!("../migrations/0009_krillion_play_messages.sql"),
    },
    Migration {
        version: 10,
        name: "krillion_completion_responses",
        sql: include_str!("../migrations/0010_krillion_completion_responses.sql"),
    },
    Migration {
        version: 11,
        name: "create_wrapped_discord",
        sql: include_str!("../migrations/0011_create_wrapped_discord.sql"),
    },
];

#[derive(Clone, Copy)]
struct Migration {
    version: i64,
    name: &'static str,
    sql: &'static str,
}

#[derive(Clone)]
enum Backend {
    Local(turso::Database),
    Synced(turso::sync::Database),
}

#[derive(Clone)]
pub(crate) struct BotDatabase {
    backend: Backend,
    sync_lock: Arc<AsyncMutex<()>>,
}

impl BotDatabase {
    pub(crate) async fn initialize_from_env() -> Result<Option<Self>> {
        if [
            "RIOT_API_KEY",
            "HENRIKDEV_API_KEY",
            "TURSO_DATABASE_URL",
            "TURSO_AUTH_TOKEN",
        ]
        .iter()
        .all(|name| env_value(name).is_none())
        {
            return Ok(None);
        }

        Ok(Some(Self::required_from_env().await?))
    }

    /// Companion uses the already configured database independently of rank APIs.
    pub(crate) async fn required_from_env() -> Result<Self> {
        let database_url = require_env("TURSO_DATABASE_URL")?;
        let auth_token = require_env("TURSO_AUTH_TOKEN")?;
        let database_path = env_value("CHUNGUSCHILLERCORD_DATABASE_PATH")
            .unwrap_or_else(|| DEFAULT_DATABASE_PATH.to_string());
        if let Some(parent) = std::path::Path::new(&database_path).parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        info!(%database_path, "Opening Turso synced database");
        let database = turso::sync::Builder::new_remote(&database_path)
            .with_remote_url(database_url)
            .with_auth_token(auth_token)
            .with_client_name("chunguschillercord")
            .bootstrap_if_empty(false)
            .with_long_poll_timeout(std::time::Duration::from_secs(1))
            .build()
            .await?;
        let database = Self::new(Backend::Synced(database)).await?;
        info!(%database_path, "Turso database is ready");
        Ok(database)
    }

    pub(crate) async fn new_local(path: &std::path::Path) -> Result<Self> {
        let path = path
            .to_str()
            .ok_or_else(|| Error::Config("Test database path is not valid UTF-8".to_string()))?;
        let database = turso::Builder::new_local(path).build().await?;
        Self::new(Backend::Local(database)).await
    }

    async fn new(backend: Backend) -> Result<Self> {
        let database = Self {
            backend,
            sync_lock: Arc::new(AsyncMutex::new(())),
        };
        database.run_migrations().await?;
        Ok(database)
    }

    async fn run_migrations(&self) -> Result<()> {
        let _guard = self.lock().await;
        let connection = self.connect().await?;
        let mut exists=connection.query("SELECT name FROM sqlite_master WHERE type='table' AND name='chunguschillercord_schema_migrations'",()).await?;
        let has_tracker = exists.next().await?.is_some();
        drop(exists);
        if has_tracker {
            let mut ready = true;
            for migration in MIGRATIONS {
                let mut row = connection
                    .query(
                        "SELECT name FROM chunguschillercord_schema_migrations WHERE version=?",
                        (migration.version,),
                    )
                    .await?;
                if row
                    .next()
                    .await?
                    .map(|r| r.get::<String>(0))
                    .transpose()?
                    .as_deref()
                    != Some(migration.name)
                {
                    ready = false;
                    break;
                }
            }
            if ready {
                info!("Existing cached schema is current; startup needs no pull or push");
                return Ok(());
            }
        }
        drop(connection);
        self.pull().await?;
        let connection = self.connect().await?;

        connection.execute_batch(MIGRATIONS[0].sql).await?;
        for migration in MIGRATIONS {
            let mut rows = connection
                .query(
                    "SELECT 1 FROM chunguschillercord_schema_migrations WHERE version = ? LIMIT 1",
                    (migration.version,),
                )
                .await?;
            if rows.next().await?.is_some() {
                continue;
            }
            // Krillion ALTERs and their migration marker commit together. A restart cannot
            // leave an untracked half-upgrade that attempts the ALTERs a second time.
            let transactional = migration.version >= 8;
            if transactional {
                connection.execute("BEGIN IMMEDIATE", ()).await?;
            }
            let applied = async {
                if migration.version != MIGRATIONS[0].version {
                    connection.execute_batch(migration.sql).await?;
                }
                connection
                    .execute(
                        "INSERT INTO chunguschillercord_schema_migrations
                     (version, name, applied_at) VALUES (?, ?, ?)",
                        (migration.version, migration.name, Utc::now().to_rfc3339()),
                    )
                    .await?;
                Ok::<_, Error>(())
            }
            .await;
            if transactional {
                connection
                    .execute(
                        if applied.is_ok() {
                            "COMMIT"
                        } else {
                            "ROLLBACK"
                        },
                        (),
                    )
                    .await?;
            }
            applied?;
            info!(
                version = migration.version,
                name = migration.name,
                "Applied bot database migration"
            );
        }
        self.push().await?;
        Ok(())
    }

    pub(crate) async fn lock(&self) -> MutexGuard<'_, ()> {
        self.sync_lock.lock().await
    }

    pub(crate) fn try_lock(&self) -> Option<MutexGuard<'_, ()>> {
        self.sync_lock.try_lock().ok()
    }
    pub(crate) async fn last_pull_time(&self) -> turso::Result<Option<i64>> {
        match &self.backend {
            Backend::Synced(db) => Ok(db.stats().await?.last_pull_unix_time),
            Backend::Local(_) => Ok(Some(Utc::now().timestamp())),
        }
    }
    pub(crate) async fn refresh_replica(&self) -> turso::Result<bool> {
        match &self.backend {
            Backend::Synced(db) => db.pull().await,
            Backend::Local(_) => Ok(false),
        }
    }
    pub(crate) async fn replica_wal_bytes(&self) -> turso::Result<u64> {
        match &self.backend {
            Backend::Synced(db) => Ok(db.stats().await?.main_wal_size),
            Backend::Local(_) => Ok(0),
        }
    }
    pub(crate) async fn checkpoint_replica(&self) -> turso::Result<()> {
        match &self.backend {
            Backend::Synced(db) => db.checkpoint().await,
            Backend::Local(_) => Ok(()),
        }
    }
    pub(crate) async fn connect(&self) -> turso::Result<turso::Connection> {
        match &self.backend {
            Backend::Local(database) => database.connect(),
            Backend::Synced(database) => database.connect().await,
        }
    }

    pub(crate) async fn pull(&self) -> turso::Result<()> {
        match &self.backend {
            Backend::Synced(database) => {
                database.pull().await?;
            }
            Backend::Local(_) => {}
        }
        Ok(())
    }

    pub(crate) async fn push(&self) -> turso::Result<()> {
        match &self.backend {
            Backend::Synced(database) => {
                database.push().await?;
            }
            Backend::Local(_) => {}
        }
        Ok(())
    }
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn require_env(name: &str) -> Result<String> {
    env_value(name).ok_or_else(|| Error::Config(format!("Missing env var {name}")))
}
