# buildRustPackage in two steps: the libraries of Cargo.lock are compiled on their
# own, so a change of the program does not compile them again.
{
  lib,
  rustPlatform,
  runCommandLocal,
}:
package:

let
  inherit ((lib.importTOML ../Cargo.toml).package) version;
  # Every release changes the version, which the libraries do not need.
  unversioned =
    file:
    builtins.replaceStrings
      [ "name = \"task-window\"\nversion = \"${version}\"" ]
      [ "name = \"task-window\"\nversion = \"0.0.0\"" ]
      (builtins.readFile file);
  lock = unversioned ../Cargo.lock;

  libraries = rustPlatform.buildRustPackage (
    package
    // {
      pname = "${package.pname}-libraries";
      version = "0";
      # An empty program that uses the same ones, in a folder of the same name.
      src =
        runCommandLocal "source"
          {
            manifest = unversioned ../Cargo.toml;
            inherit lock;
            passAsFile = [
              "manifest"
              "lock"
            ];
          }
          ''
            mkdir -p $out/src
            cp $manifestPath $out/Cargo.toml
            cp $lockPath $out/Cargo.lock
            echo 'fn main() {}' > $out/src/main.rs
          '';
      cargoLock.lockFileContents = lock;
      installPhase = ''
        find target -name '*task[-_]window*' -prune -exec rm -r {} +
        tar -czf $out target
      '';
      dontFixup = true;
      doCheck = false;
    }
  );
in
rustPlatform.buildRustPackage (
  package
  // {
    # Cargo compiles again what is older than its source, which was copied just now.
    preBuild = ''
      tar -xzf ${libraries}
      touch unpacked
      find target -exec touch -hr unpacked {} +
      rm unpacked
    '';
    passthru = { inherit libraries; };
  }
)
