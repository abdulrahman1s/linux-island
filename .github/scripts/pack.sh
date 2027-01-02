#!/usr/bin/env bash
# pack.sh island|settings: build one of the packages for this computer, and put it into out/
# with the licenses of what is in it, and a checksum.
set -euo pipefail
cd "$(dirname "$0")/../.."

case ${1:-} in
  island) program=linux-island source=. licenses=(assets/Skia-LICENSE.txt assets/icons/*-LICENSE.txt) ;;
  settings) program=linux-island-settings source=settings licenses=(assets/map/MAP-LICENSE.txt assets/icons/*-LICENSE.txt) ;;
  *) echo "pack.sh island|settings" >&2; exit 2 ;;
esac
target=$(rustc --print host-tuple)
folder=$program-$target

cargo build --release --locked --manifest-path "$source/Cargo.toml" --target "$target"
built=$(cargo metadata --format-version 1 --no-deps --manifest-path "$source/Cargo.toml" |
  python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
rm -rf "out/$folder"
# The folders of ~/.local and /usr/local. The settings app looks for the sounds beside its own.
share=out/$folder/share
install -D "$built/$target/release/$program" -t "out/$folder/bin"
install -Dm644 assets/sounds/*.{wav,ogg} -t "$share/linux-island/sounds"
install -Dm644 LICENSE assets/sounds/AZAN-LICENSE.txt assets/fonts/Inter-LICENSE.txt "${licenses[@]}" -t "$share/licenses/$program"
if [ "$1" = settings ]; then
  install -D "$built/$target/release/linux-island-editor" -t "out/$folder/bin"
  install -Dm644 settings/data/*.desktop -t "$share/applications"
  install -Dm644 settings/data/*.svg -t "$share/icons/hicolor/scalable/apps"
fi
"out/$folder/bin/$program" --version

cd out
tar -czf "$folder.tar.gz" "$folder"
rm -r "$folder"
sha256sum "$folder.tar.gz" > "$folder.tar.gz.sha256"
