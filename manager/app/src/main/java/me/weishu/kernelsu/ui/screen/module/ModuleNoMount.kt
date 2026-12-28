package me.weishu.kernelsu.ui.screen.module

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import me.weishu.kernelsu.R
import me.weishu.kernelsu.data.model.Module

internal enum class NoMountPackage { LKM, KERNEL_COMPANION }

// Both packages share an ID. Metadata identifies the package, not the running driver.
internal fun Module.noMountPackage(): NoMountPackage? {
    if (!metamodule || id != "meta-nomount") return null
    return when {
        name.trim().equals("NoMount Suite LKM", ignoreCase = true) -> NoMountPackage.LKM
        name.trim().equals("NoMount Suite", ignoreCase = true) && engineBuild.isNotBlank() ->
            NoMountPackage.KERNEL_COMPANION
        else -> null
    }
}

@Composable
internal fun Module.displayVersion(): String {
    val variant = when (noMountPackage()) {
        NoMountPackage.LKM -> stringResource(R.string.nomount_external_lkm)
        NoMountPackage.KERNEL_COMPANION -> stringResource(R.string.nomount_kernel_companion, engineBuild)
        null -> return version
    }
    return "$version · $variant"
}
