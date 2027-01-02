package expo.modules.musiqyoutube

import android.content.Intent
import android.os.Build
import expo.modules.kotlin.modules.Module
import expo.modules.kotlin.modules.ModuleDefinition
import java.io.File
import org.json.JSONObject

class MusiqYouTubeGuestEngineModule : Module() {
  @Volatile private var engineHandle: Long = 0L

  companion object {
    init {
      System.loadLibrary("sonora_yt_mobile_bridge")
    }
  }

  private external fun nativeCreate(dataDirectory: String, cacheDirectory: String): Long
  private external fun nativeSearch(handle: Long, query: String): String
  private external fun nativeCatalog(handle: Long, request: String): String
  private external fun nativeLoad(handle: Long, trackId: String, atMillis: Long): String
  private external fun nativePlay(handle: Long): String
  private external fun nativePause(handle: Long): String
  private external fun nativeSeek(handle: Long, atMillis: Long): String
  private external fun nativeSetGain(handle: Long, gain: Double): String
  private external fun nativeStatus(handle: Long): String
  private external fun nativeNextTokenRequest(handle: Long): String
  private external fun nativeProvideToken(handle: Long, binding: String, token: String?): String
  private external fun nativeDestroy(handle: Long)

  override fun definition() = ModuleDefinition {
    Name("MusiqYouTubeGuestEngine")

    AsyncFunction("initialize") {
      synchronized(this@MusiqYouTubeGuestEngineModule) {
        if (engineHandle == 0L) {
          val context = appContext.reactContext?.applicationContext
            ?: throw IllegalStateException("The Android app context is unavailable.")
          val dataDirectory = File(context.filesDir, "MusiqYouTubeGuestEngine")
          val cacheDirectory = File(context.cacheDir, "MusiqYouTubeGuestEngine")
          if (!dataDirectory.mkdirs() && !dataDirectory.isDirectory) {
            throw IllegalStateException("Could not create private music-engine storage.")
          }
          if (!cacheDirectory.mkdirs() && !cacheDirectory.isDirectory) {
            throw IllegalStateException("Could not create music-engine cache storage.")
          }
          engineHandle = nativeCreate(dataDirectory.absolutePath, cacheDirectory.absolutePath)
          if (engineHandle == 0L) throw IllegalStateException("The YouTube Music engine could not start.")
        }
      }
      true
    }

    AsyncFunction("search") { query: String -> nativeSearch(requireHandle(), query) }
    AsyncFunction("catalog") { request: String -> nativeCatalog(requireHandle(), request) }
    AsyncFunction("load") { trackId: String, atMillis: Double -> nativeLoad(requireHandle(), trackId, atMillis.toLong().coerceAtLeast(0L)) }
    AsyncFunction("play") {
      val response = nativePlay(requireHandle())
      if (isSuccessful(response)) startPlaybackService()
      response
    }
    AsyncFunction("pause") {
      val response = nativePause(requireHandle())
      if (isSuccessful(response)) stopPlaybackService()
      response
    }
    AsyncFunction("seek") { atMillis: Double -> nativeSeek(requireHandle(), atMillis.toLong().coerceAtLeast(0L)) }
    AsyncFunction("setGain") { gain: Double -> nativeSetGain(requireHandle(), gain) }
    AsyncFunction("status") { nativeStatus(requireHandle()) }
    AsyncFunction("nextTokenRequest") { nativeNextTokenRequest(requireHandle()) }
    AsyncFunction("provideToken") { binding: String, token: String? -> nativeProvideToken(requireHandle(), binding, token) }

    OnDestroy {
      synchronized(this@MusiqYouTubeGuestEngineModule) {
        if (engineHandle != 0L) {
          nativeDestroy(engineHandle)
          engineHandle = 0L
        }
      }
      stopPlaybackService()
    }
  }

  private fun requireHandle(): Long {
    val handle = engineHandle
    if (handle == 0L) throw IllegalStateException("The YouTube Music engine has not been initialized.")
    return handle
  }

  private fun isSuccessful(response: String): Boolean = try {
    JSONObject(response).optBoolean("ok", false)
  } catch (_: Exception) {
    false
  }

  private fun startPlaybackService() {
    val context = appContext.reactContext?.applicationContext ?: return
    val intent = Intent(context, YouTubeGuestPlaybackService::class.java)
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) context.startForegroundService(intent)
    else context.startService(intent)
  }

  private fun stopPlaybackService() {
    val context = appContext.reactContext?.applicationContext ?: return
    context.stopService(Intent(context, YouTubeGuestPlaybackService::class.java))
  }
}
