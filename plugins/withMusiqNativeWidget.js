const fs = require('fs');
const path = require('path');
const { withDangerousMod } = require('expo/config-plugins');

const sharedSwiftDirectory = path.resolve(__dirname, '../modules/musiq-widget-bridge/ios');
const sharedSwiftSources = [
  'MusiqAppGroupResolver.swift',
  'MusiqNowPlayingSnapshot.swift',
].map((fileName) => fs.readFileSync(path.join(sharedSwiftDirectory, fileName), 'utf8')).join('\n');

const nativeWidgetSource = `import WidgetKit
import SwiftUI
import UIKit
import Foundation

${sharedSwiftSources}

private let musiqTimelineKey = "__expo_widgets_MusiqNowPlaying_timeline"
private let musiqSnapshotFileName = "now-playing.json"
private let musiqWidgetDirectoryName = "MusiqNowPlaying"

struct MusiqNowPlayingEntry: TimelineEntry {
  let date: Date
  let trackId: String
  let title: String
  let artist: String
  let artworkUri: String
  let isPlaying: Bool
  let isDark: Bool
  let currentTime: Double
  let durationSeconds: Double

  init(snapshot: MusiqNowPlayingSnapshot) {
    date = snapshot.date
    trackId = snapshot.trackId
    title = snapshot.title
    artist = snapshot.artist
    artworkUri = snapshot.artworkUri
    isPlaying = snapshot.isPlaying
    isDark = snapshot.isDark
    currentTime = snapshot.currentTime
    durationSeconds = snapshot.durationSeconds
  }
}

struct MusiqNowPlayingProvider: TimelineProvider {
  func placeholder(in context: Context) -> MusiqNowPlayingEntry {
    MusiqNowPlayingEntry(
      date: Date(),
      trackId: "",
      title: "No Recently Played Music",
      artist: "",
      artworkUri: "",
      isPlaying: false,
      isDark: true,
      currentTime: 0,
      durationSeconds: 0
    )
  }

  func getSnapshot(in context: Context, completion: @escaping (MusiqNowPlayingEntry) -> Void) {
    completion(loadEntry() ?? placeholder(in: context))
  }

  func getTimeline(in context: Context, completion: @escaping (Timeline<MusiqNowPlayingEntry>) -> Void) {
    let entry = loadEntry() ?? placeholder(in: context)
    completion(Timeline(entries: [entry], policy: .never))
  }

  private func loadEntry() -> MusiqNowPlayingEntry? {
    guard let containerURL = MusiqAppGroupResolver.sharedContainerURL() else { return nil }

    let snapshotURL = containerURL
      .appendingPathComponent(musiqWidgetDirectoryName, isDirectory: true)
      .appendingPathComponent(musiqSnapshotFileName, isDirectory: false)
    if let data = try? Data(contentsOf: snapshotURL),
       let snapshot = try? JSONDecoder().decode(MusiqNowPlayingSnapshot.self, from: data) {
      return MusiqNowPlayingEntry(snapshot: snapshot)
    }

    // Read an existing Expo Widgets timeline once as a migration fallback.
    guard
      let groupIdentifier = MusiqAppGroupResolver.resolve(
        configuredIdentifier: Bundle.main.object(forInfoDictionaryKey: "ExpoWidgetsAppGroupIdentifier") as? String
      ),
      let defaults = UserDefaults(suiteName: groupIdentifier),
      let records = defaults.array(forKey: musiqTimelineKey) as? [[String: Any]],
      let record = records.max(by: { timestamp($0) < timestamp($1) }),
      let props = record["props"] as? [String: Any],
      let snapshot = try? MusiqNowPlayingSnapshot(props: props)
    else {
      return nil
    }
    return MusiqNowPlayingEntry(snapshot: snapshot)
  }

  private func timestamp(_ record: [String: Any]) -> Int {
    if let value = record["timestamp"] as? Int { return value }
    if let value = record["timestamp"] as? NSNumber { return value.intValue }
    return 0
  }
}

struct MusiqNowPlayingView: View {
  let entry: MusiqNowPlayingEntry

  private var artwork: UIImage? {
    guard let url = URL(string: entry.artworkUri), url.isFileURL else { return nil }
    return UIImage(contentsOfFile: url.path)
  }

  private var launchURL: URL? {
    guard !entry.trackId.isEmpty else { return URL(string: "musiqapp://widget") }
    var components = URLComponents()
    components.scheme = "musiqapp"
    components.host = "widget"
    components.path = "/play"
    components.queryItems = [URLQueryItem(name: "trackId", value: entry.trackId)]
    return components.url
  }

  private func actionURL(_ action: String) -> URL {
    var components = URLComponents()
    components.scheme = "musiqapp"
    components.host = "widget"
    components.path = "/action"
    components.queryItems = [
      URLQueryItem(name: "action", value: action),
      URLQueryItem(name: "trackId", value: entry.trackId),
    ]
    return components.url ?? URL(string: "musiqapp://widget")!
  }

  private var foreground: Color {
    entry.isDark
      ? Color(red: 0.97, green: 0.95, blue: 0.95)
      : Color(red: 0.14, green: 0.12, blue: 0.13)
  }

  private var secondaryForeground: Color {
    foreground.opacity(entry.isDark ? 0.72 : 0.68)
  }

  private var widgetBackground: LinearGradient {
    let colors = entry.isDark
      ? [Color(red: 0.22, green: 0.17, blue: 0.21), Color(red: 0.12, green: 0.12, blue: 0.15)]
      : [Color(red: 0.98, green: 0.78, blue: 0.76), Color(red: 0.96, green: 0.66, blue: 0.68)]
    return LinearGradient(colors: colors, startPoint: .topLeading, endPoint: .bottomTrailing)
  }

  var body: some View {
    if #available(iOS 17.0, *) {
      content.containerBackground(for: .widget) {
        widgetBackground
      }
    } else {
      content.background(widgetBackground)
    }
  }

  private var content: some View {
    ZStack {
      widgetBackground

      if entry.trackId.isEmpty {
        VStack(spacing: 10) {
          Image(systemName: "music.note")
            .font(.system(size: 28, weight: .semibold))
            .foregroundStyle(foreground)
          Text("No Recently Played Music")
            .font(.headline.weight(.bold))
            .foregroundStyle(foreground)
            .lineLimit(1)
        }
      } else {
        HStack(spacing: 14) {
          artworkView

          VStack(alignment: .leading, spacing: 0) {
            HStack {
              Spacer(minLength: 0)
              Image(systemName: "music.note")
                .font(.system(size: 18, weight: .semibold))
                .foregroundStyle(secondaryForeground)
            }

            Spacer(minLength: 3)

            VStack(alignment: .leading, spacing: 3) {
              Text(entry.title.isEmpty ? "Unknown Track" : entry.title)
                .font(.system(size: 17, weight: .bold))
                .foregroundStyle(foreground)
                .lineLimit(1)
                .minimumScaleFactor(0.78)
                .truncationMode(.tail)

              Text(entry.artist.isEmpty ? "Unknown Artist" : entry.artist)
                .font(.system(size: 14, weight: .medium))
                .foregroundStyle(secondaryForeground)
                .lineLimit(1)
                .truncationMode(.tail)
            }

            Spacer(minLength: 8)

            HStack(spacing: 0) {
              controlLink("backward.fill", action: "previous", label: "Previous track", size: 19)
              Spacer(minLength: 14)
              controlLink(entry.isPlaying ? "pause.fill" : "play.fill", action: "toggle", label: entry.isPlaying ? "Pause" : "Play", size: 23)
              Spacer(minLength: 14)
              controlLink("forward.fill", action: "next", label: "Next track", size: 19)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .foregroundStyle(foreground)
          }
        }
        .padding(12)
      }
    }
    .widgetURL(launchURL)
    .clipShape(RoundedRectangle(cornerRadius: 25, style: .continuous))
  }

  private func controlLink(_ symbol: String, action: String, label: String, size: CGFloat) -> some View {
    Link(destination: actionURL(action)) {
      Image(systemName: symbol)
        .font(.system(size: size, weight: .semibold))
        .foregroundStyle(foreground)
        .frame(width: 34, height: 34)
        .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .accessibilityLabel(label)
  }

  @ViewBuilder
  private var artworkView: some View {
    if let artwork {
      Image(uiImage: artwork)
        .resizable()
        .scaledToFill()
        .frame(width: 132, height: 132)
        .clipped()
        .clipShape(RoundedRectangle(cornerRadius: 19, style: .continuous))
    } else {
      ZStack {
        RoundedRectangle(cornerRadius: 19, style: .continuous)
          .fill(entry.isDark ? Color.white.opacity(0.10) : Color.white.opacity(0.33))
        Image(systemName: "music.note")
          .font(.system(size: 34, weight: .medium))
          .foregroundStyle(foreground)
      }
      .frame(width: 132, height: 132)
    }
  }
}

private func makeMusiqNowPlayingConfiguration() -> some WidgetConfiguration {
  StaticConfiguration(kind: "MusiqNowPlaying", provider: MusiqNowPlayingProvider()) { entry in
    MusiqNowPlayingView(entry: entry)
  }
  .configurationDisplayName("Musiqapp")
  .description("See and play the track currently on Musiqapp.")
  .supportedFamilies([.systemMedium])
}

struct MusiqNowPlaying: Widget {
  let name = "MusiqNowPlaying"

  var body: some WidgetConfiguration {
    makeMusiqNowPlayingConfiguration()
  }
}

@available(iOS 17.0, *)
struct MusiqNowPlayingModern: Widget {
  let name = "MusiqNowPlaying"

  var body: some WidgetConfiguration {
    makeMusiqNowPlayingConfiguration()
      .contentMarginsDisabled()
  }
}
`;

