import ExpoModulesCore

public final class MusiqSpotifyPlaybackModule: Module {
  private func prepareKeepAliveTrack(durationSeconds: Double) throws -> String {
    let duration = min(max(durationSeconds.isFinite ? durationSeconds : 1, 1), 7_200)
    let sampleRate: UInt32 = 8_000
    let dataSize = UInt32((duration * Double(sampleRate) * 2).rounded())
    let fileLength = UInt64(44) + UInt64(dataSize)
    let fileManager = FileManager.default
    let cacheRoot = try fileManager.url(
      for: .cachesDirectory,
      in: .userDomainMask,
      appropriateFor: nil,
      create: true
    ).appendingPathComponent("musiq-rust-player", isDirectory: true)
    try fileManager.createDirectory(at: cacheRoot, withIntermediateDirectories: true)
    let outputUrl = cacheRoot.appendingPathComponent("silent-\(dataSize).wav")
    if let attributes = try? fileManager.attributesOfItem(atPath: outputUrl.path),
       (attributes[.size] as? NSNumber)?.uint64Value == fileLength {
      return outputUrl.absoluteString
    }

    var header = Data("RIFF".utf8)
    func appendLittleEndian<T: FixedWidthInteger>(_ value: T, to data: inout Data) {
      var littleEndian = value.littleEndian
      Swift.withUnsafeBytes(of: &littleEndian) { data.append(contentsOf: $0) }
    }
    appendLittleEndian(UInt32(36) + dataSize, to: &header)
    header.append(contentsOf: Data("WAVEfmt ".utf8))
    appendLittleEndian(UInt32(16), to: &header)
    appendLittleEndian(UInt16(1), to: &header)
    appendLittleEndian(UInt16(1), to: &header)
    appendLittleEndian(sampleRate, to: &header)
    appendLittleEndian(sampleRate * 2, to: &header)
    appendLittleEndian(UInt16(2), to: &header)
    appendLittleEndian(UInt16(16), to: &header)
    header.append(contentsOf: Data("data".utf8))
    appendLittleEndian(dataSize, to: &header)

    let temporaryUrl = outputUrl.appendingPathExtension("partial")
    try? fileManager.removeItem(at: temporaryUrl)
    guard fileManager.createFile(atPath: temporaryUrl.path, contents: header) else {
      throw NSError(domain: "MusiqSpotifyPlayback", code: -2, userInfo: [NSLocalizedDescriptionKey: "Could not create the silent background player source."])
    }
    let file = try FileHandle(forWritingTo: temporaryUrl)
    try file.truncate(atOffset: fileLength)
    try file.close()
    try? fileManager.removeItem(at: outputUrl)
    try fileManager.moveItem(at: temporaryUrl, to: outputUrl)
    return outputUrl.absoluteString
  }

  public func definition() -> ModuleDefinition {
    Name("MusiqSpotifyPlayback")

    AsyncFunction("prepareKeepAliveTrack") { (durationSeconds: Double) throws -> String in
      try self.prepareKeepAliveTrack(durationSeconds: durationSeconds)
    }

    AsyncFunction("startTrack") { (trackUri: String, accessToken: String, refreshToken: String, expiresAtMs: Double, durationSeconds: Double) throws -> String in
      var outputBuffer = [CChar](repeating: 0, count: 8 * 1024)
      var errorBuffer = [CChar](repeating: 0, count: 2048)
      let status = outputBuffer.withUnsafeMutableBufferPointer { outputPointer in
        errorBuffer.withUnsafeMutableBufferPointer { errorPointer in
          trackUri.withCString { trackUriPointer in
            accessToken.withCString { accessTokenPointer in
              refreshToken.withCString { refreshTokenPointer in
                musiq_spotify_start_track(
                  trackUriPointer,
                  accessTokenPointer,
                  refreshTokenPointer,
                  UInt64(max(0, expiresAtMs)),
                  durationSeconds,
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

    AsyncFunction("playerAction") { (action: String, value: String) throws -> String in
      var outputBuffer = [CChar](repeating: 0, count: 8 * 1024)
      var errorBuffer = [CChar](repeating: 0, count: 2048)
      let status = outputBuffer.withUnsafeMutableBufferPointer { outputPointer in
        errorBuffer.withUnsafeMutableBufferPointer { errorPointer in
          action.withCString { actionPointer in
            value.withCString { valuePointer in
              musiq_spotify_player_action(
                actionPointer,
                valuePointer,
                outputPointer.baseAddress,
                outputPointer.count,
                errorPointer.baseAddress,
                errorPointer.count
              )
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

    AsyncFunction("prepareTrack") { (trackUri: String, accessToken: String, refreshToken: String, expiresAtMs: Double, durationSeconds: Double) throws -> String in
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
      var sourceBuffer = [CChar](repeating: 0, count: 4096)
      let cachePath = cacheRoot.path
      let status = sourceBuffer.withUnsafeMutableBufferPointer { sourcePointer in
        errorBuffer.withUnsafeMutableBufferPointer { errorPointer in
          trackUri.withCString { trackUriPointer in
            accessToken.withCString { accessTokenPointer in
              refreshToken.withCString { refreshTokenPointer in
                cachePath.withCString { cachePathPointer in
                  musiq_spotify_prepare_track(
                    trackUriPointer,
                    accessTokenPointer,
                    refreshTokenPointer,
                    UInt64(max(0, expiresAtMs)),
                    durationSeconds,
                    cachePathPointer,
                    sourcePointer.baseAddress,
                    sourcePointer.count,
                    errorPointer.baseAddress,
                    errorPointer.count
                  )
                }
              }
            }
          }
        }
      }
      guard status == 0 else {
        let message = String(cString: errorBuffer)
        throw NSError(domain: "MusiqSpotifyPlayback", code: Int(status), userInfo: [NSLocalizedDescriptionKey: message])
      }
      let source = String(cString: sourceBuffer)
      return source.isEmpty ? outputUrl.absoluteString : source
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

    AsyncFunction("queryCatalog") { (operation: String, variablesJson: String, accessToken: String, refreshToken: String, expiresAtMs: Double) throws -> String in
      var outputBuffer = [CChar](repeating: 0, count: 2 * 1024 * 1024)
      var errorBuffer = [CChar](repeating: 0, count: 2048)
      let status = outputBuffer.withUnsafeMutableBufferPointer { outputPointer in
        errorBuffer.withUnsafeMutableBufferPointer { errorPointer in
          operation.withCString { operationPointer in
            variablesJson.withCString { variablesPointer in
              accessToken.withCString { accessTokenPointer in
                refreshToken.withCString { refreshTokenPointer in
                  musiq_spotify_query_catalog(
                    operationPointer,
                    variablesPointer,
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
      }
      guard status == 0 else {
        let message = String(cString: errorBuffer)
        throw NSError(domain: "MusiqSpotifyPlayback", code: Int(status), userInfo: [NSLocalizedDescriptionKey: message])
      }
      return String(cString: outputBuffer)
    }

    AsyncFunction("authAction") { (action: String, value: String) throws -> String in
      var outputBuffer = [CChar](repeating: 0, count: 16 * 1024)
      var errorBuffer = [CChar](repeating: 0, count: 2048)
      let status = outputBuffer.withUnsafeMutableBufferPointer { outputPointer in
        errorBuffer.withUnsafeMutableBufferPointer { errorPointer in
          action.withCString { actionPointer in
            value.withCString { valuePointer in
              musiq_spotify_auth_action(
                actionPointer,
                valuePointer,
                outputPointer.baseAddress,
                outputPointer.count,
                errorPointer.baseAddress,
                errorPointer.count
              )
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
