use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};

use crate::cli::{PresetsArgs, SCHEMA_VERSION};
use crate::postprod::{PostPreset, all_presets, find_preset, search_presets};

use super::{check_no_overwrite, write_file_atomic};

#[derive(Serialize)]
struct PresetSummary {
    name: &'static str,
    category: &'static str,
    pass_count: usize,
    requires_gbuffer: bool,
    requires_history: bool,
    signature: &'static str,
    tags: &'static [&'static str],
}

#[derive(Serialize)]
struct PresetListReport {
    schema_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    query: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    total: usize,
    presets: Vec<PresetSummary>,
}

#[derive(Serialize)]
struct PresetRecipeReport {
    schema_version: u32,
    name: &'static str,
    category: &'static str,
    signature: &'static str,
    optics: &'static str,
    risk: &'static str,
    check: &'static str,
    bypass: &'static str,
    params_doc: &'static [&'static str],
    default_params: Value,
    requires_gbuffer: bool,
    requires_history: bool,
    tags: &'static [&'static str],
    passes: Vec<&'static str>,
    example_command: String,
}

#[derive(Serialize)]
struct PresetExtractReport {
    schema_version: u32,
    ok: bool,
    preset: &'static str,
    out_dir: String,
    files: Vec<String>,
    example_command: String,
}

fn require_preset(name: &str) -> Result<&'static PostPreset> {
    if let Some(p) = find_preset(name) {
        return Ok(p);
    }
    let available: Vec<&str> = all_presets().iter().map(|p| p.name).collect();
    bail!(
        "unknown preset {name:?} (available: {})",
        available.join(", ")
    );
}

fn build_example_cmd(preset: &PostPreset, extracted_dir: Option<&Path>) -> String {
    match extracted_dir {
        Some(dir) => {
            let shader_args = preset
                .passes
                .iter()
                .map(|p| dir.join(p.file_name).display().to_string())
                .collect::<Vec<_>>()
                .join(",");
            format!(
                "mg-render postprod input.mp4 --shader {shader_args} --params {} --draft --out renders/out.mp4",
                dir.join("params.json").display()
            )
        }
        None => {
            if preset.requires_gbuffer() {
                format!(
                    "mg-render render scene.luau --post-preset {} --draft --out renders/out.mp4",
                    preset.name
                )
            } else {
                format!(
                    "mg-render postprod input.mp4 --preset {} --draft --out renders/out.mp4",
                    preset.name
                )
            }
        }
    }
}

