# The prebuilt Skia of rust-skia, for the features in Cargo.toml. Building it takes very long.
# The name has the commit of Skia and the features: after changing either, the build script of
# skia-bindings says which file it wants.
{ stdenv, fetchurl }:

let
  version = "0.159.0";
  cpu = stdenv.hostPlatform.parsed.cpu.name;
in
fetchurl {
  url = "https://github.com/rust-skia/skia-binaries/releases/download/${version}/skia-binaries-3efd44b091e3bab76a56-${cpu}-unknown-linux-gnu-egl-ganesh-gl-jpegd-jpege-pdf-svg-textlayout-wayland-x11.tar.gz";
  hash =
    {
      aarch64 = "sha256-gMEto3tzHWZnY1byJbOG8GBxv5ZreZGNNksEs53Ax5E=";
      x86_64 = "sha256-Ez77hk8P8OMMSJxltfZl/y/woz05W6Tuv+rFKDVWfOc=";
    }
    .${cpu};
}
