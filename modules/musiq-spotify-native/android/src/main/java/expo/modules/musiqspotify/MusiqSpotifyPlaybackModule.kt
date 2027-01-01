package expo.modules.musiqspotify

import android.net.Uri
import expo.modules.kotlin.modules.Module
import expo.modules.kotlin.modules.ModuleDefinition
import java.io.File
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.roundToLong

internal object SpotifyNativeBridge {
  init {
    System.loadLibrary("musiq_spotify_native")
  }

  external fun prepareTrack(
    trackUri: String,
    accessToken: String,
    refreshToken: String,
    expiresAtMs: Long,
    durationSeconds: Double,
    cacheDir: String,
  ): String

  external fun startTrack(
    trackUri: String,
    accessToken: String,
    refreshToken: String,
    expiresAtMs: Long,
    durationSeconds: Double,
  ): String

  external fun playerAction(action: String, value: String): String

  external fun loadPlaylistTracks(
    playlistUri: String,
    accessToken: String,
    refreshToken: String,
    expiresAtMs: Long,
  ): String

  external fun queryCatalog(
    operation: String,
    variablesJson: String,
    accessToken: String,
    refreshToken: String,
    expiresAtMs: Long,
  ): String

  external fun authAction(action: String, value: String): String
}

class MusiqSpotifyPlaybackModule : Module() {
  private fun prepareKeepAliveTrack(durationSeconds: Double): String {
    val context = appContext.reactContext ?: throw IllegalStateException("Android app context is unavailable.")
    val duration = durationSeconds.takeIf { it.isFinite() }?.coerceIn(1.0, 7_200.0) ?: 1.0
    val sampleRate = 8_000
    val dataSize = (duration * sampleRate * 2).roundToLong().coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
    val fileLength = 44L + dataSize
    val cacheDir = File(context.cacheDir, "musiq-rust-player")
    if (!cacheDir.exists() && !cacheDir.mkdirs()) {
      throw IllegalStateException("Could not create the Rust player cache directory.")
    }
    val output = File(cacheDir, "silent-$dataSize.wav")
    if (!output.isFile || output.length() != fileLength) {
      val header = ByteBuffer.allocate(44).order(ByteOrder.LITTLE_ENDIAN)
      header.put("RIFF".toByteArray(Charsets.US_ASCII))
      header.putInt(36 + dataSize)
      header.put("WAVEfmt ".toByteArray(Charsets.US_ASCII))
      header.putInt(16)
      header.putShort(1)
      header.putShort(1)
      header.putInt(sampleRate)
      header.putInt(sampleRate * 2)
      header.putShort(2)
      header.putShort(16)
      header.put("data".toByteArray(Charsets.US_ASCII))
      header.putInt(dataSize)
      RandomAccessFile(output, "rw").use { file ->
        file.setLength(0)
        file.write(header.array())
        file.setLength(fileLength)
      }
    }
    return Uri.fromFile(output).toString()
  }

  override fun definition() = ModuleDefinition {
    Name("MusiqSpotifyPlayback")

    AsyncFunction("prepareKeepAliveTrack") { durationSeconds: Double ->
      prepareKeepAliveTrack(durationSeconds)
    }

    AsyncFunction("startTrack") { trackUri: String, accessToken: String, refreshToken: String, expiresAtMs: Double, durationSeconds: Double ->
      SpotifyNativeBridge.startTrack(trackUri, accessToken, refreshToken, expiresAtMs.toLong(), durationSeconds)
    }

    AsyncFunction("playerAction") { action: String, value: String ->
      SpotifyNativeBridge.playerAction(action, value)
    }

    AsyncFunction("prepareTrack") { trackUri: String, accessToken: String, refreshToken: String, expiresAtMs: Double, durationSeconds: Double ->
      val context = appContext.reactContext ?: throw IllegalStateException("Android app context is unavailable.")
      val cacheDir = File(context.cacheDir, "musiq-spotify-audio")
      if (!cacheDir.exists() && !cacheDir.mkdirs()) {
        throw IllegalStateException("Could not create the Spotify audio cache.")
      }
      val trackId = trackUri.removePrefix("spotify:track:")
      val output = File(cacheDir, "spotify-$trackId.wav")
      if (output.isFile) Uri.fromFile(output).toString()
      else SpotifyNativeBridge.prepareTrack(trackUri, accessToken, refreshToken, expiresAtMs.toLong(), durationSeconds, cacheDir.absolutePath)
    }

    AsyncFunction("loadPlaylistTracks") { playlistUri: String, accessToken: String, refreshToken: String, expiresAtMs: Double ->
      SpotifyNativeBridge.loadPlaylistTracks(playlistUri, accessToken, refreshToken, expiresAtMs.toLong())
    }

    AsyncFunction("queryCatalog") { operation: String, variablesJson: String, accessToken: String, refreshToken: String, expiresAtMs: Double ->
      SpotifyNativeBridge.queryCatalog(operation, variablesJson, accessToken, refreshToken, expiresAtMs.toLong())
    }

    AsyncFunction("authAction") { action: String, value: String ->
      SpotifyNativeBridge.authAction(action, value)
    }
  }
}
