import Foundation

struct MusiqNowPlayingSnapshot: Codable {
  let date: Date
  let trackId: String
  let title: String
  let artist: String
  let artworkUri: String
  let isPlaying: Bool
  let isDark: Bool
  let currentTime: Double
  let durationSeconds: Double

  init(props: [String: Any]) throws {
    guard let trackId = props["trackId"] as? String, !trackId.isEmpty else {
      throw MusiqWidgetSnapshotError.missingTrackIdentifier
    }

    self.date = Date()
    self.trackId = trackId
    self.title = props["title"] as? String ?? "Unknown Track"
    self.artist = props["artist"] as? String ?? "Unknown Artist"
    self.artworkUri = props["artworkUri"] as? String ?? ""
    self.isPlaying = props["isPlaying"] as? Bool ?? false
    self.isDark = props["isDark"] as? Bool ?? true
    self.currentTime = Self.number(props["currentTime"])
    self.durationSeconds = Self.number(props["durationSeconds"])
  }

  private static func number(_ value: Any?) -> Double {
    guard let number = value as? NSNumber, number.doubleValue.isFinite else { return 0 }
    return max(number.doubleValue, 0)
  }
}

enum MusiqWidgetSnapshotError: Error {
  case missingTrackIdentifier
}
