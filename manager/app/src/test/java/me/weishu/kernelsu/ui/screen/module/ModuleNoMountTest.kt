package me.weishu.kernelsu.ui.screen.module

import me.weishu.kernelsu.data.model.Module
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ModuleNoMountTest {
    private val suite = Module(
        id = "meta-nomount", name = "NoMount Suite", author = "XxxY",
        version = "v1.3.222", versionCode = 103222, description = "",
        enabled = true, update = false, remove = false, updateJson = "",
        hasWebUi = false, hasActionScript = false, metamodule = true,
        actionIconPath = null, webUiIconPath = null, engineBuild = "1.36.14",
    )

    @Test
    fun identifiesPackagesIndependentlyOfEnabledState() {
        assertEquals(NoMountPackage.KERNEL_COMPANION, suite.noMountPackage())
        val lkm = suite.copy(name = "NoMount Suite LKM", engineBuild = "", enabled = false)
        assertEquals(NoMountPackage.LKM, lkm.noMountPackage())
        assertEquals(NoMountPackage.LKM, lkm.copy(engineBuild = "1.36.14").noMountPackage())
    }

    @Test
    fun leavesUnknownPackagesUnlabelled() {
        assertNull(suite.copy(id = "other").noMountPackage())
        assertNull(suite.copy(metamodule = false).noMountPackage())
        assertNull(suite.copy(engineBuild = " ").noMountPackage())
        assertNull(suite.copy(name = "Other").noMountPackage())
    }
}
