//! Terminal output for `status`, `stats`, `games` and `doctor`.

use anyhow::{bail, Result};
use comfy_table::{presets::UTF8_FULL_CONDENSED, Cell, CellAlignment, ContentArrangement, Table};
use std::io::Write;

use crate::config::{self, config_path, Config};
use crate::db::{db_path, Db};
use crate::procscan::{self, Scanner};
use crate::sober;
use crate::state::LiveState;
use crate::report::{self, Model};
use crate::util::{fmt_ago, fmt_clock, fmt_duration, now};

fn table(headers: &[&str]) -> Table {
    let mut t = Table::new();
    t.load_style(UTF8_FULL_CONDENSED.with_rounded_corners())
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(headers.iter().map(Cell::new));
    t
}

fn right(t: &mut Table, cols: &[usize]) {
    for &c in cols {
        if let Some(col) = t.column_mut(c) {
            col.set_cell_alignment(CellAlignment::Right);
        }
    }
}

fn systemd_state() -> Option<String> {
    let out = std::process::Command::new("systemctl")
        .args(["--user", "is-active", "pb-track.service"])
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

// ---------------- status ----------------

fn render_status(systemd: &Option<String>) -> String {
    let now = now();
    let mut o = String::new();
    let state = LiveState::read();
    let live = state.as_ref().filter(|s| s.is_live(now));
    let sd = systemd.as_deref().unwrap_or("unknown");
    match live {
        Some(s) => o += &format!(
            "● pb-track daemon: active  (pid {}, up {}, systemd: {sd})\n",
            s.pid,
            fmt_duration(now - s.started_at)
        ),
        None => o += &format!(
            "○ pb-track daemon: NOT running  (systemd: {sd})\n  start it with: systemctl --user enable --now pb-track.service\n"
        ),
    }
    let Some(s) = live else { return o };
    if let Some(u) = &s.web_url {
        o += &format!("  dashboard: {u}\n");
    }
    if s.games.is_empty() {
        o += "\n  Nothing being tracked right now.\n";
    } else {
        o += "\n  Now playing:\n";
        let w = s.games.iter().map(|g| g.name.chars().count()).max().unwrap_or(10).max(10);
        for g in &s.games {
            let src = if g.launcher.is_empty() { g.kind.clone() } else { report::launcher_label(&g.launcher).to_string() };
            o += &format!("    ▶ {:<w$}  {}   [{}]\n", g.name, fmt_clock(now - g.started_at), src);
            if g.key == "roblox" {
                match &s.roblox {
                    Some(e) => {
                        let name = e.name.clone().unwrap_or_else(|| format!("Place {}", e.place_id));
                        o += &format!(
                            "      └─ {}  {}   place {}\n",
                            name,
                            fmt_clock(now - e.started_at),
                            e.place_id
                        );
                    }
                    None => match s.roblox_menu_since {
                        Some(t) => o += &format!("      └─ back in the Sober menu for {}\n", fmt_clock(now - t)),
                        None => o += "      └─ in the Sober menu (no experience joined)\n",
                    },
                }
            }
        }
    }
    o
}

pub fn status(watch: bool) -> Result<()> {
    let systemd = systemd_state();
    if !watch {
        print!("{}", render_status(&systemd));
        return Ok(());
    }
    let mut out = std::io::stdout();
    loop {
        let text = render_status(&systemd);
        // Clear screen, home cursor, redraw.
        write!(out, "\x1b[2J\x1b[H{text}\n  (Ctrl+C to exit)\n")?;
        out.flush()?;
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

// ---------------- stats ----------------

pub fn stats(days: Option<u32>, limit: usize, all: bool) -> Result<()> {
    let cfg = Config::load_or_create()?;
    let db = Db::open()?;
    let m = Model::load(&db, &cfg)?;
    let since = days.map(|d| now() - d as i64 * 86400).unwrap_or(0);
    let period = days.map(|d| format!(" (last {d} days)")).unwrap_or_default();
    let in_period = |s: &&report::Sess| s.end >= since;

    // Totals per game in the period (baseline counts only for all-time views).
    let mut per: std::collections::HashMap<String, (i64, i64, i64)> = Default::default();
    for s in m.sessions.iter().filter(in_period) {
        let e = per.entry(s.game.clone()).or_default();
        e.0 += s.end - s.start;
        e.1 += 1;
        e.2 = e.2.max(s.end);
    }
    if days.is_none() {
        for (g, secs) in &m.baseline {
            per.entry(g.clone()).or_default().0 += secs;
        }
    }
    let mut rows: Vec<(&report::Entry, (i64, i64, i64))> = m
        .entries
        .iter()
        .filter(|e| all || m.visible(e))
        .filter_map(|e| per.get(&e.id).map(|v| (e, *v)))
        .filter(|(_, v)| v.0 > 0)
        .collect();
    rows.sort_by_key(|(_, v)| -v.0);
    let grand: i64 = rows.iter().map(|(_, v)| v.0).sum();

    println!("\n  Total playtime by game{period}");
    let totals = m.totals();
    let mut t = table(&["Game", "Playtime", "Sessions", "First played", "Last played", "Source"]);
    for (e, (secs, n, last)) in rows.iter().take(40) {
        let tt = totals.get(&e.id).cloned().unwrap_or_default();
        t.add_row(vec![
            Cell::new(&e.name),
            Cell::new(fmt_duration(*secs)),
            Cell::new(n),
            Cell::new(report::first_played_label(m.tz, tt.first_played, tt.baseline, now())),
            Cell::new(if *last > 0 { fmt_ago(*last) } else { "baseline only".into() }),
            Cell::new(report::launcher_label(&e.launcher)),
        ]);
    }
    if rows.is_empty() {
        t.add_row(vec!["(no sessions yet)", "", "", "", "", ""]);
    } else {
        t.add_row(vec![Cell::new("TOTAL"), Cell::new(fmt_duration(grand)), Cell::new(""), Cell::new(""), Cell::new(""), Cell::new("")]);
    }
    right(&mut t, &[1, 2]);
    println!("{t}");

    println!("\n  Recent sessions ({})", m.tz.name());
    let mut t = table(&["Game", "When", "Duration", "Source"]);
    let mut shown = 0;
    for s in m.sessions.iter().filter(in_period) {
        if !all && !m.entry(&s.game).is_some_and(|e| m.visible(e)) {
            continue;
        }
        let e = m.entry(&s.game).unwrap();
        let (range, date) = crate::tz::session_label(m.tz, s.start, s.end, m.now);
        let name = if e.kind == "roblox" { format!("Roblox › {}", e.name) } else { e.name.clone() };
        let dur = if s.open { format!("{} ▶", fmt_duration(s.end - s.start)) } else { fmt_duration(s.end - s.start) };
        t.add_row(vec![Cell::new(name), Cell::new(format!("{range}, {date}")), Cell::new(dur), Cell::new(&s.source)]);
        shown += 1;
        if shown >= limit {
            break;
        }
    }
    if shown == 0 {
        t.add_row(vec!["(none)", "", "", ""]);
    }
    right(&mut t, &[2]);
    println!("{t}");

    let exps: Vec<_> = rows.iter().filter(|(e, _)| e.kind == "roblox").collect();
    if !exps.is_empty() {
        let in_game: i64 = exps.iter().map(|(_, v)| v.0).sum();
        println!("\n  Roblox experiences{period}  —  {}", fmt_duration(in_game));
        let mut t = table(&["Experience", "Playtime", "Sessions", "Roblox link"]);
        for (e, (secs, n, _)) in &exps {
            t.add_row(vec![
                Cell::new(&e.name),
                Cell::new(fmt_duration(*secs)),
                Cell::new(n),
                Cell::new(e.roblox_url.clone().unwrap_or_default()),
            ]);
        }
        right(&mut t, &[1, 2]);
        println!("{t}");
    }
    let s = m.summary();
    println!(
        "\n  Baseline {}  ·  tracked {}  ·  streak {} days (best {})  ·  dashboard {}\n",
        fmt_duration(s["baseline_secs"].as_i64().unwrap_or(0)),
        fmt_duration(s["tracked_secs"].as_i64().unwrap_or(0)),
        s["streak_current"],
        s["streak_longest"],
        crate::web::url(&cfg)
    );
    Ok(())
}

// ---------------- games ----------------

pub struct GameEdits {
    pub alias: Option<Vec<String>>,
    pub unalias: Option<String>,
    pub ignore: Option<String>,
    pub unignore: Option<String>,
}

/// Find a discovered executable by key, raw exe name, stem or display name.
fn resolve_game(db: &Db, cfg: &Config, query: &str) -> Result<Option<(String, String)>> {
    let q = query.to_lowercase();
    let games = db.app_games()?;
    let hits: Vec<_> = games
        .iter()
        .filter(|g| {
            g.key.to_lowercase() == q
                || g.raw_name.to_lowercase() == q
                || crate::util::stem(&g.raw_name).to_lowercase() == q
                || cfg.display_name(&g.key, &g.raw_name).to_lowercase() == q
        })
        .collect();
    match hits.len() {
        0 => Ok(None),
        1 => Ok(Some((hits[0].key.clone(), hits[0].raw_name.clone()))),
        _ => bail!(
            "\"{query}\" matches several games: {}. Use the key instead.",
            hits.iter().map(|g| g.key.as_str()).collect::<Vec<_>>().join(", ")
        ),
    }
}

pub fn games(edits: GameEdits) -> Result<()> {
    let db = Db::open()?;
    let mut cfg = Config::load_or_create()?;
    let mut changed = false;

    if let Some(v) = &edits.alias {
        let (game, name) = (&v[0], &v[1]);
        let raw = match resolve_game(&db, &cfg, game)? {
            Some((_, raw)) => raw,
            None => {
                eprintln!("note: \"{game}\" hasn't been seen yet; alias saved anyway.");
                game.clone()
            }
        };
        config::set_alias(&raw, name)?;
        println!("Alias set: {raw} → {name}");
        changed = true;
    }
    if let Some(game) = &edits.unalias {
        let mut cands = vec![game.clone()];
        if let Some((k, raw)) = resolve_game(&db, &cfg, game)? {
            cands.extend([k, raw.clone(), crate::util::stem(&raw)]);
        }
        if config::remove_alias(&cands)? {
            println!("Alias removed for {game}");
        } else {
            println!("No alias found for {game}");
        }
        changed = true;
    }
    if let Some(game) = &edits.ignore {
        let raw = match resolve_game(&db, &cfg, game)? {
            Some((_, raw)) => raw,
            None => {
                eprintln!("note: \"{game}\" hasn't been seen yet; ignore rule saved anyway.");
                game.clone()
            }
        };
        if config::add_ignore(&raw)? {
            println!("Ignoring {raw} (its existing history is hidden from stats; use --all to show it)");
        } else {
            println!("{raw} is already ignored");
        }
        changed = true;
    }
    if let Some(game) = &edits.unignore {
        let mut cands = vec![game.clone()];
        if let Some((k, raw)) = resolve_game(&db, &cfg, game)? {
            cands.extend([k, raw.clone(), crate::util::stem(&raw)]);
        }
        if config::remove_ignore(&cands)? {
            println!("No longer ignoring {game}");
        } else {
            println!("{game} was not in the ignore list (built-in ignores can be disabled with use_builtin_ignores = false)");
        }
        changed = true;
    }
    if changed {
        cfg = Config::load_or_create()?;
        println!("(the daemon picks up config changes within one poll interval)\n");
    }

    let m = Model::load(&db, &cfg)?;
    let totals = m.totals();
    let mut t = table(&["Name", "Executable / key", "Source", "Playtime", "Flags"]);
    let mut n = 0;
    for e in m.entries.iter().filter(|e| e.kind == "app") {
        let tt = totals.get(&e.id).cloned().unwrap_or_default();
        let mut flags = vec![];
        if cfg.alias(&e.id, e.raw_name.as_deref().unwrap_or("")).is_some() {
            flags.push("aliased".to_string());
        }
        if e.ignored {
            flags.push("IGNORED".into());
        }
        if !e.merged_from.is_empty() {
            flags.push(format!("merged ← {}", e.merged_from.join(", ")));
        }
        let src = match &e.runner {
            Some(r) => format!("{} · {r}", report::launcher_label(&e.launcher)),
            None => report::launcher_label(&e.launcher).to_string(),
        };
        t.add_row(vec![
            Cell::new(&e.name),
            Cell::new(format!("{}\n{}", e.raw_name.as_deref().unwrap_or(""), e.id)),
            Cell::new(src),
            Cell::new(fmt_duration(tt.tracked)),
            Cell::new(flags.join(", ")),
        ]);
        n += 1;
    }
    if n == 0 {
        t.add_row(vec!["(no executables discovered yet)", "", "", "", ""]);
    }
    right(&mut t, &[3]);
    println!("{t}");
    let rbx = m.entries.iter().filter(|e| e.kind == "roblox").count();
    println!("  + {rbx} Roblox experiences (see `pb-track stats` or the dashboard)");
    if edits.alias.is_none() && edits.ignore.is_none() {
        println!("  Rename:  pb-track games --alias BF2042.exe \"Battlefield 2042\"");
        println!("  Ignore:  pb-track games --ignore SomeTool.exe     (undo: --unignore / --unalias)");
    }
    Ok(())
}

// ---------------- doctor ----------------

pub fn doctor() -> Result<()> {
    let cfg = Config::load_or_create()?;
    println!("config:   {}", config_path().display());
    println!("database: {}", db_path().display());
    println!("state:    {}", crate::state::state_path().display());
    println!("systemd:  {}", systemd_state().unwrap_or_else(|| "unknown".into()));

    println!("\n== Sober log directories ==");
    let dirs = cfg.sober_log_dirs();
    for d in &dirs {
        let n = std::fs::read_dir(d)
            .map(|rd| rd.flatten().filter(|e| sober::is_log_file(&e.path())).count())
            .ok();
        match n {
            Some(n) => println!("  ✔ {}  ({n} log files)", d.display()),
            None => println!("  ✘ {}  (missing)", d.display()),
        }
    }
    let sober_root = crate::util::home_dir().join(".var/app/org.vinegarhq.Sober");
    if sober_root.is_dir() && dirs.iter().all(|d| !d.is_dir()) {
        println!("  Sober is installed but no known log dir exists. Log-like files found:");
        find_logs(&sober_root, 0);
    }
    match sober::newest_log(&dirs) {
        Some(p) => {
            println!("\n  newest log: {}", p.display());
            let text = std::fs::read(&p).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
            let hits: Vec<(&str, sober::LogEvent)> =
                text.lines().filter_map(|l| sober::parse_line(l).map(|e| (l, e))).collect();
            println!("  {} lines, {} join/leave events recognised. Last ones:", text.lines().count(), hits.len());
            for (l, e) in hits.iter().rev().take(8).rev() {
                let l: String = l.chars().take(140).collect();
                println!("    {e:?}\n      {l}");
            }
            if hits.is_empty() {
                println!("  No join lines recognised. Lines mentioning 'place' for reference:");
                for l in text.lines().filter(|l| l.to_lowercase().contains("place")).take(10) {
                    println!("      {}", l.chars().take(160).collect::<String>());
                }
            }
        }
        None => println!("\n  no Sober log files found yet"),
    }

    println!("\n== Game candidates running now ==");
    let mut sc = Scanner::new();
    let raw = sc.raw_scan(&cfg);
    if raw.is_empty() {
        println!("  (none)");
    }
    for d in raw {
        let verdict = procscan::filter_reason(&cfg, &d).unwrap_or("TRACKED");
        println!(
            "  pid {:<7} {:<28} {:<8} {}\n              {}",
            d.pid,
            d.raw_name,
            d.kind.as_str(),
            verdict,
            procscan::redact(&d.exe_path)
        );
    }
    Ok(())
}

fn find_logs(dir: &std::path::Path, depth: usize) {
    if depth > 5 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            find_logs(&p, depth + 1);
        } else if sober::is_log_file(&p) {
            println!("    {}", p.display());
        }
    }
}
