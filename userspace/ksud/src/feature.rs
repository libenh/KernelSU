use crate::sulog;
use anyhow::{Context, Result, bail};
use const_format::concatcp;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use crate::defs;
use crate::feature_id::{FeatureId, parse_feature_id};

const FEATURE_CONFIG_PATH: &str = concatcp!(defs::WORKING_DIR, ".feature_config");
#[allow(clippy::unreadable_literal)]
const FEATURE_MAGIC: u32 = 0x7f4b5355;
const FEATURE_VERSION: u32 = 1;

/// Value applied to the kernel when a metamodule declares `manage.<feature>=true`.
/// Kernel features such as `kernel_umount` and `mount_hide` default to enabled,
/// so skipping the persisted config alone still leaves the kernel-side
/// implementation active and causes double umount / mount-record filtering
/// alongside the metamodule.
const MANAGED_FEATURE_HANDOFF_VALUE: u64 = 0;

/// Detect ZLoader-Vega (ZV) taking over global umount.
/// ZV does not declare KSU's `manage.*` config keys, so check its read-only
/// state file to avoid double umount / mount-record filtering with the kernel.
fn zv_umount_takeover() -> bool {
    let module = Path::new("/data/adb/modules/zloader_core");
    if !module.is_dir()
        || module.join("disable").exists()
        || module.join("remove").exists()
    {
        return false;
    }
    let Ok(mode) = std::fs::read_to_string("/data/adb/zloader-vector/umount.mode") else {
        return false;
    };
    let mode = mode.trim();
    !mode.is_empty() && mode != "off"
}

/// Collect features declared as managed by active modules, mapped to their owners.
/// Also includes NoMount metamodules and ZV's global umount takeover so kernel,
/// metamodule and manager share a single source of truth.
fn managed_features() -> HashMap<u32, Vec<String>> {
    let mut managed: HashMap<u32, Vec<String>> = HashMap::new();

    if let Some(id) = crate::init_event::nomount::active_metamodule_id() {
        log::info!("NoMount metamodule '{id}' active, handing off kernel umount/hide");
        for feature_id in [FeatureId::KernelUmount, FeatureId::MountHide] {
            managed
                .entry(feature_id as u32)
                .or_default()
                .push(id.clone());
        }
    }
    if zv_umount_takeover() {
        managed
            .entry(FeatureId::KernelUmount as u32)
            .or_default()
            .push("zloader_core".into());
        managed
            .entry(FeatureId::MountHide as u32)
            .or_default()
            .push("zloader_core".into());
    }

    if let Ok(modules) = crate::module::get_managed_features() {
        for (module_id, feature_list) in modules {
            for feature_name in feature_list {
                if let Ok(feature_id) = parse_feature_id(&feature_name) {
                    managed
                        .entry(feature_id as u32)
                        .or_default()
                        .push(module_id.clone());
                } else {
                    log::warn!(
                        "Unknown managed feature '{feature_name}' from module '{module_id}', ignoring"
                    );
                }
            }
        }
    }
    managed
}

/// Explicitly hand off managed features in the kernel so the metamodule is the
/// single source of truth. Persisted user values are untouched, so disabling
/// the metamodule restores them on the next boot.
fn handoff_managed_features() {
    let managed = managed_features();
    if managed.is_empty() {
        return;
    }
    for id in managed.keys() {
        if is_forced(*id) {
            log::info!("Skip handoff for feature {id}: forced by boot config");
            continue;
        }
        let Ok(state) = crate::ksucalls::get_feature(*id) else {
            continue;
        };
        if !state.supported {
            continue;
        }
        match FeatureId::from_u32(*id) {
            Some(feature_id) => {
                if let Err(e) = set_kernel_feature(feature_id, MANAGED_FEATURE_HANDOFF_VALUE) {
                    log::warn!("Failed to hand off feature {}: {e}", feature_id.name());
                } else {
                    log::info!(
                        "Handed off managed feature {} to metamodule",
                        feature_id.name()
                    );
                }
            }
            None => {
                if let Err(e) = crate::ksucalls::set_feature(*id, MANAGED_FEATURE_HANDOFF_VALUE) {
                    log::warn!("Failed to hand off feature {id}: {e}");
                }
            }
        }
    }
}

