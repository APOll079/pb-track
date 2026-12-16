mod backfill;
mod backup;
mod catalog;
mod config;
mod daemon;
mod db;
mod hw;
mod mango;
mod media;
mod platform;
mod procscan;
mod report;
mod roblox_api;
mod servers;
mod settings;
mod sober;
mod stores;
mod state;
mod telemetry;
mod theme;
mod tz;
mod ui;
mod util;
mod web;

use anyhow::Result;
use clap::{Parser, Subcommand};

/// Lightweight playtime tracker for Linux games: Roblox (Sober), Wine/Proton
/// launchers (EA, Ubisoft, Battle.net, Lutris, Heroic, Bottles) and more.
#[derive(Parser)]
#[command(name = "pb-track", version, about)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the background watcher and dashboard (used by the systemd user service)
    Daemon,
    /// Show whether the daemon is running and what is being played right now
    Status {
        /// Keep refreshing the live timer every second
        #[arg(short, long)]
        watch: bool,
    },
    /// Playtime totals, recent sessions and Roblox experience breakdown
    Stats {
        /// Only count sessions from the last N days
        #[arg(short, long)]
        days: Option<u32>,
        /// Number of recent sessions to show
        #[arg(short = 'n', long, default_value_t = 15)]
        limit: usize,
        /// Include games you have ignored
        #[arg(short, long)]
        all: bool,
    },
    /// List discovered games; rename or ignore them
    Games {
        /// Rename a game: --alias BF2042.exe "Battlefield 2042"
        #[arg(long, num_args = 2, value_names = ["GAME", "NAME"])]
        alias: Option<Vec<String>>,
        /// Remove a game's alias
        #[arg(long, value_name = "GAME")]
        unalias: Option<String>,
        /// Stop tracking a game / non-game process
        #[arg(long, value_name = "GAME")]
        ignore: Option<String>,
        /// Track a previously ignored game again
        #[arg(long, value_name = "GAME")]
        unignore: Option<String>,
    },
    /// Open the dashboard (served by the daemon, or here if it isn't running)
    Web {
        /// Don't open a browser
        #[arg(long)]
        no_open: bool,
    },
    /// Import a playtime baseline from JSON (default ~/.config/pb-track/baseline.json; safe to re-run)
    ImportBaseline {
        /// Baseline file to read
        path: Option<std::path::PathBuf>,
    },
    /// Write the baseline already in the database to JSON (default ~/.config/pb-track/baseline.json)
    ExportBaseline {
        /// File to write
        path: Option<std::path::PathBuf>,
        /// Overwrite an existing file
        #[arg(long)]
        force: bool,
    },
    /// Rebuild past Roblox sessions from Sober's log files (safe to re-run)
    Backfill,
    /// Download icons and banners into ~/.cache/pb-track/media
    FetchMedia {
        /// Re-download artwork that is already cached
        #[arg(long)]
        force: bool,
    },
    /// Write a database snapshot to ~/.local/share/pb-track/backups now
    Backup,
    /// Diagnose detection: Sober log paths and parsed lines, running game candidates
    Doctor,
}

fn rt() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread().enable_all().build()?)
}

fn import_baseline(path: Option<std::path::PathBuf>) -> Result<()> {
    let explicit = path.is_some();
    let path = path.unwrap_or_else(catalog::default_path);
    let db = db::Db::open()?;
    let existing: i64 = db.baseline_rows()?.iter().map(|r| r.2).sum();
    if !path.exists() {
        if explicit {
            anyhow::bail!("{} does not exist", path.display());
        }
        println!("No baseline file at {} — nothing imported.", path.display());
        if existing > 0 {
            println!("The database keeps its existing baseline ({}).", util::fmt_duration(existing));
            println!("Run `pb-track export-baseline` to write it to that file.");
        }
        return Ok(());
    }
    let f = catalog::load(&path)?;
    let r = catalog::import(&db, &f)?;
    let total: i64 = db.baseline_rows()?.iter().map(|r| r.2).sum();
    println!(
        "Imported {}: {} experiences, {} place ids, {:.1} h from {}.",
        r.source,
        r.experiences,
        r.places,
        r.seconds as f64 / 3600.0,
        path.display()
    );
    println!("Baseline total in database: {:.1} h.", total as f64 / 3600.0);
    Ok(())
}

