//! Persists the open tabs separately from project and window settings.

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::sessions;

#[derive(PartialEq, Eq)]
pub(super) struct SavedSession {
    pub(super) workspace: PathBuf,
    pub(super) file: PathBuf,
    pub(super) active: bool,
}

pub(super) fn load_available() -> Vec<SavedSession> {
    match load() {
        Ok(sessions) => sessions,
        Err(error) => {
            eprintln!("pi-gpui: could not load open sessions: {error}");
            Vec::new()
        }
    }
}

fn load() -> Result<Vec<SavedSession>, String> {
    let Some(path) = snapshot_path() else {
        return Ok(Vec::new());
    };
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    let rows: Vec<Value> = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    let mut seen = HashSet::new();
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let workspace = PathBuf::from(row["workspace"].as_str()?);
            let file = PathBuf::from(row["file"].as_str()?);
            let active = row["active"].as_bool().unwrap_or(false);
            if !workspace.is_dir()
                || !file.is_file()
                || !seen.insert(file.clone())
                || sessions::foreign_lease_holder(&file).is_some()
            {
                return None;
            }
            Some(SavedSession {
                workspace,
                file,
                active,
            })
        })
        .collect())
}

pub(super) fn save(sessions: &[SavedSession]) -> Result<(), String> {
    let Some(path) = snapshot_path() else {
        return Ok(());
    };
    let rows = sessions
        .iter()
        .filter_map(|session| {
            Some(json!({
                "workspace": session.workspace.to_str()?,
                "file": session.file.to_str()?,
                "active": session.active,
            }))
        })
        .collect();
    super::write_atomically(&path, &Value::Array(rows))
}

fn snapshot_path() -> Option<PathBuf> {
    Some(sessions::app_data_directory()?.join("open-sessions.json"))
}
