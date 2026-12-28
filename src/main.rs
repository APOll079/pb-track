mod artwork;
mod backfill;
mod backup;
mod bundle;
mod catalog;
mod config;
mod daemon;
mod db;
mod gamelinks;
mod hw;
mod identify;
mod mango;
mod ops;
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
mod sync;
mod stats;
mod telemetry;
mod theme;
mod tar;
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
    /// Download icons, covers, banners and logos into ~/.cache/pb-track/media
    FetchMedia {
        /// Re-download artwork that is already cached
        #[arg(long)]
        force: bool,
        /// Replace missing / low-res art with the largest SteamGridDB image (Steam's 2x store art without a key)
        #[arg(long)]
        hq: bool,
        /// Only this game id (repeatable), e.g. --only steam:620
        #[arg(long = "only", value_name = "ID")]
        only: Vec<String>,
    },
    /// Match games to their Steam app (installed appmanifests, then the Steam store
    /// search with [artwork] remote = true) and fetch store descriptions
    Identify {
        /// Re-check automatic matches and recent misses, re-fetch descriptions (manual choices stay)
        #[arg(long)]
        force: bool,
        /// Only this game id (repeatable), e.g. --only wine:witcher3.exe
        #[arg(long = "only", value_name = "ID")]
        only: Vec<String>,
    },
    /// Write a database snapshot to ~/.local/share/pb-track/backups now
    Backup,
    /// Diagnose detection: Sober log paths and parsed lines, running game candidates
    Doctor,
    /// Export or import a state bundle (database, config, baseline, artwork) as one .tar
    Bundle {
        #[command(subcommand)]
        cmd: BundleCmd,
    },
    /// Run as a server: dashboard + sync receiver, no process scanning
    /// (sets [sync] mode = "receive" unless PB_TRACK_SYNC_MODE says otherwise)
    Server,
    /// Health check for containers: GET /api/homepage on 127.0.0.1:<port>
    /// ([web] port or PB_TRACK_PORT); exit 0 on HTTP 200, else 1. Silent on success.
    Health,
}

#[derive(Subcommand)]
enum BundleCmd {
    /// Write a bundle (default ./pb-track-bundle-YYYYMMDD-HHMMSS.tar)
    Export {
        /// Output file
        #[arg(short, long)]
        out: Option<std::path::PathBuf>,
        /// Leave the artwork cache out
        #[arg(long)]
        no_media: bool,
        /// Keep the sync token and SteamGridDB key in config.toml (they are blanked by default)
        #[arg(long)]
        include_secrets: bool,
    },
    /// Import a bundle: replace this machine's data (default) or merge into it
    Import {
        /// Bundle file
        file: std::path::PathBuf,
        /// Only check the bundle and show what would change
        #[arg(long)]
        dry_run: bool,
        /// Add games and sessions that aren't here yet instead of replacing everything
        #[arg(long)]
        merge: bool,
        /// Don't import config.toml / baseline.json
        #[arg(long)]
        no_config: bool,
        /// Don't import artwork
        #[arg(long)]
        no_media: bool,
        /// Import even while a pb-track daemon is running here, and replace even
        /// when the bundle has fewer sessions than this database
        #[arg(long)]
        force: bool,
    },
}

/// Exit code for `pb-track health`.
fn health() -> i32 {
    let port = config::Config::load_or_create().map(|c| c.web.port).unwrap_or(7842);
    let r = rt().and_then(|rt| {
        rt.block_on(async {
            let c = reqwest::Client::builder().no_proxy().timeout(std::time::Duration::from_secs(5)).build()?;
            let r = c.get(format!("http://127.0.0.1:{port}/api/homepage")).send().await?;
            Ok(r.status().as_u16())
        })
    });
    match r {
        Ok(200) => 0,
        Ok(code) => {
            eprintln!("pb-track health: HTTP {code}");
            1
        }
        Err(e) => {
            eprintln!("pb-track health: {e:#}");
            1
        }
    }
}

