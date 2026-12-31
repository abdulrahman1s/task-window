{
  lib,
  rustPlatform,
  noto-fonts,
}:

rustPlatform.buildRustPackage {
  pname = "task-window";
  inherit ((lib.importTOML ../Cargo.toml).package) version;
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../src
    ];
  };
  cargoLock.lockFile = ../Cargo.lock;

  # Built into the program, which must not need the disk.
  env.FONT = "${noto-fonts}/share/fonts/noto/NotoSans.ttf";

  meta = {
    description = "Task manager on Ctrl+Alt+Delete that opens however busy the computer is";
    homepage = "https://github.com/abdulrahman1s/task-window";
    license = [
      lib.licenses.mit
      lib.licenses.ofl # the font
    ];
    mainProgram = "task-window";
    platforms = lib.platforms.linux;
  };
}
