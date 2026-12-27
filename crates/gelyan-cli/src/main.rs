#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use gelyan_core::offers::OfferEngine;
use gelyan_core::{CreateAdminInput, create_admin_user, reindex_search};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_payment_stripe::StripePaymentProvider;
use gelyan_search_meilisearch::{MeilisearchConfig, MeilisearchEngine};
use gelyan_shipping_chronopost::ChronopostCarrier;
use gelyan_shipping_mondial_relay::MondialRelayCarrier;
use gelyan_shipping_standard::StandardShippingCarrier;
use gelyan_types::GelyanError;

#[derive(Debug, Parser)]
#[command(
    name = "gelyan-cli",
    version,
    about = "Gelyan native e-commerce administration CLI"
)]
struct Cli {
    /// Override database connection URL (defaults to MIGRATOR_DATABASE_URL then DATABASE_URL).
    #[arg(long, global = true)]
    database_url: Option<String>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Apply all pending PostgreSQL 18+ core migrations (requires `gelyan_migrator` role).
    Migrate,
    /// Idempotently seed baseline reference data (FR/EU countries, currencies, default legal entity, channel, store, root category, VAT rules, attribute set, customer groups).
    Seed,
    /// Admin account management commands.
    Admin {
        #[command(subcommand)]
        command: AdminCommands,
    },
    /// Demo store commands.
    Demo {
        #[command(subcommand)]
        command: DemoCommands,
    },
    /// OpenAPI 3.1 contract commands.
    Openapi {
        #[command(subcommand)]
        command: OpenapiCommands,
    },
    /// Meilisearch Community Edition indexing commands.
    Search {
        #[command(subcommand)]
        command: SearchCommands,
    },
    /// Privacy erasure journal: export it outside database backups, replay it after a restore.
    Privacy {
        #[command(subcommand)]
        command: PrivacyCommands,
    },
}

