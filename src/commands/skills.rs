//! `mg-render skills` — install embedded AI agent skills directly from the single binary (no Node/npx).

use anyhow::{Context, Result};
use serde::Serialize;
use std::path::PathBuf;

use crate::cli::{SCHEMA_VERSION, SkillsArgs};

use super::{check_no_overwrite, write_file_atomic};

const EMBEDDED_SKILLS: &[(&str, &str)] = &[
    ("mg-render/SKILL.md", include_str!("../../skill/SKILL.md")),
    (
        "mg-render/references/luau-api.md",
        include_str!("../../skill/references/luau-api.md"),
    ),
    (
        "mg-render/references/workflow.md",
        include_str!("../../skill/references/workflow.md"),
    ),
    (
        "mg-camera-continuity/SKILL.md",
        include_str!("../../skills/mg-camera-continuity/SKILL.md"),
    ),
    (
        "mg-geometry-safety/SKILL.md",
        include_str!("../../skills/mg-geometry-safety/SKILL.md"),
    ),
    (
        "mg-lookdev-postprod/SKILL.md",
        include_str!("../../skills/mg-lookdev-postprod/SKILL.md"),
    ),
    (
        "mg-scene-qa/SKILL.md",
        include_str!("../../skills/mg-scene-qa/SKILL.md"),
    ),
];

/// Topic names served on demand by `mg-render mcp` `inspect(topic=...)`.
pub(crate) const SKILL_TOPICS: &[&str] = &[
    "overview",
    "luau-api",
    "workflow",
    "camera-continuity",
    "geometry-safety",
    "lookdev-postprod",
    "scene-qa",
];

/// Look up an embedded skill or reference markdown document by topic name.
pub(crate) fn lookup_skill_doc(topic: &str) -> Option<&'static str> {
    let key = match topic.trim().to_ascii_lowercase().as_str() {
        "overview" | "skill" | "mg-render" => "mg-render/SKILL.md",
        "luau-api" | "luau" | "api" => "mg-render/references/luau-api.md",
        "workflow" => "mg-render/references/workflow.md",
        "camera-continuity" | "camera" | "mg-camera-continuity" => "mg-camera-continuity/SKILL.md",
        "geometry-safety" | "geometry" | "mg-geometry-safety" => "mg-geometry-safety/SKILL.md",
        "lookdev-postprod" | "lookdev" | "postprod" | "mg-lookdev-postprod" => {
            "mg-lookdev-postprod/SKILL.md"
        }
        "scene-qa" | "qa" | "mg-scene-qa" => "mg-scene-qa/SKILL.md",
        _ => return None,
    };
    EMBEDDED_SKILLS
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, body)| *body)
}

#[derive(Serialize)]
struct SkillsInstallReport {
    schema_version: u32,
    ok: bool,
    target: String,
    installed_files: Vec<String>,
}

pub(crate) fn cmd_skills(args: SkillsArgs) -> Result<()> {
    let dests: Vec<PathBuf> = EMBEDDED_SKILLS
        .iter()
        .map(|(rel, _)| args.target.join(rel))
        .collect();
    let refs: Vec<&std::path::Path> = dests.iter().map(PathBuf::as_path).collect();
    check_no_overwrite(&refs, args.force)?;

    let mut installed_files = Vec::with_capacity(EMBEDDED_SKILLS.len());
    for (dest, (_, contents)) in dests.iter().zip(EMBEDDED_SKILLS.iter()) {
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        write_file_atomic(dest, |tmp| {
            std::fs::write(tmp, contents.as_bytes())
                .with_context(|| format!("failed to write {}", dest.display()))
        })?;
        installed_files.push(dest.display().to_string());
    }

    let rep = SkillsInstallReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        target: args.target.display().to_string(),
        installed_files,
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&rep)?);
    } else {
        println!(
            "installed {} skill files into {}",
            rep.installed_files.len(),
            rep.target
        );
    }
    Ok(())
}
