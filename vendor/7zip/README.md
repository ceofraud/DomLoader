# 7-Zip, embedded

The official 7-Zip console builds (version in `VERSION`) that DomLoader
embeds to unpack downloaded archives: `crates/app/build.rs` picks the one
for the target being built and the app writes it to its cache folder on
first use. Unchanged from the releases at
<https://github.com/ip7z/7zip/releases>; `tools/fetch-7zip.sh` fetches
them again, checks their SHA-256 sums and puts them here.

| Folder        | From                                   |
|---------------|----------------------------------------|
| `macos-arm64` | `7zz` from `7z<ver>-mac.tar.xz`        |
| `macos-x64`   | `7zz` from `7z<ver>-mac-x64.tar.xz`    |
| `linux-arm64` | `7zzs` (static) from `7z<ver>-linux-arm64.tar.xz`, as `7zz` |
| `linux-x64`   | `7zzs` (static) from `7z<ver>-linux-x64.tar.xz`, as `7zz`   |
| `windows-x64` | `7z.exe` and `7z.dll` from `7z<ver>-x64.exe` |
| `7zip-src.tar.xz` | `7z<ver>-src.tar.xz`: the source of the above |

7-Zip is Copyright (C) 1999-2026 Igor Pavlov, under the GNU LGPL with the
unRAR license restriction and parts under the BSD licenses: see
`License.txt`, which ships in every DomLoader package as
`LICENSE-7zip.txt`. The LGPL asks that its source ship with the binaries,
so every package also carries `7zip-src.tar.xz`.
