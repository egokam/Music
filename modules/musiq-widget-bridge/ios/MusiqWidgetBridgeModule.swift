import ExpoModulesCore
import Foundation
import WidgetKit

public final class MusiqWidgetBridgeModule: Module {
  private let widgetName = "MusiqNowPlaying"
  private let widgetDirectoryName = "MusiqNowPlaying"
  private let snapshotFileName = "now-playing.json"

  public func definition() -> ModuleDefinition {
    Name("MusiqWidgetBridge")

    Constant("widgetDirectory") {
      self.widgetDirectoryURL()?.absoluteString
    }

    Function("publishSnapshot") { (props: [String: Any]) throws -> Bool in
      guard let directoryURL = self.widgetDirectoryURL() else {
        throw NSError(
          domain: "MusiqWidgetBridge",
          code: 1,
          userInfo: [NSLocalizedDescriptionKey: "The signed app has no accessible shared App Group container."]
        )
      }

      let snapshot = try MusiqNowPlayingSnapshot(props: props)
      let encoder = JSONEncoder()
      let data = try encoder.encode(snapshot)
      let fileURL = directoryURL.appendingPathComponent(self.snapshotFileName, isDirectory: false)
      try data.write(to: fileURL, options: .atomic)

      WidgetCenter.shared.reloadTimelines(ofKind: self.widgetName)
      return true
    }
  }

  private func widgetDirectoryURL() -> URL? {
    guard let containerURL = MusiqAppGroupResolver.sharedContainerURL() else { return nil }
    let directoryURL = containerURL.appendingPathComponent(widgetDirectoryName, isDirectory: true)
    do {
      try FileManager.default.createDirectory(at: directoryURL, withIntermediateDirectories: true)
      return directoryURL
    } catch {
      return nil
    }
  }
}
