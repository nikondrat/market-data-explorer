//! Load/save project directory: project.toml + blocks/*.sql | .lua | .toml

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectMeta {
    pub name: String,
    pub data_source_path: PathBuf,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

/// Quant block persisted in project TOML (historical / optional).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QuantBlock {
    #[serde(default)]
    pub hypothesis: Option<String>,
    #[serde(default)]
    pub what_i_see: Option<String>,
    #[serde(default)]
    pub next_query: Option<String>,
    #[serde(default)]
    pub next_queries: Vec<String>,
    #[serde(default)]
    pub risks: Option<String>,
    #[serde(default)]
    pub signal: Option<String>,
    #[serde(default)]
    pub what_next: Option<String>,
    #[serde(default)]
    pub full_response: Option<String>,
}

/// One entry in summary chain (query + summary; optional full_md for last).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SummaryEntry {
    pub query: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_md: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectBlocks {
    pub ideas: Vec<String>,
    #[serde(default)]
    pub quant: QuantBlock,
    #[serde(default)]
    pub summary_history: Vec<SummaryEntry>,
    pub query_sql: String,
    pub strategy_lua: String,
}

/// TOML file format for project.toml: [project] section.
#[derive(Debug, Serialize, Deserialize)]
struct ProjectToml {
    project: ProjectMetaToml,
}

#[derive(Debug, Serialize, Deserialize)]
struct ProjectMetaToml {
    name: String,
    data_source_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    updated_at: Option<String>,
}

/// ideas.toml: ideas = ["...", ...]
#[derive(Debug, Serialize, Deserialize)]
struct IdeasToml {
    pub ideas: Vec<String>,
}

/// summary_history.toml: { entries: [ { query, summary, full_md? }, ... ] }
#[derive(Debug, Serialize, Deserialize)]
struct SummaryHistoryToml {
    #[serde(default)]
    pub entries: Vec<SummaryEntry>,
}

/// Save a single summary step to blocks/summary_<step>.toml (step is 1-based).
/// Called on each summary generation so every step persists immediately.
pub fn save_summary_step(root: &Path, step: usize, entry: &SummaryEntry) -> anyhow::Result<()> {
    let blocks_dir = root.join("blocks");
    std::fs::create_dir_all(&blocks_dir)?;
    let path = blocks_dir.join(format!("summary_{}.toml", step));
    std::fs::write(&path, toml::to_string_pretty(entry)?)?;
    Ok(())
}

/// Returns next 1-based step number for files matching prefix_<N>suffix in blocks dir.
pub fn next_step(root: &Path, prefix: &str, suffix: &str) -> usize {
    next_step_number(&root.join("blocks"), prefix, suffix)
}

fn next_step_number(blocks_dir: &Path, prefix: &str, suffix: &str) -> usize {
    let Ok(rd) = std::fs::read_dir(blocks_dir) else {
        return 1;
    };
    let max = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter_map(|p| {
            let name = p.file_name()?.to_str()?;
            if name.starts_with(prefix) && name.ends_with(suffix) {
                let mid = &name[prefix.len()..name.len() - suffix.len()];
                mid.parse::<u32>().ok()
            } else {
                None
            }
        })
        .max()
        .unwrap_or(0);
    (max as usize) + 1
}

/// Save SQL generation to blocks/query_<step>.sql.
pub fn save_query_step(root: &Path, step: usize, sql: &str) -> anyhow::Result<()> {
    let blocks_dir = root.join("blocks");
    std::fs::create_dir_all(&blocks_dir)?;
    std::fs::write(blocks_dir.join(format!("query_{}.sql", step)), sql)?;
    Ok(())
}

/// Save ideas generation to blocks/ideas_<step>.toml.
pub fn save_ideas_step(root: &Path, step: usize, ideas: &[String]) -> anyhow::Result<()> {
    let blocks_dir = root.join("blocks");
    std::fs::create_dir_all(&blocks_dir)?;
    let file = IdeasToml {
        ideas: ideas.to_vec(),
    };
    std::fs::write(
        blocks_dir.join(format!("ideas_{}.toml", step)),
        toml::to_string_pretty(&file)?,
    )?;
    Ok(())
}

/// Save Quant response to blocks/quant_<step>.toml.
pub fn save_quant_step(root: &Path, step: usize, quant: &QuantBlock) -> anyhow::Result<()> {
    let blocks_dir = root.join("blocks");
    std::fs::create_dir_all(&blocks_dir)?;
    std::fs::write(
        blocks_dir.join(format!("quant_{}.toml", step)),
        toml::to_string_pretty(quant)?,
    )?;
    Ok(())
}

