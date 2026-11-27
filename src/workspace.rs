use anyhow::{Context, Result};
use ropey::Rope;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{BufReader, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Debug, Clone)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub directory: bool,
    pub depth: usize,
}

pub fn entries(path: &Path, depth: usize) -> Result<Vec<Entry>> {
    let mut entries: Vec<_> = fs::read_dir(path)?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name() != ".git")
        .map(|entry| Entry {
            path: entry.path(),
            name: entry.file_name().to_string_lossy().into_owned(),
            directory: entry.file_type().is_ok_and(|ty| ty.is_dir()),
            depth,
        })
        .collect();
    entries.sort_by_cached_key(|entry| {
        (
            !entry.directory,
            entry.name.to_lowercase(),
            entry.name.clone(),
        )
    });
    Ok(entries)
}

pub fn read(path: &Path) -> Result<Rope> {
    let text = Rope::from_reader(BufReader::new(File::open(path)?))
        .with_context(|| format!("Read UTF-8 file {}", path.display()))?;
    anyhow::ensure!(!text.chars().take(8192).any(|ch| ch == '\0'), "Binary file");
    Ok(text)
}

pub fn write(path: &Path, text: &Rope) -> Result<()> {
    let path = if fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink()) {
        path.canonicalize()?
    } else {
        path.to_path_buf()
    };
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = NamedTempFile::new_in(parent)?;
    if let Ok(metadata) = fs::metadata(&path) {
        file.as_file().set_permissions(metadata.permissions())?;
    }
    text.write_to(file.as_file_mut())?;
    file.as_file_mut().sync_all()?;
    file.persist(&path)?;
    Ok(())
}

pub fn config_path() -> PathBuf {
    if let Some(path) = std::env::var_os("VELA_HOME") {
        return path.into();
    }
    directories::ProjectDirs::from("com", "Vela", "Vela")
        .map(|dirs| dirs.data_local_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from(".vela"))
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Session {
    pub folder: Option<PathBuf>,
    pub documents: Vec<SavedDocument>,
    pub active: usize,
    pub light: bool,
    pub sidebar_right: bool,
    pub split: Option<usize>,
    pub color_theme: Option<PathBuf>,
    pub icon_theme: Option<PathBuf>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct SavedDocument {
    pub path: Option<PathBuf>,
    pub recovery: Option<String>,
    pub cursor: usize,
}

impl Session {
    pub fn read(dir: &Path) -> Self {
        File::open(dir.join("session.json"))
            .ok()
            .and_then(|file| serde_json::from_reader(BufReader::new(file)).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        fs::create_dir_all(dir)?;
        let mut file = NamedTempFile::new_in(dir)?;
        serde_json::to_writer(file.as_file_mut(), self)?;
        file.write_all(b"\n")?;
        file.as_file_mut().sync_all()?;
        file.persist(dir.join("session.json"))?;
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub animations: bool,
    pub corner_radius: f32,
    pub opacity: f32,
    pub blur: bool,
    pub font_family: String,
    pub font_size: f32,
    pub git: String,
    pub keys: std::collections::BTreeMap<String, String>,
    pub language_servers: std::collections::BTreeMap<String, Vec<String>>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            animations: true,
            corner_radius: 7.0,
            opacity: 1.0,
            blur: false,
            font_family: if cfg!(target_os = "macos") {
                "Menlo"
            } else if cfg!(windows) {
                "Consolas"
            } else {
                "DejaVu Sans Mono"
            }
            .to_owned(),
            font_size: 14.0,
            git: "git".to_owned(),
            keys: Default::default(),
            language_servers: Default::default(),
        }
    }
}

impl Settings {
    pub fn read(dir: &Path) -> Result<Self> {
        match File::open(dir.join("settings.json")) {
            Ok(file) => Ok(serde_json::from_reader(BufReader::new(file))?),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err.into()),
        }
    }
}
