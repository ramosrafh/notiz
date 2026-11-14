{ pkgs ? import <nixpkgs> {} }:

pkgs.mkShell {
  packages = with pkgs; [
    alsa-lib
    cargo
    clippy
    cmake
    dbus
    perl
    pkg-config
    rust-analyzer
    rustc
    rustfmt
  ];

  LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath (with pkgs; [
    alsa-lib
    libxkbcommon
    vulkan-loader
    wayland
  ]);

  WINIT_UNIX_BACKEND = "wayland";
  WGPU_BACKEND = "vulkan";
}

