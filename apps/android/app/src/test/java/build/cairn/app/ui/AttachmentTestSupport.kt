package build.cairn.app.ui

import androidx.activity.ComponentActivity
import androidx.activity.result.ActivityResultRegistry
import androidx.activity.result.ActivityResultRegistryOwner
import androidx.activity.result.contract.ActivityResultContract
import androidx.core.app.ActivityOptionsCompat
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.viewmodel.initializer
import androidx.lifecycle.viewmodel.viewModelFactory
import build.cairn.app.data.CairnViewModel
import build.cairn.app.data.MemoryVault

internal fun ComponentActivity.attachmentViewModel() =
    ViewModelProvider(
        this,
        viewModelFactory {
            initializer {
                CairnViewModel(
                    this@attachmentViewModel.application,
                    MemoryVault(),
                    beaconOrigin = "",
                )
            }
        },
    )[CairnViewModel::class.java]

internal class AttachmentResultRegistry(private val recordRequest: (Int) -> Unit) :
    ActivityResultRegistry(), ActivityResultRegistryOwner {
    override val activityResultRegistry: ActivityResultRegistry
        get() = this

    override fun <I, O> onLaunch(
        requestCode: Int,
        contract: ActivityResultContract<I, O>,
        input: I,
        options: ActivityOptionsCompat?,
    ) {
        recordRequest(requestCode)
    }
}
