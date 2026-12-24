import Foundation

public enum MusiqAppGroupResolver {
  private static let applicationGroupsEntitlement = "com.apple.security.application-groups"
  private static let codeSignatureLoadCommand: UInt32 = 0x1d
  private static let embeddedSignatureMagic: UInt32 = 0xfade0cc0
  private static let entitlementsSlot: UInt32 = 5
  private static let embeddedEntitlementsMagic: UInt32 = 0xfade7171

  public static func resolve(configuredIdentifier: String?) -> String? {
    guard let configuredIdentifier, !configuredIdentifier.isEmpty else { return nil }
    let signedGroups = readSignedApplicationGroups() ?? []

    if let matchingGroup = signedGroups
      .filter({ $0 == configuredIdentifier || $0.contains(configuredIdentifier) })
      .filter({ hasSharedContainer(for: $0) })
      .min(by: { $0.count < $1.count }) {
      return matchingGroup
    }

    if hasSharedContainer(for: configuredIdentifier) {
      return configuredIdentifier
    }

    let accessibleGroups = signedGroups.filter { hasSharedContainer(for: $0) }
    return accessibleGroups.count == 1 ? accessibleGroups.first : nil
  }

  public static func sharedContainerURL() -> URL? {
    let configuredIdentifier = Bundle.main.object(forInfoDictionaryKey: "ExpoWidgetsAppGroupIdentifier") as? String
    guard let resolvedIdentifier = resolve(configuredIdentifier: configuredIdentifier) else { return nil }
    return FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: resolvedIdentifier)
  }

  private static func hasSharedContainer(for identifier: String) -> Bool {
    FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: identifier) != nil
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

    let headerSize = magic == 0xfeedfacf ? 32 : 28
    guard let commandCountValue = uint32(header, at: 16, littleEndian: littleEndian) else { return nil }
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
}
