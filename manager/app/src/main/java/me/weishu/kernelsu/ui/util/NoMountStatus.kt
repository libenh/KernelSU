package me.weishu.kernelsu.ui.util

import androidx.compose.runtime.Immutable
import com.topjohnwu.superuser.ShellUtils
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import me.weishu.kernelsu.Natives

/**
 * Read-only snapshot of a mountless metamodule (NoMount Suite / NoMount) or
 * ZLoader-Vega global umount takeover, together with the KernelSU kernel
 * features that overlap with it.
 *
 * Everything is probed from the manager side so it works with any kernel,
 * including kernels that were not built with a special `nomount=1` parameter.
 */
@Immutable
data class NoMountStatus(
    val active: Boolean = false,
    val moduleId: String = "",
    val moduleName: String = "",
    val kernelUmountStatus: String = "unsupported",
    val mountHideStatus: String = "unsupported",
    val kernelUmountEnabled: Boolean = false,
    val mountHideEnabled: Boolean = false,
    val kernelUmountPersist: Long? = null,
    val mountHidePersist: Long? = null,
    val defaultUmountModules: Boolean = false,
    val zvTakeover: Boolean = false,
    /** Kernel booted with `nomount=1`: kernel_umount / mount_hide are disabled at init. */
    val kernelNomountMode: Boolean = false,
) {
    val managesKernelUmount: Boolean
        get() = kernelUmountStatus == "managed" || kernelNomountMode
    val managesMountHide: Boolean
        get() = mountHideStatus == "managed" || kernelNomountMode

    val kernelUmountConflict: Boolean
        get() = active && !kernelNomountMode && kernelUmountStatus == "supported" && kernelUmountEnabled

    val mountHideConflict: Boolean
        get() = active && !kernelNomountMode && mountHideStatus == "supported" && mountHideEnabled

    /** True when the kernel-side hiding still overlaps with the metamodule. */
    val hasConflict: Boolean
        get() = kernelUmountConflict || mountHideConflict || (active && defaultUmountModules)

    /** True when there is something the manager itself can turn off right now. */
    val canHandoff: Boolean
        get() = active && (
            kernelUmountStatus == "supported" && kernelUmountEnabled ||
                mountHideStatus == "supported" && mountHideEnabled ||
                defaultUmountModules
            )
}

private data class ModuleProp(val values: Map<String, String>)

private fun parseModuleProps(raw: String): List<ModuleProp> {
    val result = mutableListOf<ModuleProp>()
    var current = mutableMapOf<String, String>()
    for (line in raw.lineSequence()) {
        val trimmed = line.trim()
        val sep = trimmed.indexOf('=')
        if (sep <= 0) continue
        val key = trimmed.substring(0, sep).trim()
        val value = trimmed.substring(sep + 1).trim()
        if (key == "id" && current.containsKey("id")) {
            result.add(ModuleProp(current))
            current = mutableMapOf()
        }
        current[key] = value
    }
    if (current.containsKey("id")) result.add(ModuleProp(current))
    return result
}

private fun isNoMountModule(prop: ModuleProp): Boolean {
    val meta = prop.values["metamodule"]?.trim().orEmpty()
    if (!meta.equals("1", ignoreCase = true) && !meta.equals("true", ignoreCase = true)) {
        return false
    }
    val identity = "${prop.values["id"].orEmpty()} ${prop.values["name"].orEmpty()}"
    return identity.contains("nomount", ignoreCase = true) ||
        identity.contains("metamount", ignoreCase = true)
}

private fun disabledModuleIds(raw: String): Set<String> = raw.lineSequence()
    .mapNotNull { line ->
        val segments = line.trim().trimEnd('/').split('/')
        // /data/adb/modules/<id>/disable -> ["", "data", "adb", "modules", "<id>", "disable"]
        if (segments.size >= 5 && segments[segments.size - 3] == "modules") {
            segments[segments.size - 2]
        } else {
            null
        }
    }.toSet()

