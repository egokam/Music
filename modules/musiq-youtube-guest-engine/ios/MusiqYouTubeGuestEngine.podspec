Pod::Spec.new do |s|
  s.name = 'MusiqYouTubeGuestEngine'
  s.version = '0.1.0'
  s.summary = 'Rust YouTube Music guest catalog and playback bridge for Music.'
  s.description = s.summary
  s.license = { :type => 'GPL-3.0-or-later' }
  s.author = 'Ego Dev'
  s.homepage = 'https://github.com/egokam/MusicLocal'
  s.source = { :git => 'https://github.com/egokam/MusicLocal.git', :tag => 'v0.1.0' }
  s.platform = :ios, '16.0'
  s.swift_version = '5.9'
  s.static_framework = true
  s.source_files = '*.swift', 'include/MusiqYouTubeGuestEngine.h'
  s.public_header_files = 'include/MusiqYouTubeGuestEngine.h'
  s.dependency 'ExpoModulesCore'
  s.frameworks = 'AVFoundation', 'AudioToolbox', 'CoreAudio', 'MediaPlayer', 'Security', 'SystemConfiguration'
  s.libraries = 'c++'
  s.pod_target_xcconfig = {
    'LIBRARY_SEARCH_PATHS[sdk=iphoneos*]' => '$(inherited) $(PODS_TARGET_SRCROOT)/build/iphoneos-arm64',
    'LIBRARY_SEARCH_PATHS[sdk=iphonesimulator*]' => '$(inherited) $(PODS_TARGET_SRCROOT)/build/iphonesimulator-$(CURRENT_ARCH)'
  }
  # This is a static framework, so its target-level linker flags are not
  # propagated to the app's final link. Force-load the Rust archive from the
  # user target, where its C symbols are referenced by the Swift module.
  s.user_target_xcconfig = {
    'OTHER_LDFLAGS[sdk=iphoneos*]' => '$(inherited) -force_load $(SRCROOT)/../modules/musiq-youtube-guest-engine/ios/build/iphoneos-arm64/libsonora_yt_mobile_bridge.a',
    'OTHER_LDFLAGS[sdk=iphonesimulator*]' => '$(inherited) -force_load $(SRCROOT)/../modules/musiq-youtube-guest-engine/ios/build/iphonesimulator-$(CURRENT_ARCH)/libsonora_yt_mobile_bridge.a'
  }
  s.script_phase = {
    :name => 'Build YouTube guest Rust engine',
    :execution_position => :before_compile,
    :script => 'bash "${PODS_TARGET_SRCROOT}/../scripts/build-ios-rust.sh" "${PLATFORM_NAME}" "${CURRENT_ARCH}"',
    :output_files => ['${PODS_TARGET_SRCROOT}/build/${PLATFORM_NAME}-${CURRENT_ARCH}/libsonora_yt_mobile_bridge.a']
  }
end
