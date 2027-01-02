//! `mg-render catalog` & `mg-render add` — offline registry of editable Luau blocks
//! (inspired by HyperFrames registry, zero network, zero runtime cost).

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use std::path::PathBuf;

use crate::cli::{AddArgs, CatalogArgs, SCHEMA_VERSION};

use super::{check_no_overwrite, write_file_atomic};

pub(crate) struct CatalogBlock {
    pub(crate) name: &'static str,
    pub(crate) filename: &'static str,
    pub(crate) category: &'static str,
    pub(crate) tags: &'static [&'static str],
    pub(crate) summary: &'static str,
    pub(crate) usage: &'static str,
    pub(crate) source: &'static str,
}

const BLOCKS: &[CatalogBlock] = &[
    CatalogBlock {
        name: "lower-third",
        filename: "lower_third.luau",
        category: "overlay",
        tags: &["overlay", "title", "speaker", "2d", "safe-area"],
        summary: "Slide-in speaker lower-third card scaled with ui:scale() inside title-safe bounds.",
        usage: "local lt = include(\"blocks/lower_third.luau\")\nlt.draw(ui, beat.u, { title = \"Ada Lovelace\", subtitle = \"Analytical Engine\" })",
        source: include_str!("../blocks/lower_third.luau"),
    },
    CatalogBlock {
        name: "kinetic-title",
        filename: "kinetic_title.luau",
        category: "title",
        tags: &["overlay", "title", "kinetic", "intro", "2d"],
        summary: "Staggered eyebrow/heading/kicker reveal with gentle lift and clean fade-out.",
        usage: "local kt = include(\"blocks/kinetic_title.luau\")\nkt.draw(ui, beat.u, { eyebrow = \"V1.0\", heading = \"Launch Day\", kicker = \"Built in Rust\" })",
        source: include_str!("../blocks/kinetic_title.luau"),
    },
    CatalogBlock {
        name: "bar-chart-race",
        filename: "bar_chart_race.luau",
        category: "data",
        tags: &["overlay", "chart", "data", "animation", "2d"],
        summary: "Animated ranked horizontal bar chart interpolating values and order over beat.u.",
        usage: "local chart = include(\"blocks/bar_chart_race.luau\")\nchart.draw(ui, beat.u, { title = \"Speed (fps)\", items = { { label = \"NVENC\", value = 156, color = 0x38bdf8 } } })",
        source: include_str!("../blocks/bar_chart_race.luau"),
    },
    CatalogBlock {
        name: "callout-badge",
        filename: "callout_badge.luau",
        category: "overlay",
        tags: &["overlay", "callout", "annotation", "2d", "diagram"],
        summary: "Leader-line callout annotation positioned in normalized viewport coordinates.",
        usage: "local cb = include(\"blocks/callout_badge.luau\")\ncb.draw(ui, beat.u, { label = \"Sensor\", target = { 0.48, 0.52 }, label_pos = { 0.66, 0.34 } })",
        source: include_str!("../blocks/callout_badge.luau"),
    },
    CatalogBlock {
        name: "progress-timer",
        filename: "progress_timer.luau",
        category: "overlay",
        tags: &["overlay", "progress", "timer", "hud", "2d"],
        summary: "Minimal chapter progress bar and live timecode positioned in the lower safe band.",
        usage: "local pt = include(\"blocks/progress_timer.luau\")\npt.draw(ui, beat, { label = \"Chapter 01\", fg = 0x38bdf8 })",
        source: include_str!("../blocks/progress_timer.luau"),
    },
    CatalogBlock {
        name: "camera-rigs",
        filename: "camera_rigs.luau",
        category: "camera",
        tags: &["3d", "camera", "rig", "motion", "helper"],
        summary: "Pure deterministic 3D camera rigs: push_in, arc_hero, whip_pan, breathing_hold.",
        usage: "local rigs = include(\"blocks/camera_rigs.luau\")\nlocal eye, target, lens = rigs.arc_hero(beat.u, vec(0, 1.2, 0), 7.5, 2.0, -35, 35, 50)",
        source: include_str!("../blocks/camera_rigs.luau"),
    },
];

