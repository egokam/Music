package expo.modules.musiqspotify

import android.net.Uri
import expo.modules.kotlin.modules.Module
import expo.modules.kotlin.modules.ModuleDefinition
import java.io.File

internal object SpotifyNativeBridge {
  init {
    System.loadLibrary("musiq_spotify_native")
  }

  external fun prepareTrack(
    trackUri: String,
    accessToken: String,
    refreshToken: String,
    expiresAtMs: Long,
    cacheDir: String,
  ): String

  external fun loadPlaylistTracks(
    playlistUri: String,
    accessToken: String,
    refreshToken: String,
    expiresAtMs: Long,
  ): String
}

class MusiqSpotifyPlaybackModule : Module() {
  override fun definition() = ModuleDefinition {
    Name("MusiqSpotifyPlayback")

    AsyncFunction("prepareTrack") { trackUri: String, accessToken: String, refreshToken: String, expiresAtMs: Double ->
      val context = appContext.reactContext ?: throw IllegalStateException("Android app context is unavailable.")
      val cacheDir = File(context.cacheDir, "musiq-spotify-audio")
      if (!cacheDir.exists() && !cacheDir.mkdirs()) {
        throw IllegalStateException("Could not create the Spotify audio cache.")
      }
      val trackId = trackUri.removePrefix("spotify:track:")
      val output = File(cacheDir, "spotify-$trackId.wav")
      if (!output.isFile) {
        SpotifyNativeBridge.prepareTrack(trackUri, accessToken, refreshToken, expiresAtMs.toLong(), cacheDir.absolutePath)
      }
      Uri.fromFile(output).toString()
    }

    AsyncFunction("loadPlaylistTracks") { playlistUri: String, accessToken: String, refreshToken: String, expiresAtMs: Double ->
      SpotifyNativeBridge.loadPlaylistTracks(playlistUri, accessToken, refreshToken, expiresAtMs.toLong())
    }
  }
}