fn bundle_cmd(cmd: BundleCmd) -> Result<()> {
    match cmd {
        BundleCmd::Export { out, no_media, include_secrets } => {
            let out = out.unwrap_or_else(|| std::path::PathBuf::from(bundle::default_name()));
            let db = db::Db::open()?;
            let m = bundle::export(&db, bundle::ExportOpts { media: !no_media, include_secrets }, &out)?;
            let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
            println!(
                "Wrote {} ({:.1} MB, schema {}, {} artwork files{}).",
                out.display(),
                size as f64 / 1e6,
                m["schema"],
                m["media_files"],
                if include_secrets { ", secrets included" } else { "" }
            );
            Ok(())
        }
        BundleCmd::Import { file, dry_run, merge, no_config, no_media, force } => {
            let running = state::LiveState::read().is_some_and(|s| !s.mirrored && s.is_live(util::now()));
            if running && !dry_run && !force {
                anyhow::bail!(
                    "a pb-track daemon is running; stop it first (systemctl --user stop pb-track) or pass --force"
                );
            }
            let mut db = db::Db::open()?;
            let opts = bundle::ImportOpts { dry_run, merge, config: !no_config, media: !no_media, force, snapshot: true };
            let r = bundle::import(&mut db, &file, opts)?;
            let side = |k: &str| format!("{} games, {} sessions, {} h", r[k]["games"], r[k]["sessions"], r[k]["hours"]);
            println!("Bundle:  {} (schema {}, {})", side("incoming"), r["manifest"]["schema"], r["manifest"]["created_label"].as_str().unwrap_or("?"));
            println!("Here:    {}", side("current"));
            for w in r["warnings"].as_array().into_iter().flatten() {
                println!("Warning: {}", w.as_str().unwrap_or(""));
            }
            if dry_run {
                println!("Dry run ({}): nothing changed.", r["mode"].as_str().unwrap_or(""));
            } else {
                for a in r["applied"].as_array().into_iter().flatten() {
                    println!("Done:    {}", a.as_str().unwrap_or(""));
                }
                if let Some(b) = r["backup"].as_str() {
                    println!("Previous database saved as {}", backup::backup_dir().join(b).display());
                }
            }
            Ok(())
        }
    }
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

fn fetch_media(force: bool, hq: bool, only: Vec<String>) -> Result<()> {
    let cfg = config::Config::load_or_create()?;
    if hq {
        if let Some(n) = artwork::hq_note(&cfg) {
            println!("{n}.");
        }
    }
    let only: Option<std::collections::HashSet<String>> = (!only.is_empty()).then(|| only.into_iter().collect());
    let opts = artwork::RefreshOpts { force, hq, kinds: None };
    let r = rt()?.block_on(artwork::refresh(&cfg, only.as_ref(), &opts))?;
    let [icons, covers, banners, logos] = media::cached_count();
    println!(
        "{} images downloaded, {} found in local files. Cache now holds {icons} icons, {covers} covers, {banners} banners and {logos} logos in {}.",
        r.downloaded,
        r.local,
        media::media_dir().display()
    );
    if r.kept > 0 {
        println!("{} cached images were already as large as anything found and were kept.", r.kept);
    }
    if !r.failed.is_empty() {
        println!("{} items failed or aren't available yet:", r.failed.len());
        for f in r.failed.iter().take(12) {
            println!("  - {f}");
        }
    }
    Ok(())
}

fn identify(force: bool, only: Vec<String>) -> Result<()> {
    let cfg = config::Config::load_or_create()?;
    if let Some(n) = identify::remote_note(&cfg) {
        println!("{n}.");
    }
    let only: Option<std::collections::HashSet<String>> = (!only.is_empty()).then(|| only.into_iter().collect());
    let rt = rt()?;
    let r = rt.block_on(identify::run(&cfg, only.as_ref(), force))?;
    for (id, name, appid, sname, by) in &r.matched {
        let how = if *by == "local" { "installed Steam app" } else { "Steam store search" };
        println!("  {name} ({id}) -> {sname} (Steam app {appid}, {how})");
    }
    for (id, name) in &r.missed {
        println!("  {name} ({id}): no confident match on Steam");
    }
    println!("{} matched, {} not found, {} descriptions fetched.", r.matched.len(), r.missed.len(), r.described);
    if r.deferred > 0 {
        println!("{} more games are left for the next pass (at most {} store lookups per pass).", r.deferred, identify::SEARCHES_PER_RUN);
    }
    if !r.failed.is_empty() {
        println!("{} lookups failed (retried next pass):", r.failed.len());
        for f in r.failed.iter().take(12) {
            println!("  - {f}");
        }
    }
    if !r.matched.is_empty() {
        let ids: std::collections::HashSet<String> = r.matched.iter().map(|m| m.0.clone()).collect();
        let a = rt.block_on(artwork::refresh(&cfg, Some(&ids), &Default::default()))?;
        if a.downloaded + a.local > 0 {
            println!("Artwork for matched games: {} downloaded, {} from local files.", a.downloaded, a.local);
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
    if matches!(cli.cmd, Cmd::Server) && std::env::var_os("PB_TRACK_SYNC_MODE").is_none() {
        // Still single-threaded: no runtime or other threads exist yet.
        std::env::set_var("PB_TRACK_SYNC_MODE", "receive");
    }
    if !matches!(cli.cmd, Cmd::Daemon | Cmd::Web { .. } | Cmd::Server) {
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
        Cmd::FetchMedia { force, hq, only } => fetch_media(force, hq, only),
        Cmd::Identify { force, only } => identify(force, only),
        Cmd::Backup => db::Db::open().and_then(|db| {
            let cfg = config::Config::load_or_create()?;
            let p = backup::run_now(&db, cfg.backup.keep.max(1))?;
            println!("Snapshot written to {}", p.display());
            Ok(())
        }),
        Cmd::Doctor => ui::doctor(),
        Cmd::Bundle { cmd } => bundle_cmd(cmd),
        Cmd::Server => rt().and_then(|rt| rt.block_on(daemon::run_server())),
        Cmd::Health => std::process::exit(health()),
    };
    if let Err(e) = res {
        eprintln!("pb-track: {e:#}");
        std::process::exit(1);
    }
}
