package com.example.phonecontrolcompanion

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.os.Binder
import android.os.Build
import android.os.IBinder
import android.util.Log
import androidx.core.app.NotificationCompat
import kotlinx.coroutines.*
import org.json.JSONObject
import java.io.BufferedReader
import java.io.InputStreamReader
import java.io.PrintWriter
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.CopyOnWriteArrayList

class CompanionService : Service() {
    private val TAG = "CompanionService"
    private val PORT = 8888
    private var serverSocket: ServerSocket? = null
    private val serviceScope = CoroutineScope(Dispatchers.IO + SupervisorJob())
    private val clients = CopyOnWriteArrayList<SocketWriter>()
    private var lastSyncedClipboardText: String = ""

    companion object {
        var isRunning = false
    }

    private val binder = CompanionBinder()
    
    inner class CompanionBinder : Binder() {
        fun getService(): CompanionService = this@CompanionService
    }

    override fun onCreate() {
        super.onCreate()
        isRunning = true
        createNotificationChannel()
        startForeground(1, createNotification())
        startServer()
        setupClipboardListener()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        return START_STICKY
    }

    override fun onBind(intent: Intent?): IBinder {
        return binder
    }

    private fun createNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val serviceChannel = NotificationChannel(
                "CompanionServiceChannel",
                "Phone Control Companion Service Channel",
                NotificationManager.IMPORTANCE_LOW
            )
            val manager = getSystemService(NotificationManager::class.java)
            manager?.createNotificationChannel(serviceChannel)
        }
    }

    private fun createNotification(): Notification {
        val notificationIntent = Intent(this, MainActivity::class.java)
        val pendingIntent = PendingIntent.getActivity(
            this,
            0, notificationIntent,
            PendingIntent.FLAG_IMMUTABLE
        )
        return NotificationCompat.Builder(this, "CompanionServiceChannel")
            .setContentTitle("Phone Control Companion")
            .setContentText("Listening for PC connection on port $PORT...")
            .setSmallIcon(android.R.drawable.stat_sys_phone_call)
            .setContentIntent(pendingIntent)
            .build()
    }

    private fun startServer() {
        serviceScope.launch {
            try {
                serverSocket = ServerSocket(PORT)
                Log.d(TAG, "Server started on port $PORT")
                while (isActive) {
                    val socket = serverSocket?.accept() ?: break
                    Log.d(TAG, "Client connected: ${socket.inetAddress}")
                    handleClient(socket)
                }
            } catch (e: Exception) {
                Log.e(TAG, "Error in server: ${e.message}")
            }
        }
    }

    private fun handleClient(socket: Socket) {
        serviceScope.launch {
            val writer = PrintWriter(socket.getOutputStream(), true)
            val reader = BufferedReader(InputStreamReader(socket.getInputStream()))
            val socketWriter = SocketWriter(socket, writer)
            clients.add(socketWriter)

            try {
                // Send welcome/info
                val helloMsg = JSONObject().apply {
                    put("type", "hello")
                    put("device", Build.MODEL)
                }
                writer.println(helloMsg.toString())

                var line: String?
                while (reader.readLine().also { line = it } != null) {
                    line?.let { processMessage(it) }
                }
            } catch (e: Exception) {
                Log.e(TAG, "Client disconnected or error: ${e.message}")
            } finally {
                clients.remove(socketWriter)
                try {
                    socket.close()
                } catch (e: Exception) {}
                Log.d(TAG, "Client socket closed")
            }
        }
    }

    private fun processMessage(msgStr: String) {
        try {
            val json = JSONObject(msgStr)
            when (json.optString("type")) {
                "clipboard" -> {
                    val text = json.getString("text")
                    if (text != lastSyncedClipboardText) {
                        lastSyncedClipboardText = text
                        syncClipboardToPhone(text)
                    }
                }
            }
        } catch (e: Exception) {
            Log.e(TAG, "Error processing message: ${e.message}")
        }
    }

    private fun syncClipboardToPhone(text: String) {
        serviceScope.launch(Dispatchers.Main) {
            try {
                val clipboard = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                val clip = ClipData.newPlainText("PC Clipboard", text)
                clipboard.setPrimaryClip(clip)
                Log.d(TAG, "Synced clipboard from PC: $text")
            } catch (e: Exception) {
                Log.e(TAG, "Failed to set clipboard: ${e.message}")
            }
        }
    }

    private fun setupClipboardListener() {
        serviceScope.launch(Dispatchers.Main) {
            val clipboard = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
            clipboard.addPrimaryClipChangedListener {
                val clip = clipboard.primaryClip
                if (clip != null && clip.itemCount > 0) {
                    val text = clip.getItemAt(0).text?.toString() ?: ""
                    if (text.isNotEmpty() && text != lastSyncedClipboardText) {
                        lastSyncedClipboardText = text
                        sendToAllClients(JSONObject().apply {
                            put("type", "clipboard")
                            put("text", text)
                        })
                    }
                }
            }
        }
    }

    fun sendToAllClients(json: JSONObject) {
        val msgStr = json.toString()
        for (client in clients) {
            serviceScope.launch {
                try {
                    client.writer.println(msgStr)
                } catch (e: Exception) {
                    Log.e(TAG, "Error writing to client: ${e.message}")
                }
            }
        }
    }

    override fun onDestroy() {
        super.onDestroy()
        isRunning = false
        serviceScope.cancel()
        try {
            serverSocket?.close()
        } catch (e: Exception) {}
        Log.d(TAG, "Service destroyed")
    }

    private data class SocketWriter(val socket: Socket, val writer: PrintWriter)
}
