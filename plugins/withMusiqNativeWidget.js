const fs = require('fs');
const path = require('path');
const { withDangerousMod } = require('expo/config-plugins');

const appGroupResolverSource = String.raw`private enum MusiqSignedAppGroupResolver {
  private static let applicationGroupsEntitlement = "com.apple.security.application-groups"
  private static let codeSignatureLoadCommand: UInt32 = 0x1d
  private static let embeddedSignatureMagic: UInt32 = 0xfade0cc0
  private static let entitlementsSlot: UInt32 = 5
  private static let embeddedEntitlementsMagic: UInt32 = 0xfade7171

  static func resolve(configuredIdentifier: String?) -> String? {
    guard let configuredIdentifier, !configuredIdentifier.isEmpty else { return nil }
    guard let signedGroups = readSignedApplicationGroups() else { return nil }

    if signedGroups.contains(configuredIdentifier) {
      return configuredIdentifier
    }

    return signedGroups
      // SideStore and other free-signing tools may add a team-specific prefix
      // to an App Group identifier when they re-sign the app and extension.
      // Match the configured group anywhere in the signed value so both
      // targets still resolve the same shared container.
      .filter { $0.contains(configuredIdentifier) }
      .min { $0.count < $1.count }
  }

  private static func readSignedApplicationGroups() -> [String]? {
    guard
      let executableURL = Bundle.main.executableURL,
      let file = try? FileHandle(forReadingFrom: executableURL)
    else {
      return nil
    }
    defer { try? file.close() }

    guard let header = read(file, at: 0, count: 32) else { return nil }
    guard
      let littleMagic = uint32(header, at: 0, littleEndian: true),
      let bigMagic = uint32(header, at: 0, littleEndian: false)
    else {
      return nil
    }
    let magic: UInt32
    let littleEndian: Bool
    if littleMagic == 0xfeedfacf || littleMagic == 0xfeedface {
      magic = littleMagic
      littleEndian = true
    } else if bigMagic == 0xfeedfacf || bigMagic == 0xfeedface {
      magic = bigMagic
      littleEndian = false
    } else {
      return nil
    }

    let is64Bit = magic == 0xfeedfacf
    let headerSize = is64Bit ? 32 : 28
    guard let commandCountValue = uint32(header, at: 16, littleEndian: littleEndian) else {
      return nil
    }
    let commandCount = min(Int(commandCountValue), 4096)
    var commandOffset = headerSize

    for _ in 0..<commandCount {
      guard
        let commandHeader = read(file, at: commandOffset, count: 8),
        let command = uint32(commandHeader, at: 0, littleEndian: littleEndian),
        let commandSizeValue = uint32(commandHeader, at: 4, littleEndian: littleEndian)
      else {
        return nil
      }
      let commandSize = Int(commandSizeValue)
      guard commandSize >= 8, commandOffset <= Int.max - commandSize else { return nil }

      if command == codeSignatureLoadCommand {
        guard
          commandSize >= 16,
          let signatureCommand = read(file, at: commandOffset, count: 16),
          let signatureOffsetValue = uint32(signatureCommand, at: 8, littleEndian: littleEndian),
          let signatureSizeValue = uint32(signatureCommand, at: 12, littleEndian: littleEndian)
        else {
          return nil
        }
        let signatureOffset = Int(signatureOffsetValue)
        let signatureSize = Int(signatureSizeValue)
        guard signatureSize > 0, signatureSize <= 64 * 1024 * 1024,
              let signature = read(file, at: signatureOffset, count: signatureSize)
        else {
          return nil
        }
        return applicationGroups(in: signature)
      }

      commandOffset += commandSize
    }

    return nil
  }

  private static func applicationGroups(in signature: Data) -> [String]? {
    guard
      let signatureMagic = uint32(signature, at: 0, littleEndian: false),
      signatureMagic == embeddedSignatureMagic,
      let signatureLengthValue = uint32(signature, at: 4, littleEndian: false),
      let slotCountValue = uint32(signature, at: 8, littleEndian: false)
    else {
      return nil
    }
    let signatureLength = Int(signatureLengthValue)
    let slotCount = min(Int(slotCountValue), 4096)
    guard signatureLength >= 12, signatureLength <= signature.count,
          12 + slotCount * 8 <= signatureLength
    else {
      return nil
    }

    for slotIndex in 0..<slotCount {
      let indexOffset = 12 + slotIndex * 8
      guard
        let slotType = uint32(signature, at: indexOffset, littleEndian: false),
        let blobOffsetValue = uint32(signature, at: indexOffset + 4, littleEndian: false)
      else {
        return nil
      }
      guard slotType == entitlementsSlot else { continue }

      let blobOffset = Int(blobOffsetValue)
      guard
        let blobMagic = uint32(signature, at: blobOffset, littleEndian: false),
        blobMagic == embeddedEntitlementsMagic,
        let blobLengthValue = uint32(signature, at: blobOffset + 4, littleEndian: false)
      else {
        return nil
      }
      let blobLength = Int(blobLengthValue)
      guard blobLength >= 8, blobOffset <= signatureLength - blobLength else { return nil }

      let plistData = signature.subdata(in: (blobOffset + 8)..<(blobOffset + blobLength))
      guard
        let plist = try? PropertyListSerialization.propertyList(from: plistData, options: [], format: nil),
        let entitlements = plist as? [String: Any]
      else {
        return nil
      }
      return entitlements[applicationGroupsEntitlement] as? [String] ?? []
    }

    return []
  }

  private static func read(_ file: FileHandle, at offset: Int, count: Int) -> Data? {
    guard offset >= 0, count >= 0 else { return nil }
    do {
      try file.seek(toOffset: UInt64(offset))
      guard let data = try file.read(upToCount: count), data.count == count else { return nil }
      return data
    } catch {
      return nil
    }
  }

  private static func uint32(_ data: Data, at offset: Int, littleEndian: Bool) -> UInt32? {
    guard offset >= 0, offset <= data.count - 4 else { return nil }
    let bytes = (0..<4).map { UInt32(data[offset + $0]) }
    if littleEndian {
      return bytes[0] | (bytes[1] << 8) | (bytes[2] << 16) | (bytes[3] << 24)
    }
    return (bytes[0] << 24) | (bytes[1] << 16) | (bytes[2] << 8) | bytes[3]
  }
}`;

