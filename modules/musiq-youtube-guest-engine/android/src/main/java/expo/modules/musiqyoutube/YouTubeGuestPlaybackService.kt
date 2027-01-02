package expo.modules.musiqyoutube

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.os.Build
import android.os.IBinder
import android.os.PowerManager

class YouTubeGuestPlaybackService : Service() {
  private var audioManager: AudioManager? = null
  private var audioFocusRequest: AudioFocusRequest? = null
  private var wakeLock: PowerManager.WakeLock? = null

  override fun onCreate() {
    super.onCreate()
    acquireWakeLock()
    acquireAudioFocus()
    ensureNotificationChannel()
    startForeground(NOTIFICATION_ID, createNotification())
  }

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int = START_NOT_STICKY

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onDestroy() {
    releaseAudioFocus()
    wakeLock?.let { lock ->
      if (lock.isHeld) lock.release()
    }
    wakeLock = null
    super.onDestroy()
  }

  private fun acquireWakeLock() {
    val manager = getSystemService(Context.POWER_SERVICE) as? PowerManager ?: return
    wakeLock = manager.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "$packageName:YouTubeGuestPlayback")
      .apply {
        setReferenceCounted(false)
        acquire()
      }
  }

  private fun acquireAudioFocus() {
    val manager = getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return
    audioManager = manager
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
      val attributes = AudioAttributes.Builder()
        .setUsage(AudioAttributes.USAGE_MEDIA)
        .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
        .build()
      val request = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
        .setAudioAttributes(attributes)
        .setOnAudioFocusChangeListener { }
        .build()
      audioFocusRequest = request
      manager.requestAudioFocus(request)
    } else {
      @Suppress("DEPRECATION")
      manager.requestAudioFocus(null, AudioManager.STREAM_MUSIC, AudioManager.AUDIOFOCUS_GAIN)
    }
  }

  private fun releaseAudioFocus() {
    val manager = audioManager ?: return
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
      audioFocusRequest?.let(manager::abandonAudioFocusRequest)
    } else {
      @Suppress("DEPRECATION")
      manager.abandonAudioFocus(null)
    }
    audioFocusRequest = null
    audioManager = null
  }

  private fun ensureNotificationChannel() {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
    val channel = NotificationChannel(
      CHANNEL_ID,
      "Music playback",
      NotificationManager.IMPORTANCE_LOW,
    ).apply {
      description = "Keeps YouTube Music playback active in the background."
      setShowBadge(false)
    }
    (getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager)
      .createNotificationChannel(channel)
  }

  private fun createNotification(): Notification = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
    Notification.Builder(this, CHANNEL_ID)
      .setSmallIcon(android.R.drawable.ic_media_play)
      .setContentTitle("Music")
      .setContentText("YouTube Music is playing")
      .setCategory(Notification.CATEGORY_TRANSPORT)
      .setOngoing(true)
      .build()
  } else {
    @Suppress("DEPRECATION")
    Notification.Builder(this)
      .setSmallIcon(android.R.drawable.ic_media_play)
      .setContentTitle("Music")
      .setContentText("YouTube Music is playing")
      .setCategory(Notification.CATEGORY_TRANSPORT)
      .setOngoing(true)
      .build()
  }

  companion object {
    private const val CHANNEL_ID = "musiq_youtube_guest_playback"
    private const val NOTIFICATION_ID = 5372
  }
}
