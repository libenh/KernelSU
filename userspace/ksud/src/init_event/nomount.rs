//! Opt in to the deferred in-tree driver only during normal boot.
use crate::{defs, metamodule, module};
use anyhow::{Context, Result};
use std::{collections::HashMap, fs, path::Path};

const START: &str = "/sys/kernel/nomount_start";
const ID: &str = "meta-nomount";

// Both vendors use the same module ID. The bundled KO edition also shares
// the companion's name. These properties select a variant, not a trust boundary.
fn is_companion(props: &HashMap<String, String>) -> bool {
    let field = |key: &str| props.get(key).map_or("", |s| s.trim());
    metamodule::is_metamodule(props)
        && field("id") == ID
        && field("name") == "NoMount Suite"
        && field("author") == "XxxY"
        && !field("engineBuild").is_empty()
        && !field("updateJson").contains("update-lkm.json")
}

fn ready(dir: &Path, state: &Path) -> Result<bool> {
    for flag in [
        defs::DISABLE_FILE_NAME,
        defs::REMOVE_FILE_NAME,
        defs::UPDATE_FILE_NAME,
    ] {
        if dir.join(flag).try_exists()? {
            return Ok(false);
        }
    }
    if state.join("disabled").try_exists()? || state.join(".install-insmod").try_exists()? {
        return Ok(false);
    }
    if !dir.join("post-fs-data.sh").is_file() || !dir.join("metamount.sh").is_file() {
        return Ok(false);
    }
    if !is_companion(&module::read_module_prop(dir)?) {
        return Ok(false);
    }
    let bundled = dir.join("lkm");
    if bundled.try_exists()? {
        for entry in fs::read_dir(bundled)? {
            if entry?.path().extension().is_some_and(|ext| ext == "ko") {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Return the id of an active mountless metamodule, if any.
///
/// Both NoMount Suite (`meta-nomount`, external LKM or built-in kernel
/// companion) and maxsteeel's NoMount (`nomount`) inject files without creating
/// mounts and hide them at the VFS layer. KernelSU's `kernel_umount` and
/// `mount_hide` must be handed off in that case, otherwise they leave mount-ID
/// gaps and filter /proc mount views behind NoMount's back.
pub(crate) fn active_metamodule_id() -> Option<String> {
    let dir = metamodule::get_metamodule_path()?;
    for flag in [
        defs::DISABLE_FILE_NAME,
        defs::REMOVE_FILE_NAME,
        defs::UPDATE_FILE_NAME,
    ] {
        if dir.join(flag).try_exists().unwrap_or(false) {
            return None;
        }
    }
    let props = module::read_module_prop(&dir).ok()?;
    if !metamodule::is_metamodule(&props) {
        return None;
    }
    let id = props.get("id")?.trim();
    (id == "meta-nomount" || id == "nomount").then(|| id.to_string())
}

pub(super) fn start_for_companion() -> Result<()> {
    if !Path::new(START).try_exists()? {
        return Ok(());
    }
    let dir = Path::new(defs::MODULE_DIR).join(ID);
    if metamodule::get_metamodule_path().as_deref() != Some(dir.as_path())
        || dir.is_symlink()
        || !ready(&dir, Path::new("/data/adb/nomount"))?
    {
        return Ok(());
    }
    fs::OpenOptions::new()
        .write(true)
        .open(START)
        .and_then(|mut file| std::io::Write::write_all(&mut file, b"1\n"))
        .context("request built-in NoMount at post-fs-data")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_enabled_companion_requests_the_driver() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let state = dir.join("state");
        fs::create_dir(&state)?;
        let prop = dir.join("module.prop");
        let companion = "id=meta-nomount\nmetamodule=1\nname=NoMount Suite\nauthor=XxxY\nengineBuild=1.36.14\n";
        fs::write(&prop, companion)?;
        assert!(!ready(dir, &state)?);
        for script in ["post-fs-data.sh", "metamount.sh"] {
            fs::write(dir.join(script), "")?;
        }
        assert!(ready(dir, &state)?);
        for flag in [
            "disable",
            "remove",
            "update",
            "state/disabled",
            "state/.install-insmod",
        ] {
            fs::write(dir.join(flag), "")?;
            assert!(!ready(dir, &state)?);
            fs::remove_file(dir.join(flag))?;
        }
        for variant in [
            companion.replace("Suite", "Suite LKM"),
            companion.replace("XxxY", "zaomi"),
            companion.replace("1.36.14", ""),
            companion.replace("metamodule=1", "metamodule=0"),
            format!("{companion}updateJson=https://example.org/update-lkm.json\n"),
        ] {
            fs::write(&prop, variant)?;
            assert!(!ready(dir, &state)?);
        }
        fs::write(prop, companion)?;
        fs::create_dir(dir.join("lkm"))?;
        fs::write(dir.join("lkm/nomount-test.ko"), "")?;
        assert!(!ready(dir, &state)?);
        Ok(())
    }
}
