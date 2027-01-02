import AVFoundation
import ExpoModulesCore
import Foundation

public final class MusiqYouTubeGuestEngineModule: Module {
  private let handleLock = NSLock()
  private var engineHandle: UInt64 = 0

  public func definition() -> ModuleDefinition {
    Name("MusiqYouTubeGuestEngine")

    AsyncFunction("initialize") { () throws -> Bool in
      try self.initializeEngine()
      return true
    }

    AsyncFunction("search") { (query: String) throws -> String in
      try self.withHandle { handle in
        self.consume(query.withCString { musiq_yt_guest_engine_search(handle, $0) })
      }
    }

    AsyncFunction("catalog") { (request: String) throws -> String in
      try self.withHandle { handle in
        self.consume(request.withCString { musiq_yt_guest_engine_catalog(handle, $0) })
      }
    }

    AsyncFunction("load") { (trackId: String, atMillis: Double) throws -> String in
      try self.withHandle { handle in
        self.consume(trackId.withCString { musiq_yt_guest_engine_load(handle, $0, UInt64(max(0, atMillis))) })
      }
    }

    AsyncFunction("play") { () throws -> String in
      try self.withHandle { self.consume(musiq_yt_guest_engine_play($0)) }
    }

    AsyncFunction("pause") { () throws -> String in
      try self.withHandle { self.consume(musiq_yt_guest_engine_pause($0)) }
    }

    AsyncFunction("seek") { (atMillis: Double) throws -> String in
      try self.withHandle { self.consume(musiq_yt_guest_engine_seek($0, UInt64(max(0, atMillis)))) }
    }

    AsyncFunction("setGain") { (gain: Double) throws -> String in
      try self.withHandle { self.consume(musiq_yt_guest_engine_set_gain($0, Float(gain))) }
    }

    AsyncFunction("status") { () throws -> String in
      try self.withHandle { self.consume(musiq_yt_guest_engine_status($0)) }
    }

    AsyncFunction("nextTokenRequest") { () throws -> String in
      try self.withHandle { self.consume(musiq_yt_guest_engine_next_token_request($0)) }
    }

    AsyncFunction("provideToken") { (binding: String, token: String?) throws -> String in
      try self.withHandle { handle in
        let response = binding.withCString { bindingPointer in
          if let token {
            return token.withCString { musiq_yt_guest_engine_provide_token(handle, bindingPointer, $0) }
          }
          return musiq_yt_guest_engine_provide_token(handle, bindingPointer, nil)
        }
        return self.consume(response)
      }
    }

    OnDestroy {
      self.handleLock.lock()
      defer { self.handleLock.unlock() }
      if self.engineHandle != 0 {
        musiq_yt_guest_engine_destroy(self.engineHandle)
        self.engineHandle = 0
      }
    }
  }

  private func initializeEngine() throws {
    handleLock.lock()
    defer { handleLock.unlock() }
    if engineHandle != 0 { return }

    let fileManager = FileManager.default
    guard let supportRoot = fileManager.urls(for: .applicationSupportDirectory, in: .userDomainMask).first,
          let cacheRoot = fileManager.urls(for: .cachesDirectory, in: .userDomainMask).first else {
      throw NSError(domain: "MusiqYouTubeGuestEngine", code: 1, userInfo: [NSLocalizedDescriptionKey: "The app's private storage is unavailable."])
    }
    let dataDirectory = supportRoot.appendingPathComponent("MusiqYouTubeGuestEngine", isDirectory: true)
    let cacheDirectory = cacheRoot.appendingPathComponent("MusiqYouTubeGuestEngine", isDirectory: true)
    try fileManager.createDirectory(at: dataDirectory, withIntermediateDirectories: true)
    try fileManager.createDirectory(at: cacheDirectory, withIntermediateDirectories: true)

    let session = AVAudioSession.sharedInstance()
    try session.setCategory(.playback, mode: .default, options: [.allowAirPlay, .allowBluetoothA2DP])
    try session.setActive(true)

    let created = dataDirectory.path.withCString { dataPath in
      cacheDirectory.path.withCString { cachePath in
        musiq_yt_guest_engine_create(dataPath, cachePath)
      }
    }
    guard created != 0 else {
      let detail = consume(musiq_yt_guest_engine_last_error())
      throw NSError(domain: "MusiqYouTubeGuestEngine", code: 2, userInfo: [NSLocalizedDescriptionKey: detail])
    }
    engineHandle = created
  }

  private func withHandle<T>(_ operation: (UInt64) throws -> T) throws -> T {
    handleLock.lock()
    defer { handleLock.unlock() }
    let handle = engineHandle
    guard handle != 0 else {
      throw NSError(domain: "MusiqYouTubeGuestEngine", code: 3, userInfo: [NSLocalizedDescriptionKey: "The YouTube Music engine has not been initialized."])
    }
    return try operation(handle)
  }

  private func consume(_ pointer: UnsafeMutablePointer<CChar>?) -> String {
    guard let pointer else { return "{\"ok\":false,\"error\":\"The Rust engine returned no response.\"}" }
    defer { musiq_yt_guest_engine_free_string(pointer) }
    return String(cString: pointer)
  }
}