private suspend fun probeNoMountMetamodule(): ModuleProp? = withContext(Dispatchers.IO) {
    val shell = getRootShell()
    val props = runCatching {
        ShellUtils.fastCmd(shell, "cat /data/adb/modules/*/module.prop 2>/dev/null")
    }.getOrDefault("")
    val skipped = runCatching {
        ShellUtils.fastCmd(
            shell,
            "ls -d /data/adb/modules/*/disable /data/adb/modules/*/remove /data/adb/modules/*/update 2>/dev/null"
        )
    }.getOrDefault("")
    val disabled = disabledModuleIds(skipped)
    parseModuleProps(props).firstOrNull { prop ->
        val id = prop.values["id"].orEmpty()
        id.isNotEmpty() && id !in disabled && isNoMountModule(prop)
    }
}

private suspend fun probeZvTakeover(): Boolean = withContext(Dispatchers.IO) {
    val shell = getRootShell()
    val mode = runCatching {
        ShellUtils.fastCmd(shell, "cat /data/adb/zloader-vector/umount.mode 2>/dev/null").trim()
    }.getOrDefault("")
    if (mode.isEmpty() || mode == "off") return@withContext false
    val coreEnabled = runCatching {
        ShellUtils.fastCmd(
            shell,
            "[ -d /data/adb/modules/zloader_core ] && [ ! -e /data/adb/modules/zloader_core/disable ] && [ ! -e /data/adb/modules/zloader_core/remove ] && echo 1"
        ).trim()
    }.getOrDefault("")
    coreEnabled == "1"
}

private suspend fun probeKernelNomountMode(): Boolean = withContext(Dispatchers.IO) {
    val shell = getRootShell()
    val param = runCatching {
        ShellUtils.fastCmd(shell, "cat /sys/module/kernelsu/parameters/nomount 2>/dev/null").trim()
    }.getOrDefault("")
    if (param == "1" || param.equals("Y", ignoreCase = true)) return@withContext true
    val cmdline = runCatching {
        ShellUtils.fastCmd(shell, "cat /proc/cmdline 2>/dev/null")
    }.getOrDefault("")
    cmdline.split(Regex("\\s+")).any { it.equals("nomount=1", ignoreCase = true) }
}

suspend fun detectNoMountStatus(): NoMountStatus = withContext(Dispatchers.IO) {
    val meta = probeNoMountMetamodule()
    val zvTakeover = probeZvTakeover()
    val kernelNomountMode = probeKernelNomountMode()
    val kernelUmountStatus = getFeatureStatus("kernel_umount")
    val mountHideStatus = getFeatureStatus("mount_hide")
    NoMountStatus(
        active = meta != null || zvTakeover || kernelNomountMode,
        moduleId = meta?.values?.get("id").orEmpty(),
        moduleName = meta?.values?.get("name").orEmpty(),
        kernelUmountStatus = kernelUmountStatus,
        mountHideStatus = mountHideStatus,
        kernelUmountEnabled = getFeatureValue("kernel_umount") == 1L,
        mountHideEnabled = getFeatureValue("mount_hide") == 1L,
        kernelUmountPersist = getFeaturePersistValue("kernel_umount"),
        mountHidePersist = getFeaturePersistValue("mount_hide"),
        defaultUmountModules = Natives.isDefaultUmountModules(),
        zvTakeover = zvTakeover,
        kernelNomountMode = kernelNomountMode,
    )
}

/**
 * Best-effort manager-side handoff to a mountless metamodule.
 *
 * Features reported as `managed` are owned by the metamodule and cannot be
 * changed directly by ksud; the manager turns off its own App Profile default
 * umount and leaves the managed features to the metamodule / kernel boot config.
 *
 * @return true if everything the manager could change was applied successfully.
 */
suspend fun applyNoMountHandoff(status: NoMountStatus): Boolean = withContext(Dispatchers.IO) {
    var ok = true
    var changedKernelFeatures = false
    if (!status.kernelNomountMode) {
        if (status.kernelUmountStatus == "supported" && status.kernelUmountEnabled) {
            ok = execKsud("feature set kernel_umount 0", true) && ok
            changedKernelFeatures = true
        }
        if (status.mountHideStatus == "supported" && status.mountHideEnabled) {
            ok = execKsud("feature set mount_hide 0", true) && ok
            changedKernelFeatures = true
        }
    }
    if (status.defaultUmountModules) {
        ok = Natives.setDefaultUmountModules(false) && ok
    }
    // Only persist when we actually changed a kernel feature; managed features
    // are handed off by ksud and their persisted user values must stay intact.
    if (ok && changedKernelFeatures) {
        execKsud("feature save", true)
    }
    ok
}