const nativeWidgetSource = `import WidgetKit
import SwiftUI
import UIKit
import Foundation

${appGroupResolverSource}

private let musiqTimelineKey = "__expo_widgets_MusiqNowPlaying_timeline"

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
    guard
      let appGroupIdentifier = MusiqSignedAppGroupResolver.resolve(
        configuredIdentifier: Bundle.main.object(forInfoDictionaryKey: "ExpoWidgetsAppGroupIdentifier") as? String
      ),
      let defaults = UserDefaults(suiteName: appGroupIdentifier),
      let records = defaults.array(forKey: musiqTimelineKey) as? [[String: Any]],
      let record = records.max(by: { timestamp($0) < timestamp($1) }),
      let props = record["props"] as? [String: Any]
    else {
      return nil
    }

    let timestampValue = timestamp(record)
    return MusiqNowPlayingEntry(
      date: Date(timeIntervalSince1970: Double(timestampValue) / 1000),
      trackId: props["trackId"] as? String ?? "",
      title: props["title"] as? String ?? "Unknown Track",
      artist: props["artist"] as? String ?? "Unknown Artist",
      artworkUri: props["artworkUri"] as? String ?? "",
      isPlaying: props["isPlaying"] as? Bool ?? false,
      isDark: props["isDark"] as? Bool ?? true,
      currentTime: number(props["currentTime"]),
      durationSeconds: number(props["durationSeconds"])
    )
  }

  private func timestamp(_ record: [String: Any]) -> Int {
    if let value = record["timestamp"] as? Int { return value }
    if let value = record["timestamp"] as? NSNumber { return value.intValue }
    return 0
  }

  private func number(_ value: Any?) -> Double {
    if let value = value as? Double { return value }
    if let value = value as? NSNumber { return value.doubleValue }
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
      content
        .containerBackground(for: .widget) {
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

struct MusiqNowPlaying: Widget {
  let name = "MusiqNowPlaying"

  var body: some WidgetConfiguration {
    StaticConfiguration(kind: name, provider: MusiqNowPlayingProvider()) { entry in
      MusiqNowPlayingView(entry: entry)
    }
    .configurationDisplayName("Musiqapp")
    .description("See and play the track currently on Musiqapp.")
    .supportedFamilies([.systemMedium])
    .contentMarginsDisabled()
  }
}
`;

module.exports = function withMusiqNativeWidget(config) {
  return withDangerousMod(config, [
    'ios',
    (config) => {
      const projectRoot = path.resolve(config.modRequest.platformProjectRoot, '..');
      const storagePath = path.join(projectRoot, 'node_modules', 'expo-widgets', 'ios', 'WidgetsStorage.swift');
      if (!fs.existsSync(storagePath)) {
        throw new Error('expo-widgets WidgetsStorage.swift was not found; the widget app group cannot be resolved at runtime.');
      }

      let storageSource = fs.readFileSync(storagePath, 'utf8');
      const resolverMarker = 'private enum MusiqSignedAppGroupResolver {';
      const storageDeclaration = 'public enum WidgetsStorage {';
      const staticGroupDeclaration = 'public static var appGroupIdentifier: String? = Bundle.main.object(forInfoDictionaryKey: "ExpoWidgetsAppGroupIdentifier") as? String';
      const resolvedGroupDeclaration = 'public static var appGroupIdentifier: String? = MusiqSignedAppGroupResolver.resolve(configuredIdentifier: Bundle.main.object(forInfoDictionaryKey: "ExpoWidgetsAppGroupIdentifier") as? String)';

      if (!storageSource.includes(resolverMarker)) {
        if (!storageSource.includes(storageDeclaration)) {
          throw new Error('expo-widgets WidgetsStorage.swift changed unexpectedly; refusing to apply an unsafe app-group patch.');
        }
        storageSource = storageSource.replace(storageDeclaration, `${appGroupResolverSource}\n\n${storageDeclaration}`);
      }

      if (storageSource.includes(staticGroupDeclaration)) {
        storageSource = storageSource.replace(staticGroupDeclaration, resolvedGroupDeclaration);
      } else if (!storageSource.includes(resolvedGroupDeclaration)) {
        throw new Error('expo-widgets app-group declaration changed unexpectedly; refusing to apply an unsafe patch.');
      }
      if (!storageSource.startsWith('import Foundation')) {
        storageSource = `import Foundation\n${storageSource}`;
      }
      fs.writeFileSync(storagePath, storageSource);

      const widgetPath = path.join(
        config.modRequest.platformProjectRoot,
        'ExpoWidgetsTarget',
        'MusiqNowPlaying.swift'
      );

      if (!fs.existsSync(path.dirname(widgetPath))) {
        throw new Error('ExpoWidgetsTarget was not generated before withMusiqNativeWidget ran.');
      }

      fs.writeFileSync(widgetPath, nativeWidgetSource);
      return config;
    },
  ]);
};
