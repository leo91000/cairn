package build.cairn.app

import android.content.Context
import androidx.work.Configuration
import androidx.work.Data
import androidx.work.ListenableWorker
import androidx.work.WorkInfo
import androidx.work.WorkManager
import androidx.work.Worker
import androidx.work.WorkerFactory
import androidx.work.WorkerParameters
import androidx.work.testing.SynchronousExecutor
import androidx.work.testing.WorkManagerTestInitHelper

/** Shows what the app handed to WorkManager, in place of running it. */
internal class QueuedWork(private val context: Context) : WorkerFactory() {
    private val started = mutableListOf<Pair<String, Data>>()

    fun install() =
        WorkManagerTestInitHelper.initializeTestWorkManager(
            context,
            Configuration.Builder()
                .setExecutor(SynchronousExecutor())
                .setWorkerFactory(this)
                .build(),
        )

    override fun createWorker(
        appContext: Context,
        workerClassName: String,
        workerParameters: WorkerParameters,
    ): ListenableWorker {
        started += workerClassName to workerParameters.inputData
        return object : Worker(appContext, workerParameters) {
            override fun doWork() = Result.success()
        }
    }

    /** Gives the waiting [worker] requests their network, and returns their input. */
    fun release(worker: Class<out ListenableWorker>): List<Data> {
        started.clear()
        val driver = checkNotNull(WorkManagerTestInitHelper.getTestDriver(context))
        WorkManager.getInstance(context)
            .getWorkInfosByTag(worker.name)
            .get()
            .filter { it.state == WorkInfo.State.ENQUEUED }
            .forEach { driver.setAllConstraintsMet(it.id) }
        return started.filter { it.first == worker.name }.map { it.second }
    }
}
