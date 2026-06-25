package com.example.phonecontrolcompanion

import android.content.Intent
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import android.util.Log
import android.os.IBinder
import org.json.JSONObject

class CompanionNotificationListener : NotificationListenerService() {
    private val TAG = "CompanionNotificationListener"
    private var serviceBinder: CompanionService.CompanionBinder? = null

    private val connection = object : android.content.ServiceConnection {
        override fun onServiceConnected(name: android.content.ComponentName?, service: IBinder?) {
            serviceBinder = service as? CompanionService.CompanionBinder
            Log.d(TAG, "Connected to CompanionService")
        }

        override fun onServiceDisconnected(name: android.content.ComponentName?) {
            serviceBinder = null
            Log.d(TAG, "Disconnected from CompanionService")
        }
    }

    override fun onCreate() {
        super.onCreate()
        try {
            val intent = Intent(this, CompanionService::class.java)
            bindService(intent, connection, BIND_AUTO_CREATE)
        } catch (e: Exception) {
            Log.e(TAG, "Failed to bind to CompanionService: ${e.message}")
        }
    }

    override fun onDestroy() {
        super.onDestroy()
        if (serviceBinder != null) {
            try {
                unbindService(connection)
            } catch (e: Exception) {}
        }
    }

    override fun onNotificationPosted(sbn: StatusBarNotification?) {
        super.onNotificationPosted(sbn)
        val sbnNotNull = sbn ?: return
        
        // Skip ongoing notifications (like active media playback or persistent service status)
        if (sbnNotNull.isOngoing) return

        val extras = sbnNotNull.notification.extras
        val title = extras.getString("android.title") ?: ""
        val text = extras.getCharSequence("android.text")?.toString() ?: ""
        val packageName = sbnNotNull.packageName

        if (title.isNotEmpty() || text.isNotEmpty()) {
            val json = JSONObject().apply {
                put("type", "notification")
                put("package", packageName)
                put("title", title)
                put("text", text)
            }
            Log.d(TAG, "Notification captured: $title - $text from $packageName")
            serviceBinder?.getService()?.sendToAllClients(json)
        }
    }
}
