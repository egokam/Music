use std::fs;

use anyhow::{Context as _, Result};

/// Moves the previous app's per-user data, cache and settings folders to their new name.
/// Existing Music folders win if both names already have data.
pub fn prepare_paths() -> Result<()> {
    let roots = [
        dirs::data_local_dir(),
        dirs::cache_dir(),
        dirs::config_dir(),
    ];
    for root in roots.into_iter().flatten() {
        let old = root.join("sonora");
        let new = root.join("music");
        if !old.exists() || new.exists() {
            continue;
        }
        fs::rename(&old, &new).with_context(|| {
            format!(
                "cannot move app data from {} to {}",
                old.display(),
                new.display()
            )
        })?;
    }
    Ok(())
}