module.exports = function withMusiqNativeWidget(config) {
  return withDangerousMod(config, [
    'ios',
    (config) => {
      const widgetPath = path.join(
        config.modRequest.platformProjectRoot,
        'ExpoWidgetsTarget',
        'MusiqNowPlaying.swift'
      );

      if (!fs.existsSync(widgetPath)) {
        throw new Error('ExpoWidgetsTarget was not generated before withMusiqNativeWidget ran.');
      }

      fs.writeFileSync(widgetPath, nativeWidgetSource);

      const bundlePath = path.join(config.modRequest.platformProjectRoot, 'ExpoWidgetsTarget', 'index.swift');
      if (!fs.existsSync(bundlePath)) {
        throw new Error('ExpoWidgetsTarget/index.swift was not generated before withMusiqNativeWidget ran.');
      }

      const bundleSource = fs.readFileSync(bundlePath, 'utf8');
      const widgetReference = 'MusiqNowPlaying()';
      const widgetReferenceCount = bundleSource.split(widgetReference).length - 1;
      if (widgetReferenceCount !== 1) {
        throw new Error(`Expected one MusiqNowPlaying registration in ExpoWidgetsTarget/index.swift; found ${widgetReferenceCount}.`);
      }

      fs.writeFileSync(
        bundlePath,
        bundleSource.replace(
          widgetReference,
          'if #available(iOS 17.0, *) {\n      MusiqNowPlayingModern()\n    } else {\n      MusiqNowPlaying()\n    }'
        )
      );
      return config;
    },
  ]);
};