pub(crate) fn cmd_presets(args: PresetsArgs) -> Result<()> {
    if let Some(ref name) = args.show {
        let preset = require_preset(name)?;
        let default_params: Value = serde_json::from_str(preset.default_params_json)
            .with_context(|| format!("invalid embedded default params for {}", preset.name))?;
        let rep = PresetRecipeReport {
            schema_version: SCHEMA_VERSION,
            name: preset.name,
            category: preset.category,
            signature: preset.signature,
            optics: preset.optics,
            risk: preset.risk,
            check: preset.check,
            bypass: preset.bypass,
            params_doc: preset.params_doc,
            default_params,
            requires_gbuffer: preset.requires_gbuffer(),
            requires_history: preset.requires_history(),
            tags: preset.tags,
            passes: preset.passes.iter().map(|p| p.file_name).collect(),
            example_command: build_example_cmd(preset, None),
        };
        if args.json {
            println!("{}", serde_json::to_string_pretty(&rep)?);
        } else {
            let mode_tag = match (rep.requires_gbuffer, rep.requires_history) {
                (true, true) => " [render-only, temporal]",
                (true, false) => " [render-only]",
                (false, true) => " [temporal]",
                (false, false) => "",
            };
            println!(
                "{} [{}] ({} pass{}){mode_tag}",
                rep.name,
                rep.category,
                rep.passes.len(),
                if rep.passes.len() == 1 { "" } else { "es" }
            );
            println!("  signature: {}", rep.signature);
            println!("  optics:    {}", rep.optics);
            println!("  risk:      {}", rep.risk);
            println!("  check:     {}", rep.check);
            println!("  bypass:    {}", rep.bypass);
            println!("  passes:    {}", rep.passes.join(" -> "));
            println!("  tags:      {}", rep.tags.join(", "));
            for line in rep.params_doc {
                println!("  param:     {line}");
            }
            println!("  example:   {}", rep.example_command);
        }
        return Ok(());
    }

    if let Some(ref name) = args.extract {
        let preset = require_preset(name)?;
        let out_dir = args
            .out
            .clone()
            .unwrap_or_else(|| PathBuf::from(format!("preset-{}", preset.name)));

        let mut target_paths: Vec<PathBuf> = preset
            .passes
            .iter()
            .map(|p| out_dir.join(p.file_name))
            .collect();
        let params_path = out_dir.join("params.json");
        let recipe_path = out_dir.join("recipe.json");
        target_paths.push(params_path.clone());
        target_paths.push(recipe_path.clone());

        let path_refs: Vec<&Path> = target_paths.iter().map(PathBuf::as_path).collect();
        check_no_overwrite(&path_refs, args.force)?;

        std::fs::create_dir_all(&out_dir)
            .with_context(|| format!("failed to create directory {}", out_dir.display()))?;

        for pass in preset.passes {
            let dest = out_dir.join(pass.file_name);
            write_file_atomic(&dest, |tmp| {
                std::fs::write(tmp, pass.wgsl.as_bytes())
                    .with_context(|| format!("failed to write {}", dest.display()))
            })?;
        }

        let default_params: Value = serde_json::from_str(preset.default_params_json)?;
        let pretty_params = serde_json::to_string_pretty(&default_params)?;
        write_file_atomic(&params_path, |tmp| {
            std::fs::write(tmp, format!("{pretty_params}\n").as_bytes())
                .with_context(|| format!("failed to write {}", params_path.display()))
        })?;

        let example_command = build_example_cmd(preset, Some(&out_dir));
        let recipe = PresetRecipeReport {
            schema_version: SCHEMA_VERSION,
            name: preset.name,
            category: preset.category,
            signature: preset.signature,
            optics: preset.optics,
            risk: preset.risk,
            check: preset.check,
            bypass: preset.bypass,
            params_doc: preset.params_doc,
            default_params,
            requires_gbuffer: preset.requires_gbuffer(),
            requires_history: preset.requires_history(),
            tags: preset.tags,
            passes: preset.passes.iter().map(|p| p.file_name).collect(),
            example_command: example_command.clone(),
        };
        let recipe_json = serde_json::to_string_pretty(&recipe)?;
        write_file_atomic(&recipe_path, |tmp| {
            std::fs::write(tmp, format!("{recipe_json}\n").as_bytes())
                .with_context(|| format!("failed to write {}", recipe_path.display()))
        })?;

        let files: Vec<String> = target_paths
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        let rep = PresetExtractReport {
            schema_version: SCHEMA_VERSION,
            ok: true,
            preset: preset.name,
            out_dir: out_dir.display().to_string(),
            files,
            example_command,
        };
        if args.json {
            println!("{}", serde_json::to_string_pretty(&rep)?);
        } else {
            println!(
                "extracted preset '{}' into {} ({} files)",
                rep.preset,
                rep.out_dir,
                rep.files.len()
            );
            println!("  run: {}", rep.example_command);
        }
        return Ok(());
    }

    let matches = search_presets(args.find.as_deref(), args.tag.as_deref(), args.limit);
    let summaries: Vec<PresetSummary> = matches
        .into_iter()
        .map(|p| PresetSummary {
            name: p.name,
            category: p.category,
            pass_count: p.passes.len(),
            requires_gbuffer: p.requires_gbuffer(),
            requires_history: p.requires_history(),
            signature: p.signature,
            tags: p.tags,
        })
        .collect();
    let rep = PresetListReport {
        schema_version: SCHEMA_VERSION,
        query: args.find,
        tag: args.tag,
        total: summaries.len(),
        presets: summaries,
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&rep)?);
    } else if rep.presets.is_empty() {
        println!("no matching presets found");
    } else {
        for p in &rep.presets {
            let tag = match (p.requires_gbuffer, p.requires_history) {
                (true, true) => " [render-only, temporal]",
                (true, false) => " [render-only]",
                (false, true) => " [temporal]",
                (false, false) => "",
            };
            println!(
                "{:<18} {:<11} {}p{}  {}",
                p.name, p.category, p.pass_count, tag, p.signature
            );
        }
    }
    Ok(())
}