fn on_feature_applied(feature_id: FeatureId, value: u64) {
    if feature_id == FeatureId::Sulog
        && value != 0
        && let Err(err) = sulog::ensure_sulogd_running()
    {
        log::warn!("failed to ensure sulogd is running after feature init: {err:#}");
    }
}

fn set_kernel_feature(feature_id: FeatureId, value: u64) -> Result<()> {
    crate::ksucalls::set_feature(feature_id as u32, value)
        .with_context(|| format!("Failed to set feature {} to {value}", feature_id.name()))?;

    on_feature_applied(feature_id, value);

    Ok(())
}

fn is_forced(id: u32) -> bool {
    crate::ksucalls::get_feature(id).is_ok_and(|state| state.forced)
}

pub fn load_binary_config() -> Result<HashMap<u32, u64>> {
    let path = Path::new(FEATURE_CONFIG_PATH);
    if !path.exists() {
        log::info!("Feature config not found, using defaults");
        return Ok(HashMap::new());
    }

    let mut file = File::open(path).with_context(|| "Failed to open feature config")?;

    let mut magic_buf = [0u8; 4];
    file.read_exact(&mut magic_buf)
        .with_context(|| "Failed to read magic")?;
    let magic = u32::from_le_bytes(magic_buf);

    if magic != FEATURE_MAGIC {
        bail!("Invalid feature config magic: expected 0x{FEATURE_MAGIC:08x}, got 0x{magic:08x}");
    }

    let mut version_buf = [0u8; 4];
    file.read_exact(&mut version_buf)
        .with_context(|| "Failed to read version")?;
    let version = u32::from_le_bytes(version_buf);

    if version != FEATURE_VERSION {
        log::warn!(
            "Feature config version mismatch: expected {FEATURE_VERSION}, got {version
            }",
        );
    }

    let mut count_buf = [0u8; 4];
    file.read_exact(&mut count_buf)
        .with_context(|| "Failed to read count")?;
    let count = u32::from_le_bytes(count_buf);

    let mut features = HashMap::new();
    for _ in 0..count {
        let mut id_buf = [0u8; 4];
        let mut value_buf = [0u8; 8];

        file.read_exact(&mut id_buf)
            .with_context(|| "Failed to read feature id")?;
        file.read_exact(&mut value_buf)
            .with_context(|| "Failed to read feature value")?;

        let id = u32::from_le_bytes(id_buf);
        let value = u64::from_le_bytes(value_buf);

        features.insert(id, value);
    }

    log::info!("Loaded {} features from config", features.len());
    Ok(features)
}

pub fn save_binary_config(features: &HashMap<u32, u64>) -> Result<()> {
    crate::utils::ensure_dir_exists(Path::new(defs::WORKING_DIR))?;

    let path = Path::new(FEATURE_CONFIG_PATH);
    let mut file = File::create(path).with_context(|| "Failed to create feature config")?;

    file.write_all(&FEATURE_MAGIC.to_le_bytes())
        .with_context(|| "Failed to write magic")?;

    file.write_all(&FEATURE_VERSION.to_le_bytes())
        .with_context(|| "Failed to write version")?;

    let count = features.len() as u32;
    file.write_all(&count.to_le_bytes())
        .with_context(|| "Failed to write count")?;

    for (&id, &value) in features {
        file.write_all(&id.to_le_bytes())
            .with_context(|| format!("Failed to write feature id {id}"))?;
        file.write_all(&value.to_le_bytes())
            .with_context(|| format!("Failed to write feature value for id {id}"))?;
    }

    file.sync_all()
        .with_context(|| "Failed to sync feature config")?;

    log::info!("Saved {} features to config", features.len());
    Ok(())
}