fn find_block(name: &str) -> Option<&'static CatalogBlock> {
    let norm = name.trim().to_ascii_lowercase().replace('_', "-");
    BLOCKS.iter().find(|b| b.name == norm)
}

#[derive(Serialize)]
struct CatalogEntry<'a> {
    name: &'a str,
    filename: &'a str,
    category: &'a str,
    tags: &'a [&'a str],
    summary: &'a str,
    usage: &'a str,
}

#[derive(Serialize)]
struct CatalogReport<'a> {
    schema_version: u32,
    ok: bool,
    total: usize,
    blocks: Vec<CatalogEntry<'a>>,
}

#[derive(Serialize)]
struct AddReport {
    schema_version: u32,
    ok: bool,
    name: String,
    installed_path: String,
    include_snippet: String,
}

pub(crate) fn cmd_catalog(args: CatalogArgs) -> Result<()> {
    let query_lower = args
        .query
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let tag_lower = args
        .tag
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let mut matched = Vec::new();
    for b in BLOCKS {
        if let Some(ref t) = tag_lower
            && !b.tags.iter().any(|bt| bt.eq_ignore_ascii_case(t))
            && !b.category.eq_ignore_ascii_case(t)
        {
            continue;
        }
        if let Some(ref q) = query_lower {
            let hay = format!(
                "{} {} {} {}",
                b.name,
                b.category,
                b.tags.join(" "),
                b.summary
            )
            .to_ascii_lowercase();
            if !q.split_whitespace().all(|tok| hay.contains(tok)) {
                continue;
            }
        }
        matched.push(CatalogEntry {
            name: b.name,
            filename: b.filename,
            category: b.category,
            tags: b.tags,
            summary: b.summary,
            usage: b.usage,
        });
    }

    let rep = CatalogReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        total: matched.len(),
        blocks: matched,
    };

    if args.json {
        println!("{}", serde_json::to_string_pretty(&rep)?);
    } else if rep.blocks.is_empty() {
        println!("no catalog blocks matched");
    } else {
        for b in &rep.blocks {
            println!(
                "{:<16} [{:<7}] {}  (tags: {})",
                b.name,
                b.category,
                b.summary,
                b.tags.join(", ")
            );
        }
        println!("\nInstall with: mg-render add <name> [--dir blocks]");
    }
    Ok(())
}

pub(crate) fn cmd_add(args: AddArgs) -> Result<()> {
    let block = find_block(&args.name).ok_or_else(|| {
        let names: Vec<&str> = BLOCKS.iter().map(|b| b.name).collect();
        anyhow!(
            "unknown catalog block {:?} (available: {})",
            args.name,
            names.join(", ")
        )
    })?;
    let dest: PathBuf = match args.out {
        Some(p) => p,
        None => args.dir.join(block.filename),
    };
    if dest.as_os_str().is_empty() {
        bail!("invalid destination path for catalog block {}", block.name);
    }
    check_no_overwrite(&[dest.as_path()], args.force)?;
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    write_file_atomic(&dest, |tmp| {
        std::fs::write(tmp, block.source.as_bytes())
            .with_context(|| format!("failed to write {}", dest.display()))
    })?;

    let rel = dest.display().to_string().replace('\\', "/");
    let snippet = block
        .usage
        .replace(&format!("blocks/{}", block.filename), &rel);
    let rep = AddReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        name: block.name.to_string(),
        installed_path: dest.display().to_string(),
        include_snippet: snippet,
    };

    if args.json {
        println!("{}", serde_json::to_string_pretty(&rep)?);
    } else {
        println!("installed block '{}' -> {}", rep.name, rep.installed_path);
        println!("usage:\n{}", rep.include_snippet);
    }
    Ok(())
}
