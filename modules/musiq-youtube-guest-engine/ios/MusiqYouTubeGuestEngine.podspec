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
  s.source_files = 'ios/**/*.{h,swift}'
  s.public_header_files = 'ios/include/MusiqYouTubeGuestEngine.h'
  s.preserve_paths = 'scripts/build-ios-rust.sh', 'rust/**/*'
  s.dependency 'ExpoModulesCore'
  s.frameworks = 'AVFoundation', 'AudioToolbox', 'CoreAudio', 'MediaPlayer', 'Security', 'SystemConfiguration'
  s.libraries = 'c++'
  s.pod_target_xcconfig = {
    'SWIFT_OBJC_BRIDGING_HEADER' => '$(PODS_TARGET_SRCROOT)/ios/include/MusiqYouTubeGuestEngine-Bridging-Header.h',
    'LIBRARY_SEARCH_PATHS' => '$(PODS_TARGET_SRCROOT)/ios/build/$(PLATFORM_NAME)-$(CURRENT_ARCH)',
    'OTHER_LDFLAGS' => '$(inherited) -lsonora_yt_mobile_bridge'
  }
  s.script_phase = {
    :name => 'Build YouTube guest Rust engine',
    :execution_position => :before_compile,
    :script => 'bash "${PODS_TARGET_SRCROOT}/scripts/build-ios-rust.sh" "${PLATFORM_NAME}" "${CURRENT_ARCH}"'
  }
end