pub fn apply_config(features: &HashMap<u32, u64>) {
    log::info!("Applying feature configuration to kernel...");

    let managed = managed_features();
    let mut applied = 0;
    for (&id, &value) in features {
        if is_forced(id) {
            log::info!("Skip feature {id}: forced by boot config");
            continue;
        }
        if managed.contains_key(&id) {
            log::info!("Skip feature {id}: managed by metamodule");
            continue;
        }
        match FeatureId::from_u32(id) {
            Some(feature_id) => match set_kernel_feature(feature_id, value) {
                Ok(()) => {
                    log::info!("Set feature {} to {value}", feature_id.name());
                    applied += 1;
                }
                Err(e) => {
                    log::warn!("Failed to set feature {}: {e}", feature_id.name());
                }
            },
            None => match crate::ksucalls::set_feature(id, value) {
                Ok(()) => {
                    log::info!("Set feature {id} to {value}");
                    applied += 1;
                }
                Err(e) => {
                    log::warn!("Failed to set feature {id}: {e}");
                }
            },
        }
    }

    log::info!("Applied {applied} features successfully");
}

pub fn get_feature(id: &str) -> Result<()> {
    let feature_id = parse_feature_id(id)?;
    let state = crate::ksucalls::get_feature(feature_id as u32)
        .with_context(|| format!("Failed to get feature {id}"))?;

    if !state.supported {
        println!("Feature '{id}' is not supported by kernel");
        return Ok(());
    }

    println!("Feature: {} ({})", feature_id.name(), feature_id as u32);
    println!("Description: {}", feature_id.description());
    println!("Value: {}", state.value);
    println!(
        "Status: {}",
        if state.value != 0 {
            "enabled"
        } else {
            "disabled"
        }
    );
    if state.forced {
        println!("Forced: by boot config");
    }

    Ok(())
}

pub fn get_feature_config(id: &str) -> Result<()> {
    let feature_id = parse_feature_id(id)?;

    let features = load_binary_config()?;
    let id_u32 = feature_id as u32;

    println!("Feature: {} ({})", feature_id.name(), id_u32);
    println!("Description: {}", feature_id.description());

    if let Some(value) = features.get(&id_u32) {
        println!("Value: {value}");
        println!(
            "Status: {}",
            if *value != 0 { "enabled" } else { "disabled" }
        );
    } else {
        println!("Not set in config");
    }

    Ok(())
}

pub fn set_feature(id: &str, value: u64) -> Result<()> {
    let feature_id = parse_feature_id(id)?;

    if let Ok(state) = crate::ksucalls::get_feature(feature_id as u32)
        && state.forced
    {
        bail!(
            "Feature '{}' is forced to {} by boot config. Direct modification is not allowed.",
            feature_id.name(),
            state.value
        );
    }

    // Check if this feature is managed by any module or metamodule
    let managing_modules = managed_features().get(&(feature_id as u32)).cloned();
    if let Some(managing_modules) = managing_modules {
        // Feature is managed, check if caller is an authorized module
        let caller_module = std::env::var("KSU_MODULE").unwrap_or_default();

        if caller_module.is_empty() || !managing_modules.contains(&caller_module) {
            bail!(
                "Feature '{}' is managed by module(s): {}. Direct modification is not allowed.",
                feature_id.name(),
                managing_modules.join(", ")
            );
        }

        log::info!(
            "Module '{caller_module}' is setting managed feature '{}'",
            feature_id.name()
        );
    }

    set_kernel_feature(feature_id, value)?;

    println!(
        "Feature '{}' set to {value} ({})",
        feature_id.name(),
        if value != 0 { "enabled" } else { "disabled" }
    );

    Ok(())
}

