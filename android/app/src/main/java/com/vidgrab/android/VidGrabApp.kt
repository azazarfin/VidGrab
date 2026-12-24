package com.vidgrab.android

import android.app.Application
import com.vidgrab.android.browser.BrowserDataStore
import com.vidgrab.android.browser.DetectedMediaStore
import com.vidgrab.android.engine.EngineRepository
import com.vidgrab.android.service.DownloadForegroundService

class VidGrabApp : Application() {
    lateinit var engineRepository: EngineRepository
        private set

    lateinit var browserDataStore: BrowserDataStore
        private set

    val detectedMediaStore: DetectedMediaStore = DetectedMediaStore()

    override fun onCreate() {
        super.onCreate()
        DownloadForegroundService.ensureChannel(this)
        browserDataStore = BrowserDataStore(this)
        engineRepository = EngineRepository(this)
        engineRepository.startInitialization()
    }
}
