import ExpoModulesCore

public final class MusiqSpotifyPlaybackModule: Module {
  public func definition() -> ModuleDefinition {
    Name("MusiqSpotifyPlayback")

    AsyncFunction("prepareTrack") { (trackUri: String, accessToken: String, refreshToken: String, expiresAtMs: Double) throws -> String in
      guard let trackId = trackUri.split(separator: ":").last, trackUri.hasPrefix("spotify:track:") else {
        throw NSError(domain: "MusiqSpotifyPlayback", code: -1, userInfo: [NSLocalizedDescriptionKey: "Expected a Spotify track URI."])
      }
      let fileManager = FileManager.default
      let cacheRoot = try fileManager.url(
        for: .cachesDirectory,
        in: .userDomainMask,
        appropriateFor: nil,
        create: true
      ).appendingPathComponent("musiq-spotify-audio", isDirectory: true)
      try fileManager.createDirectory(at: cacheRoot, withIntermediateDirectories: true)
      let outputUrl = cacheRoot.appendingPathComponent("spotify-\(trackId).wav")
      if fileManager.fileExists(atPath: outputUrl.path) {
        return outputUrl.absoluteString
      }

      var errorBuffer = [CChar](repeating: 0, count: 2048)
      let cachePath = cacheRoot.path
      let status = errorBuffer.withUnsafeMutableBufferPointer { errorPointer in
        trackUri.withCString { trackUriPointer in
          accessToken.withCString { accessTokenPointer in
            refreshToken.withCString { refreshTokenPointer in
              cachePath.withCString { cachePathPointer in
                musiq_spotify_prepare_track(
                  trackUriPointer,
                  accessTokenPointer,
                  refreshTokenPointer,
                  UInt64(max(0, expiresAtMs)),
                  cachePathPointer,
                  errorPointer.baseAddress,
                  errorPointer.count
                )
              }
            }
          }
        }
      }
      guard status == 0 else {
        let message = String(cString: errorBuffer)
        throw NSError(domain: "MusiqSpotifyPlayback", code: Int(status), userInfo: [NSLocalizedDescriptionKey: message])
      }
      return outputUrl.absoluteString
    }

    AsyncFunction("loadPlaylistTracks") { (playlistUri: String, accessToken: String, refreshToken: String, expiresAtMs: Double) throws -> String in
      var outputBuffer = [CChar](repeating: 0, count: 512 * 1024)
      var errorBuffer = [CChar](repeating: 0, count: 2048)
      let status = outputBuffer.withUnsafeMutableBufferPointer { outputPointer in
        errorBuffer.withUnsafeMutableBufferPointer { errorPointer in
          playlistUri.withCString { playlistUriPointer in
            accessToken.withCString { accessTokenPointer in
              refreshToken.withCString { refreshTokenPointer in
                musiq_spotify_load_playlist_tracks(
                  playlistUriPointer,
                  accessTokenPointer,
                  refreshTokenPointer,
                  UInt64(max(0, expiresAtMs)),
                  outputPointer.baseAddress,
                  outputPointer.count,
                  errorPointer.baseAddress,
                  errorPointer.count
                )
              }
            }
          }
        }
      }
      guard status == 0 else {
        let message = String(cString: errorBuffer)
        throw NSError(domain: "MusiqSpotifyPlayback", code: Int(status), userInfo: [NSLocalizedDescriptionKey: message])
      }
      return String(cString: outputBuffer)
    }
  }
}