fn export_baseline(path: Option<std::path::PathBuf>, force: bool) -> Result<()> {
    let path = path.unwrap_or_else(catalog::default_path);
    if path.exists() && !force {
        anyhow::bail!("{} already exists (use --force to overwrite)", path.display());
    }
    let db = db::Db::open()?;
    let f = catalog::export(&db, catalog::BASELINE_SOURCE)?;
    if f.experiences.is_empty() {
        println!("No baseline rows in the database; nothing written.");
        return Ok(());
    }
    let secs: i64 = db.baseline_rows()?.iter().filter(|r| r.1 == catalog::BASELINE_SOURCE).map(|r| r.2).sum();
    catalog::write(&path, &f)?;
    println!("Wrote {} experiences ({:.1} h) to {}.", f.experiences.len(), secs as f64 / 3600.0, path.display());
    Ok(())
}

fn backfill() -> Result<()> {
    let cfg = config::Config::load_or_create()?;
    let dirs: Vec<String> = cfg.sober_log_dirs().iter().map(|d| d.display().to_string()).collect();
    println!("Scanning Sober logs in: {}", dirs.join(", "));
    let r = rt()?.block_on(backfill::run(&cfg))?;
    println!(
        "{} log files, {} timestamped lines, {} sessions found → {} added ({}), {} skipped as already recorded.",
        r.files,
        r.stamped_lines,
        r.found,
        r.inserted,
        util::fmt_duration(r.inserted_secs),
        util::fmt_duration(r.skipped_overlap_secs)
    );
    if r.resolved > 0 || !r.unresolved.is_empty() {
        println!("Resolved {} experience names; {} unresolved (shown as \"Place <id>\").", r.resolved, r.unresolved.len());
    }
    if r.files > 0 && r.stamped_lines == 0 {
        println!("No timestamps were recognised. Run `pb-track doctor` and share a few log lines so the parser can be adapted.");
    }
    Ok(())
}

fn fetch_media(force: bool) -> Result<()> {
    let cfg = config::Config::load_or_create()?;
    let r = rt()?.block_on(media::refresh_with(&cfg, force))?;
    let (icons, banners) = media::cached_count();
    println!("Downloaded {} images. Cache now holds {icons} icons and {banners} banners in {}.", r.downloaded, media::media_dir().display());
    if !r.failed.is_empty() {
        println!("{} items failed or aren't available yet:", r.failed.len());
        for f in r.failed.iter().take(12) {
            println!("  - {f}");
        }
    }
    Ok(())
}

fn open_browser(url: &str) {
    let _ = std::process::Command::new("xdg-open")
        .arg(url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

fn web(no_open: bool) -> Result<()> {
    let cfg = config::Config::load_or_create()?;
    let url = web::url(&cfg);
    rt()?.block_on(async {
        if web::is_up(&cfg).await {
            println!("Dashboard: {url}  (served by the pb-track daemon)");
            if !no_open {
                open_browser(&url);
            }
            return Ok(());
        }
        let u = web::spawn(&cfg).await?;
        println!("Dashboard: {u}  (the daemon isn't running; serving it here, Ctrl+C to stop)");
        if !no_open {
            open_browser(&u);
        }
        tokio::signal::ctrl_c().await?;
        Ok(())
    })
}

fn main() {
    let cli = Cli::parse();
    if !matches!(cli.cmd, Cmd::Daemon | Cmd::Web { .. }) {
        // Behave like a normal CLI when piped into `head` etc.
        unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    }
    let res = match cli.cmd {
        Cmd::Daemon => rt().and_then(|rt| rt.block_on(daemon::run())),
        Cmd::Status { watch } => ui::status(watch),
        Cmd::Stats { days, limit, all } => ui::stats(days, limit, all),
        Cmd::Games { alias, unalias, ignore, unignore } => ui::games(ui::GameEdits { alias, unalias, ignore, unignore }),
        Cmd::Web { no_open } => web(no_open),
        Cmd::ImportBaseline { path } => import_baseline(path),
        Cmd::ExportBaseline { path, force } => export_baseline(path, force),
        Cmd::Backfill => backfill(),
        Cmd::FetchMedia { force } => fetch_media(force),
        Cmd::Backup => db::Db::open().and_then(|db| {
            let cfg = config::Config::load_or_create()?;
            let p = backup::run_now(&db, cfg.backup.keep.max(1))?;
            println!("Snapshot written to {}", p.display());
            Ok(())
        }),
        Cmd::Doctor => ui::doctor(),
    };
    if let Err(e) = res {
        eprintln!("pb-track: {e:#}");
        std::process::exit(1);
    }
}
