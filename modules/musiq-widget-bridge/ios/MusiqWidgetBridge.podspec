require 'json'

package = JSON.parse(File.read(File.join(__dir__, '..', 'package.json')))

Pod::Spec.new do |s|
  s.name = 'MusiqWidgetBridge'
  s.version = package['version']
  s.summary = 'Native App Group bridge for Musiqapp WidgetKit state.'
  s.description = s.summary
  s.license = { :type => 'MIT' }
  s.author = 'Egokam'
  s.homepage = 'https://github.com/egokam/Music'
  s.platforms = { :ios => '16.4' }
  s.swift_version = '5.9'
  s.source = { :git => 'https://github.com/egokam/Music.git', :tag => s.version.to_s }
  s.static_framework = true

  s.source_files = '**/*.{h,m,swift}'
  s.dependency 'ExpoModulesCore'
  s.pod_target_xcconfig = {
    'DEFINES_MODULE' => 'YES',
    'SWIFT_COMPILATION_MODE' => 'wholemodule'
  }
end
