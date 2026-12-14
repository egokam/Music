<div align="center">

<img src="./.github/readme-icon.svg" alt="" width="60" height="60">

<h1>Music</h1>

<p align="center">
  <a href="https://sonorahq.org/changelog">Changelog</a>
  ·
  <a href="https://sonorahq.org/docs">Docs</a>
  ·
  <a href="https://sonorahq.org/docs/roadmap">Roadmap</a>
  ·
  <a href="https://sonorahq.org/faq">FAQ</a>
</p>

[![Build](https://img.shields.io/github/actions/workflow/status/sonorahq/music/release.yml?style=flat-square&label=build)](https://github.com/sonorahq/music/actions/workflows/release.yml)
[![License](https://img.shields.io/github/license/sonorahq/music?style=flat-square&label=license&cacheSeconds=3600)](./COPYING)
![Installs](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fsonora-stats.nolight.dev%2Fcount&query=%24.count&label=Installs&color=blue&style=flat-square)
\
[![Discord](https://img.shields.io/badge/Discord-5865F2?style=for-the-badge&logo=discord&logoColor=white)](https://discord.gg/a8N8Tx23rV)
[![Matrix](https://img.shields.io/badge/Matrix-000000?style=for-the-badge&logo=matrix&logoColor=white)](https://matrix.to/#/#music:nolight.dev)
[![Support us](https://img.shields.io/badge/Support_us-FF5E5B?style=for-the-badge&logo=ko-fi&logoColor=white)](https://ko-fi.com/R5A72AGYNZ)

### A native, familiar music streaming client

Stream from your favorite services and play local files — all in one **native** app.
</div>

<div align="center">
    <table>
      <tr>
        <td colspan="2">
          <img width="1660" height="1030" alt="Fullscreen lyrics of The Emptiness Machine" src="./.github/screenshots/now-playing.png" />
        </td>
      </tr>
      <tr>
        <td width="50%">
          <img width="1660" height="1030" alt="The Eternal Blue album with the queue open" src="./.github/screenshots/album.png" />
        </td>
        <td width="50%">
          <img width="1660" height="1030" alt="The Kinokoteikoku artist page with romanized lyrics" src="./.github/screenshots/artist.png" />
        </td>
      </tr>
    </table>
</div>
<div align="center">
    <sub>
      Adaptive themes are optional. Everything is (or will be) customizable.
    </sub>
</div>

> [!IMPORTANT]
> **Music is not a piracy tool.**
>
> Music is not a platform for obtaining or sharing copyrighted material. We will not implement any functions that can be used to export decrypted streams, DRM licenses, content keys, or to convert protected streams into media files.
>
> Music is not designed to circumvent subscriptions or other restrictions put in place by music streaming platforms. If the service demands that you have a valid subscription in order to play back their tracks, so will Music.
>
> Features aimed at ripping, downloading, distributing, or gaining access to protected streaming content are out of scope for the project.

## Installation

### macOS

Install with [Brew](https://brew.sh/):

```sh
brew install --cask nolight132/tap/music
```

Or install the [disk image](https://github.com/sonorahq/music/releases/latest), which updates itself.

### Linux

#### Arch

Install from the AUR with your AUR helper of choice:

```sh
yay -S music-bin
```

Or:

```sh
yay -S music
```

#### Flatpak

```sh
flatpak install --user https://sonorahq.github.io/music/music.flatpakref
```

#### Snap

Install from the [Snap Store](https://snapcraft.io/music):

```sh
sudo snap install music
```

#### AppImage

Download from the [latest release](https://github.com/sonorahq/music/releases/latest), make it executable and run
it:

```sh
chmod +x music-*.AppImage
./music-*.AppImage
```

#### Other distributions

Some distributions package Music themselves. [Repology](https://repology.org/project/music/versions) lists them.

[![Packaging status](https://repology.org/badge/vertical-allrepos/music.svg)](https://repology.org/project/music/versions)

### Nix

Pick a channel with the input's ref and install `inputs.music.packages.${system}.default`:

```nix
inputs.music.url = "github:sonorahq/music/stable";   # the latest release
inputs.music.url = "github:sonorahq/music/nightly";  # the nightly
inputs.music.url = "github:sonorahq/music";          # main
```

Every channel is built for x86_64-linux and aarch64-linux and pushed to a binary cache, and `stable` only moves to a
release once its build is there. Trust the cache and Nix downloads Music instead of compiling it:

```nix
nix.settings = {
  extra-substituters = [ "https://sonora.cachix.org" ];
  extra-trusted-public-keys = [ "sonora.cachix.org-1:qbPeDsvZPbwUWHpQS5Oe0bjz5oHAVscHem+MCzwrc9Q=" ];
};
```

Building from source on macOS needs Xcode added to the Nix store, because the shaders compile with Apple's Metal compiler.

Configuration with NixOS or Home Manager is provided by the module under `programs.music`.

```nix
{ inputs, ... }: {
  imports = [ inputs.music.nixosModules.default ]; # NixOS
  # imports = [ inputs.music.homeModules.default ]; # Home Manager
  programs.music = {
    enable = true;
    settings = {
      general.provider = "youtube";
      playback.gapless = true;
      appearance.theme = "dark";
    };
  };
}
```

### Windows

#### WinGet

Install with [WinGet](https://github.com/microsoft/winget-cli), which comes with Windows 10 and 11:

```powershell
winget install SonoraHQ.Music
```

#### Installer

Download and run the [installer](https://github.com/sonorahq/music/releases/latest/download/Music-Setup.exe),
or the [ARM installer](https://github.com/sonorahq/music/releases/latest/download/Music-Setup-arm64.exe)
on Windows on ARM.

#### Portable

Download the latest `windows-msvc.exe` for your architecture from [Releases](https://github.com/sonorahq/music/releases/latest).

### Nightly

[Nightly builds](https://github.com/sonorahq/music/releases/tag/nightly-build) are available.

```sh
brew install --cask nolight132/tap/music-nightly
yay -S music-nightly-bin
nix run github:sonorahq/music/nightly
```

## Community

Feel free to join our [Discord](https://discord.gg/a8N8Tx23rV) server and [Matrix](https://matrix.to/#/#music:nolight.dev) space.
Discord is the primary one, but we do have a Matrix bridge.

## Translations

<!-- i18n:start -->

| Language | Translated | Coverage |
| --- | --- | --- |
| English (`en-US`) | 1682/1682 | 100% |
| Deutsch (`de`) | 1428/1682 | 85% |
| Español (`es`) | 1674/1682 | 100% |
| Català (`ca`) | 1435/1682 | 85% |
| Français (`fr`) | 1402/1682 | 83% |
| Italiano (`it`) | 1402/1682 | 83% |
| Bahasa Indonesia (`id`) | 1587/1682 | 94% |
| 日本語 (`ja`) | 1402/1682 | 83% |
| 한국어 (`ko`) | 1674/1682 | 100% |
| Русский (`ru`) | 1474/1682 | 88% |
| Українська (`uk`) | 1421/1682 | 84% |
| Polski (`pl`) | 1402/1682 | 83% |
| Čeština (`cs`) | 1503/1682 | 89% |
| Português (Brasil) (`pt-BR`) | 1402/1682 | 83% |
| Português (Portugal) (`pt-PT`) | 1402/1682 | 83% |
| 简体中文 (`zh-CN`) | 1402/1682 | 83% |
| 繁體中文 (`zh-TW`) | 1673/1682 | 99% |
| Türkçe (`tr`) | 1652/1682 | 98% |
| Shqip (`sq`) | 1402/1682 | 83% |
| Tiếng Việt (`vi`) | 1402/1682 | 83% |
| فارسی (`fa`) | 1499/1682 | 89% |

<!-- i18n:end -->

## Star History

<a href="https://www.star-history.com/?repos=sonorahq%2Fmusic&type=date&logscale=&legend=top-left">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=sonorahq/music&type=date&theme=dark&legend=top-left" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=sonorahq/music&type=date&legend=top-left" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=sonorahq/music&type=date&legend=top-left" />
 </picture>
</a>

## Credits

Music is built with the help of some incredible open-source projects, including:

- [Zed](https://github.com/zed-industries/zed) — a wonderful editor (~~ab~~)used by all core team members. Conveniently provides `gpui` — their native Rust rendering stack.
- [yt-dlp](https://github.com/yt-dlp/yt-dlp) — certain YouTube ideas implemented in [ytmusic-rs](https://github.com/sonorahq/ytmusic-rs) :)

## Code signing policy

Free code signing provided by [SignPath.io](https://signpath.io), certificate by
[SignPath Foundation](https://signpath.org).

The Windows executable and installer are built by GitHub Actions from this repository and signed
through SignPath. The macOS app and disk image are built the same way, signed with Music's
Developer ID certificate and notarized by Apple.

- Reviewers: members of sonorahq
- Approvers: [@nolight132](https://github.com/nolight132)

What Music sends over the network, and to whom, is described in the
[privacy policy](docs/PRIVACY.md).

## License

Copyright (C) 2026 Music Contributors.

Music is free software, released under the [GNU General Public License version
3 or later](COPYING).

Music is an unofficial client.

The binary also embeds the [Inter](https://github.com/rsms/inter) typeface (SIL
Open Font License 1.1) and four interchangeable icon sets:
[Lucide](https://lucide.dev) (ISC), [Iconoir](https://iconoir.com) (MIT),
[Remix Icon](https://remixicon.com) 4.8.0 (Apache 2.0) and the
[Solar](https://www.figma.com/community/file/1166831539721848736) Linear set
(CC BY 4.0, by 480 Design). Each pack keeps its licence beside its files in
`assets/icons`. [`docs/THIRD-PARTY.md`](docs/THIRD-PARTY.md) lists every bundled dependency.