/// Save Lua strategy generation to blocks/strategy_<step>.lua.
pub fn save_strategy_step(root: &Path, step: usize, lua: &str) -> anyhow::Result<()> {
    let blocks_dir = root.join("blocks");
    std::fs::create_dir_all(&blocks_dir)?;
    std::fs::write(blocks_dir.join(format!("strategy_{}.lua", step)), lua)?;
    Ok(())
}

/// Load latest content from step files (prefix_N.suffix); falls back to single file if no steps.
fn load_latest_step_file(
    blocks_dir: &Path,
    prefix: &str,
    suffix: &str,
    single_path: &Path,
) -> String {
    let Ok(rd) = std::fs::read_dir(blocks_dir) else {
        return std::fs::read_to_string(single_path).unwrap_or_default();
    };
    let mut steps: Vec<(u32, PathBuf)> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter_map(|p| {
            let name = p.file_name()?.to_str()?;
            if name.starts_with(prefix) && name.ends_with(suffix) {
                let mid = &name[prefix.len()..name.len() - suffix.len()];
                mid.parse::<u32>().ok().map(|n| (n, p))
            } else {
                None
            }
        })
        .collect();
    if steps.is_empty() {
        return std::fs::read_to_string(single_path).unwrap_or_default();
    }
    steps.sort_by_key(|(n, _)| *n);
    let (_, path) = steps.last().unwrap();
    std::fs::read_to_string(path).unwrap_or_default()
}

/// Load latest ideas from ideas_N.toml; falls back to ideas.toml.
fn load_latest_ideas(blocks_dir: &Path) -> Vec<String> {
    let single = blocks_dir.join("ideas.toml");
    let Ok(rd) = std::fs::read_dir(blocks_dir) else {
        return load_ideas_from_path(&single);
    };
    let mut steps: Vec<(u32, PathBuf)> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter_map(|p| {
            let name = p.file_name()?.to_str()?;
            if name.starts_with("ideas_") && name.ends_with(".toml") {
                let mid = name.strip_prefix("ideas_")?.strip_suffix(".toml")?;
                mid.parse::<u32>().ok().map(|n| (n, p))
            } else {
                None
            }
        })
        .collect();
    if steps.is_empty() {
        return load_ideas_from_path(&single);
    }
    steps.sort_by_key(|(n, _)| *n);
    let (_, path) = steps.last().unwrap();
    load_ideas_from_path(path)
}

fn load_ideas_from_path(path: &Path) -> Vec<String> {
    if !path.exists() {
        return Vec::new();
    }
    let data = std::fs::read_to_string(path).unwrap_or_default();
    toml::from_str::<IdeasToml>(&data)
        .map(|f| f.ideas)
        .unwrap_or_default()
}

/// Load latest QuantBlock from quant_N.toml; falls back to quant.toml.
fn load_latest_quant(blocks_dir: &Path) -> QuantBlock {
    let single = blocks_dir.join("quant.toml");
    let Ok(rd) = std::fs::read_dir(blocks_dir) else {
        return load_quant_from_path(&single);
    };
    let mut steps: Vec<(u32, PathBuf)> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter_map(|p| {
            let name = p.file_name()?.to_str()?;
            if name.starts_with("quant_") && name.ends_with(".toml") {
                let mid = name.strip_prefix("quant_")?.strip_suffix(".toml")?;
                mid.parse::<u32>().ok().map(|n| (n, p))
            } else {
                None
            }
        })
        .collect();
    if steps.is_empty() {
        return load_quant_from_path(&single);
    }
    steps.sort_by_key(|(n, _)| *n);
    let (_, path) = steps.last().unwrap();
    load_quant_from_path(path)
}

fn load_quant_from_path(path: &Path) -> QuantBlock {
    if !path.exists() {
        return QuantBlock::default();
    }
    let data = std::fs::read_to_string(path).unwrap_or_default();
    toml::from_str::<QuantBlock>(&data).unwrap_or_default()
}