pub fn list_features() {
    println!("Available Features:");
    println!("{}", "=".repeat(80));

    // Get managed features from modules and metamodules
    let managed = managed_features();

    for feature_id in &FeatureId::ALL {
        let id = *feature_id as u32;
        let state = crate::ksucalls::get_feature(id).unwrap_or_default();

        let status = if !state.supported {
            "NOT_SUPPORTED".to_string()
        } else if state.value != 0 {
            format!("ENABLED ({})", state.value)
        } else {
            "DISABLED".to_string()
        };

        let managed_by = managed.get(&id);
        let managed_mark = if state.forced {
            " [FORCED]"
        } else if managed_by.is_some() {
            " [MODULE_MANAGED]"
        } else {
            ""
        };

        println!(
            "[{}] {} (ID={}){}",
            status,
            feature_id.name(),
            id,
            managed_mark
        );
        println!("    {}", feature_id.description());

        if let Some(modules) = managed_by {
            println!(
                "    ⚠️  Managed by module(s): {} (handed off to 0 on initialization)",
                modules.join(", ")
            );
        }

        println!();
    }
}

pub fn load_config_and_apply() -> Result<()> {
    handoff_managed_features();
    let features = load_binary_config()?;

    if features.is_empty() {
        println!("No features found in config file");
        return Ok(());
    }

    apply_config(&features);
    println!("Feature configuration loaded and applied");
    Ok(())
}

pub fn save_config() -> Result<()> {
    // Keep persisted values of forced features, they are in effect again once
    // the boot config no longer forces them.
    // Also keep persisted values of managed features instead of overwriting them
    // with the kernel handoff value (0), so disabling the metamodule restores
    // the user's original settings on the next boot.
    let mut features = load_binary_config().unwrap_or_default();
    let managed = managed_features();

    for feature_id in &FeatureId::ALL {
        let id = *feature_id as u32;
        if managed.contains_key(&id) {
            log::info!("Skip saving managed feature {}", feature_id.name());
            continue;
        }
        if let Ok(state) = crate::ksucalls::get_feature(id)
            && state.supported
            && !state.forced
        {
            features.insert(id, state.value);
            log::info!("Saved feature {} = {}", feature_id.name(), state.value);
        }
    }

    save_binary_config(&features)?;
    println!(
        "Current feature states saved to config file ({} features)",
        features.len()
    );
    Ok(())
}

pub fn check_feature(id: &str) -> Result<()> {
    let feature_id = parse_feature_id(id)?;

    // Forced by boot config takes precedence over module management
    if crate::ksucalls::get_feature(feature_id as u32).is_ok_and(|state| state.forced) {
        println!("forced");
        return Ok(());
    }

    // Check if this feature is managed by any module or metamodule
    if managed_features().contains_key(&(feature_id as u32)) {
        println!("managed");
        return Ok(());
    }

    // Check if the feature is supported by kernel
    let state = crate::ksucalls::get_feature(feature_id as u32)
        .with_context(|| format!("Failed to get feature {id}"))?;

    if state.supported {
        println!("supported");
    } else {
        println!("unsupported");
    }

    Ok(())
}

/// Forced features are applied by the kernel itself, only do the userspace part.
/// Runs regardless of safe mode and the persisted config, as the kernel applies
/// them in both cases.
pub fn init_forced_features() {
    for feature_id in FeatureId::ALL {
        if let Ok(state) = crate::ksucalls::get_feature(feature_id as u32)
            && state.forced
        {
            log::info!(
                "Feature '{}' is forced to {} by boot config, skip loading",
                feature_id.name(),
                state.value
            );
            on_feature_applied(feature_id, state.value);
        }
    }
}

pub fn init_features() -> Result<()> {
    log::info!("Initializing features from config...");

    // Explicitly hand off managed features in the kernel (not just skip the
    // persisted config) before applying the user's remaining feature values.
    handoff_managed_features();

    let features = load_binary_config()?;
    if features.is_empty() {
        log::info!("No features to apply, skipping initialization");
        return Ok(());
    }

    apply_config(&features);

    // Keep the persisted config intact (including managed features) so the
    // user's original values are restored when the metamodule is disabled.
    save_binary_config(&features)?;
    log::info!("Saved feature configuration to file");

    Ok(())
}