#[derive(Debug, Subcommand)]
enum PrivacyCommands {
    /// Write an authenticated JSON snapshot of the erasure journal (identifiers only).
    JournalExport {
        /// Destination file (use `-` to print to stdout).
        #[arg(long)]
        output: PathBuf,
    },
    /// Re-apply a journal exported before a restore; already-applied entries change nothing.
    JournalReplay {
        /// Authenticated JSON file written by `privacy journal-export`.
        #[arg(long)]
        input: PathBuf,
        /// Root of the restored private media volume.
        #[arg(long, env = "GELYAN_MEDIA_DIR")]
        media_dir: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum AdminCommands {
    /// Create a new Admin account with Argon2id password hashing.
    Create {
        /// Admin email address (case-insensitive unique).
        #[arg(long)]
        email: String,
        /// Admin first name.
        #[arg(long, default_value = "Admin")]
        first_name: String,
        /// Admin last name.
        #[arg(long, default_value = "Gelyan")]
        last_name: String,
        /// Admin role code (`super_admin`, `admin`, or `operator`).
        #[arg(long, default_value = "super_admin")]
        role: String,
        /// Plaintext password (prefer `--password-env` or interactive stdin in shared environments).
        #[arg(long)]
        password: Option<String>,
        /// Name of an environment variable containing the Admin password (recommended for CI/scripts).
        #[arg(long)]
        password_env: Option<String>,
        /// Exit cleanly with code 0 if an Admin with the same email already exists (idempotent scripting).
        #[arg(long, default_value_t = false)]
        if_not_exists: bool,
    },
}

#[derive(Debug, Subcommand)]
enum DemoCommands {
    /// Fill an empty database with the Kopang demo shop: 100 products, 598 variants, pages, coupon.
    ///
    /// Without an option, downloads the photo pack once and keeps it in the cache.
    Install {
        /// Install without any photo and without any network access: the shop shows empty slots.
        #[arg(long, conflicts_with = "photos")]
        without_photos: bool,
        /// Use photos you already have, without any network access: a folder of originals or an
        /// archive written by `demo pack-photos`. Missing photos become empty slots.
        #[arg(long, value_name = "DIRECTORY OR ARCHIVE")]
        photos: Option<PathBuf>,
        /// Folder that keeps the downloaded photo pack.
        #[arg(long, default_value = "var/cache/demo-assets")]
        cache_dir: PathBuf,
        /// Check the photos, then stop: no database is needed and nothing is installed.
        #[arg(long)]
        check_only: bool,
    },
    /// Compare a folder of originals with the expected photos. Changes nothing.
    CheckPhotos {
        #[arg(long)]
        dir: PathBuf,
    },
    /// Write the photo pack: resized photos without metadata, and their origin.
    PackPhotos {
        #[arg(long)]
        dir: PathBuf,
        /// Archive to write, such as `demo-assets-v1.tar.zst`.
        #[arg(long)]
        out: PathBuf,
        /// Write a provisional pack although photos are missing.
        #[arg(long)]
        allow_missing: bool,
    },
}

#[derive(Debug, Subcommand)]
enum OpenapiCommands {
    /// Export the compiled OpenAPI 3.1 specification as JSON.
    Export {
        /// Destination file path (use `-` to print to stdout).
        #[arg(short, long, default_value = "openapi.json")]
        output: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum SearchCommands {
    /// Synchronize attribute settings and reindex all active products into Meilisearch CE.
    Reindex {
        /// Restrict reindex to a single store code (defaults to all active stores).
        #[arg(long)]
        store: Option<String>,
        /// Override Meilisearch URL (defaults to MEILISEARCH_URL or http://127.0.0.1:7700).
        #[arg(long, env = "MEILISEARCH_URL", default_value = "http://127.0.0.1:7700")]
        meilisearch_url: String,
        /// Optional Meilisearch API / master key (defaults to MEILISEARCH_API_KEY).
        #[arg(long, env = "MEILISEARCH_API_KEY")]
        meilisearch_api_key: Option<String>,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let _ = dotenvy::dotenv();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<(), GelyanError> {
    match cli.command {
        Commands::Migrate => {
            let db_url = resolve_database_url(cli.database_url, true)?;
            let pool = gelyan_core::connect_pool(&db_url, 4).await?;
            gelyan_core::run_migrations(&pool).await?;
            println!("Migrations applied cleanly to `_sqlx_migrations_core`.");
            Ok(())
        }
        Commands::Seed => {
            let db_url = resolve_database_url(cli.database_url, false)?;
            let pool = gelyan_core::connect_pool(&db_url, 4).await?;
            let summary = gelyan_core::seed_baseline(&pool).await?;
            let rendered =
                serde_json::to_string_pretty(&summary).map_err(|err| GelyanError::Internal {
                    message: format!("failed to serialize seed summary: {err}"),
                })?;
            println!("{rendered}");
            Ok(())
        }
        Commands::Admin {
            command:
                AdminCommands::Create {
                    email,
                    first_name,
                    last_name,
                    role,
                    password,
                    password_env,
                    if_not_exists,
                },
        } => {
            let resolved_password = resolve_admin_password(password, password_env)?;
            let db_url = resolve_database_url(cli.database_url, false)?;
            let pool = gelyan_core::connect_pool(&db_url, 4).await?;
            let input = CreateAdminInput {
                email: email.clone(),
                password: resolved_password,
                first_name,
                last_name,
                role_code: role,
            };
            match create_admin_user(&pool, &input).await {
                Ok(admin) => {
                    let rendered = serde_json::to_string_pretty(&admin).map_err(|err| {
                        GelyanError::Internal {
                            message: format!("failed to serialize admin user: {err}"),
                        }
                    })?;
                    println!("{rendered}");
                    Ok(())
                }
                Err(GelyanError::Conflict { ref code, .. })
                    if if_not_exists && code == "admin_email_already_exists" =>
                {
                    println!("Admin user '{email}' already exists (--if-not-exists); skipping.");
                    Ok(())
                }
                Err(err) => Err(err),
            }
        }
        Commands::Demo { command } => run_demo(cli.database_url, command).await,
        Commands::Openapi {
            command: OpenapiCommands::Export { output },
        } => {
            let spec = gelyan_api::openapi_json()?;
            if output.as_os_str() == "-" {
                println!("{spec}");
            } else {
                std::fs::write(&output, format!("{spec}\n")).map_err(|err| {
                    GelyanError::Internal {
                        message: format!("failed to write {}: {err}", output.display()),
                    }
                })?;
                println!("OpenAPI 3.1 contract written to {}", output.display());
            }
            Ok(())
        }
        Commands::Privacy {
            command: PrivacyCommands::JournalExport { output },
        } => {
            let db_url = resolve_database_url(cli.database_url, false)?;
            let pool = gelyan_core::connect_pool(&db_url, 2).await?;
            let entries = gelyan_core::privacy::disposal::read_journal(&pool).await?;
            let count = entries.len();
            let snapshot =
                gelyan_core::privacy::disposal::encode_journal(&journal_key()?, entries)?;
            if output.as_os_str() == "-" {
                println!("{snapshot}");
            } else {
                std::fs::write(&output, snapshot).map_err(|err| GelyanError::Internal {
                    message: format!("failed to write {}: {err}", output.display()),
                })?;
                eprintln!("{} journal entries written to {}", count, output.display());
            }
            Ok(())
        }
        Commands::Privacy {
            command: PrivacyCommands::JournalReplay { input, media_dir },
        } => {
            let raw = std::fs::read_to_string(&input).map_err(|err| GelyanError::Internal {
                message: format!("failed to read {}: {err}", input.display()),
            })?;
            let entries = gelyan_core::privacy::disposal::decode_journal(&journal_key()?, &raw)?;
            let db_url = resolve_database_url(cli.database_url, false)?;
            let pool = gelyan_core::connect_pool(&db_url, 2).await?;
            let storage = gelyan_core::LocalMediaStorage::new(media_dir);
            let applied =
                gelyan_core::privacy::disposal::replay_journal(&pool, &storage, &entries).await?;
            println!(
                "{} journal entries read, {applied} re-applied, {} already in effect",
                entries.len(),
                entries.len() as u64 - applied
            );
            Ok(())
        }
        Commands::Search {
            command:
                SearchCommands::Reindex {
                    store,
                    meilisearch_url,
                    meilisearch_api_key,
                },
        } => {
            let db_url = resolve_database_url(cli.database_url, false)?;
            let pool = gelyan_core::connect_pool(&db_url, 4).await?;
            let api_key = meilisearch_api_key
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let engine = MeilisearchEngine::new(MeilisearchConfig {
                base_url: meilisearch_url,
                api_key,
            })
            .with_wait_for_tasks(true);
            let report = reindex_search(&pool, &engine, store.as_deref()).await?;
            let rendered =
                serde_json::to_string_pretty(&report).map_err(|err| GelyanError::Internal {
                    message: format!("failed to serialize search reindex report: {err}"),
                })?;
            println!("{rendered}");
            Ok(())
        }
    }
}

/// Delivery and payment methods of the demo server started with the same environment: the reference
/// prices computed with them stay valid when it starts.
fn demo_offers() -> Result<OfferEngine, GelyanError> {
    let env = |name: &str| std::env::var(name).ok();
    // Without a local mock, a demo server never reaches Chronopost.
    let chronopost = ChronopostCarrier::with_defaults()?;
    let chronopost = match env(gelyan_shipping_chronopost::TEST_ORIGIN_ENV) {
        Some(origin) if !origin.trim().is_empty() => {
            chronopost.with_loopback_test_origin(origin.trim())?
        }
        _ => chronopost.with_network_disabled(),
    };
    Ok(OfferEngine::from_parts(
        vec![
            Arc::new(StandardShippingCarrier::with_defaults()),
            Arc::new(MondialRelayCarrier::with_defaults()?),
            Arc::new(chronopost),
        ],
        vec![
            Arc::new(BankTransferProvider::from_env(true, env)?),
            Arc::new(StripePaymentProvider::from_env(true, env)?),
        ],
    ))
}

async fn run_demo(database_url: Option<String>, command: DemoCommands) -> Result<(), GelyanError> {
    match command {
        DemoCommands::CheckPhotos { dir } => {
            let report = gelyan_core::check_demo_photos(&dir).await?;
            print_json(&report)?;
            if report.is_clean() {
                return Ok(());
            }
            Err(GelyanError::Validation {
                code: "demo_photos_incomplete".to_owned(),
                message: format!(
                    "{} missing, {} unexpected, {} unusable: see the report above",
                    report.missing.len(),
                    report.unexpected.len(),
                    report.invalid().len()
                ),
                fields: BTreeMap::new(),
            })
        }
        DemoCommands::PackPhotos {
            dir,
            out,
            allow_missing,
        } => print_json(&gelyan_core::pack_demo_photos(&dir, &out, allow_missing).await?),
        DemoCommands::Install {
            without_photos,
            photos,
            cache_dir,
            check_only,
        } => {
            let photos = match photos {
                Some(path) => gelyan_core::DemoPhotos::Local(path),
                None if without_photos => gelyan_core::DemoPhotos::None,
                None => gelyan_core::DemoPhotos::Download {
                    source: gelyan_core::RELEASED_PHOTO_PACK,
                    cache_dir,
                },
            };
            if check_only {
                return print_json(&gelyan_core::preview_demo_photos(&photos).await?);
            }
            // Past prices and publication dates belong to the owner of the schema.
            let db_url = resolve_database_url(database_url, true)?;
            let pool = gelyan_core::connect_pool(&db_url, 4).await?;
            let media_dir = std::env::var("GELYAN_MEDIA_DIR")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .map_or_else(|| PathBuf::from("var/media"), PathBuf::from);
            let storage = gelyan_core::LocalMediaStorage::new(media_dir);
            let report = gelyan_core::install_demo(
                &pool,
                &storage,
                &photos,
                &demo_offers()?,
                |done, total| {
                    if done % 20 == 0 || done == total {
                        eprintln!("photos: {done}/{total}");
                    }
                },
            )
            .await?;
            print_json(&report)
        }
    }
}

fn print_json(value: &impl serde::Serialize) -> Result<(), GelyanError> {
    let rendered = serde_json::to_string_pretty(value).map_err(|err| GelyanError::Internal {
        message: format!("failed to serialize the report: {err}"),
    })?;
    println!("{rendered}");
    Ok(())
}

fn resolve_admin_password(
    password_flag: Option<String>,
    password_env: Option<String>,
) -> Result<String, GelyanError> {
    if let Some(pw) = password_flag {
        return Ok(pw);
    }
    if let Some(env_name) = password_env {
        return std::env::var(&env_name).map_err(|_| GelyanError::Validation {
            code: "missing_password_env".to_owned(),
            message: format!("environment variable '{env_name}' is not set"),
            fields: BTreeMap::new(),
        });
    }
    if let Ok(pw) = std::env::var("GELYAN_ADMIN_PASSWORD")
        && !pw.is_empty()
    {
        return Ok(pw);
    }

    eprint!("Admin password (min 12 chars): ");
    let _ = io::stderr().flush();
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(|err| GelyanError::Internal {
            message: format!("failed to read admin password from stdin: {err}"),
        })?;
    let trimmed = line.trim_end_matches(['\r', '\n']).to_owned();
    if trimmed.is_empty() {
        return Err(GelyanError::Validation {
            code: "missing_password".to_owned(),
            message: "admin password must be supplied via --password, --password-env, GELYAN_ADMIN_PASSWORD, or stdin".to_owned(),
            fields: BTreeMap::new(),
        });
    }
    Ok(trimmed)
}

fn journal_key() -> Result<gelyan_core::MasterKey, GelyanError> {
    let raw = std::env::var("GELYAN_MASTER_KEY").map_err(|_| GelyanError::Validation {
        code: "missing_master_key".to_owned(),
        message: "GELYAN_MASTER_KEY is required to authenticate the erasure journal".to_owned(),
        fields: std::collections::BTreeMap::new(),
    })?;
    gelyan_core::MasterKey::parse(&raw)
}

fn resolve_database_url(
    override_url: Option<String>,
    prefer_migrator: bool,
) -> Result<String, GelyanError> {
    if let Some(url) = override_url {
        return Ok(url);
    }

    let order: &[&str] = if prefer_migrator {
        &["MIGRATOR_DATABASE_URL", "DATABASE_URL"]
    } else {
        &["DATABASE_URL", "MIGRATOR_DATABASE_URL"]
    };

    for var in order {
        if let Ok(val) = std::env::var(var)
            && !val.trim().is_empty()
        {
            return Ok(val);
        }
    }

    Err(GelyanError::Validation {
        code: "missing_database_url".to_owned(),
        message: "set --database-url, MIGRATOR_DATABASE_URL, or DATABASE_URL".to_owned(),
        fields: Default::default(),
    })
}