/// Load summary chain from blocks/summary_1.toml, summary_2.toml, ... (sorted by step number).
/// Returns empty vec if no step files or on error.
fn load_summary_chain_from_blocks(blocks_dir: &Path) -> Vec<SummaryEntry> {
    let Ok(rd) = std::fs::read_dir(blocks_dir) else {
        return Vec::new();
    };
    let mut steps: Vec<(u32, PathBuf)> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with("summary_") && n.ends_with(".toml"))
                .unwrap_or(false)
        })
        .filter_map(|p| {
            let stem = p.file_stem()?;
            let num = stem.to_str()?.strip_prefix("summary_")?;
            num.parse::<u32>().ok().map(|n| (n, p))
        })
        .collect();
    steps.sort_by_key(|(n, _)| *n);
    let mut out = Vec::with_capacity(steps.len());
    for (_, path) in steps {
        if let Ok(data) = std::fs::read_to_string(&path) {
            if let Ok(entry) = toml::from_str::<SummaryEntry>(&data) {
                out.push(entry);
            }
        }
    }
    out
}

pub fn load_project(root: &Path) -> anyhow::Result<(ProjectMeta, ProjectBlocks)> {
    let project_toml_path = root.join("project.toml");
    let data = std::fs::read_to_string(&project_toml_path)
        .map_err(|e| anyhow::anyhow!("Failed to read project.toml: {}", e))?;
    let file: ProjectToml =
        toml::from_str(&data).map_err(|e| anyhow::anyhow!("Invalid project.toml: {}", e))?;
    let meta = ProjectMeta {
        name: file.project.name,
        data_source_path: PathBuf::from(&file.project.data_source_path),
        created_at: file.project.created_at,
        updated_at: file.project.updated_at,
    };

    let blocks_dir = root.join("blocks");

    let ideas_list = load_latest_ideas(&blocks_dir);

    let quant = load_latest_quant(&blocks_dir);

    let summary_history = load_summary_chain_from_blocks(&blocks_dir);
    let summary_history = if summary_history.is_empty() {
        let summary_history_path = blocks_dir.join("summary_history.toml");
        if summary_history_path.exists() {
            let data = std::fs::read_to_string(&summary_history_path).unwrap_or_default();
            toml::from_str::<SummaryHistoryToml>(&data)
                .map(|f| f.entries)
                .unwrap_or_default()
        } else {
            Vec::new()
        }
    } else {
        summary_history
    };

    let query_sql =
        load_latest_step_file(&blocks_dir, "query_", ".sql", &blocks_dir.join("query.sql"));

    let strategy_lua = load_latest_step_file(
        &blocks_dir,
        "strategy_",
        ".lua",
        &blocks_dir.join("strategy.lua"),
    );

    let blocks = ProjectBlocks {
        ideas: ideas_list,
        quant,
        summary_history,
        query_sql,
        strategy_lua,
    };

    Ok((meta, blocks))
}

pub fn save_project(root: &Path, meta: &ProjectMeta, blocks: &ProjectBlocks) -> anyhow::Result<()> {
    std::fs::create_dir_all(root)?;
    let blocks_dir = root.join("blocks");
    std::fs::create_dir_all(&blocks_dir)?;

    let project_file = ProjectToml {
        project: ProjectMetaToml {
            name: meta.name.clone(),
            data_source_path: meta.data_source_path.to_string_lossy().into_owned(),
            created_at: meta.created_at.clone(),
            updated_at: meta.updated_at.clone(),
        },
    };
    std::fs::write(
        root.join("project.toml"),
        toml::to_string_pretty(&project_file)?,
    )?;

    let ideas_file = IdeasToml {
        ideas: blocks.ideas.clone(),
    };
    std::fs::write(
        blocks_dir.join("ideas.toml"),
        toml::to_string_pretty(&ideas_file)?,
    )?;

    std::fs::write(
        blocks_dir.join("quant.toml"),
        toml::to_string_pretty(&blocks.quant)?,
    )?;
    let history_file = SummaryHistoryToml {
        entries: blocks.summary_history.clone(),
    };
    std::fs::write(
        blocks_dir.join("summary_history.toml"),
        toml::to_string_pretty(&history_file)?,
    )?;
    for (i, entry) in blocks.summary_history.iter().enumerate() {
        let step = i + 1;
        let path = blocks_dir.join(format!("summary_{}.toml", step));
        let _ = std::fs::write(&path, toml::to_string_pretty(entry)?);
    }
    std::fs::write(blocks_dir.join("query.sql"), &blocks.query_sql)?;
    std::fs::write(blocks_dir.join("strategy.lua"), &blocks.strategy_lua)?;

    Ok(())
}
