# buildRustPackage in two steps: the libraries of Cargo.lock are compiled on their
# own, so a change of the program does not compile them again, also not in CI
# (.github/actions/nix). For one package without build.rs; a workspace needs crane. So the
# settings app in ../settings is a package of its own, with its own Cargo.lock.
{
  lib,
  stdenv,
  rustPlatform,
  runCommandLocal,
  # Where the package is in the repository.
  folder ? ".",
}:
package:

let
  manifest = ../${folder}/Cargo.toml;
  inherit ((lib.importTOML manifest).package) name version;
  file' = lib.replaceStrings [ "-" ] [ "_" ] name;
  # Every release changes the version, which the libraries do not need.
  unversioned =
    file:
    builtins.replaceStrings
      [ "name = \"${name}\"\nversion = \"${version}\"" ]
      [ "name = \"${name}\"\nversion = \"0.0.0\"" ]
      (builtins.readFile file);
  lock = unversioned ../${folder}/Cargo.lock;

  # On macOS each build has a folder of its own, and Cargo compiles a library again if its
  # source is somewhere else. So there both steps read the sources from the Nix store.
  sameSources = lib.optionalString stdenv.hostPlatform.isDarwin ''
    sed -i 's|^directory = .*|directory = "${sources}"|' "$NIX_BUILD_TOP/.cargo/config.toml"
    grep -qF '${sources}' "$NIX_BUILD_TOP/.cargo/config.toml"
  '';
  sources = rustPlatform.importCargoLock { lockFileContents = lock; };

  libraries = rustPlatform.buildRustPackage (
    # What only the program needs: a change of it must not change the libraries.
    removeAttrs package [
      "meta"
      "nativeCheckInputs"
      "postInstall"
      "preCheck"
      "preFixup"
    ]
    // {
      pname = "${package.pname}-libraries";
      version = "0";
      sourceRoot = "source/${folder}";
      # An empty program that uses the same ones, in a folder of the same name.
      src =
        runCommandLocal "source"
          {
            manifest = unversioned manifest;
            inherit lock;
            passAsFile = [
              "manifest"
              "lock"
            ];
          }
          ''
            mkdir -p $out/${folder}/src
            cd $out/${folder}
            cp $manifestPath Cargo.toml
            cp $lockPath Cargo.lock
            echo 'fn main() {}' > src/main.rs
          '';
      cargoLock.lockFileContents = lock;
      preBuild = sameSources;
      installPhase = ''
        find target \( -name '${name}*' -o -name '${file'}*' -o -name 'lib${file'}*' \) -prune -exec rm -r {} +
        tar -czf $out target
      '';
      dontFixup = true;
    }
  );
in
rustPlatform.buildRustPackage (
  package
  // {
    sourceRoot = "source/${folder}";
    # Cargo compiles again what is older than its source, which was copied just now.
    preBuild = sameSources + ''
      tar -xzf ${libraries}
      touch unpacked
      find target -exec touch -hr unpacked {} +
      rm unpacked
    '';
    passthru = { inherit libraries; };
  }
)
