#!/usr/bin/env fish
# Compila MiauYogurt y arma los zip instalables para Blender (Linux y Windows).
# Requisitos (CachyOS):  sudo pacman -S --needed rustup mingw-w64-gcc zip
#                        rustup target add x86_64-pc-windows-gnu
# Uso:  ./build.fish          (los dos)      ./build.fish linux      ./build.fish windows

set -g root (realpath (status dirname))
set -g ver (string match -r -g '^version = "(.*)"' < $root/addon/blender_manifest.toml)[1]
set which $argv[1]
test -z "$which"; and set which todos
mkdir -p $root/dist

function empaquetar -a plataforma binario nombre
    set tmp (mktemp -d)
    cp $root/addon/__init__.py $tmp/
    sed "s/PLATFORM/$plataforma/" $root/addon/blender_manifest.toml > $tmp/blender_manifest.toml
    cp $binario $tmp/$nombre
    set out $root/dist/miauyogurt-$ver-$plataforma.zip
    rm -f $out
    pushd $tmp; zip -q -9 $out *; popd
    rm -rf $tmp
    echo "listo: $out"
end

pushd $root/core
if contains $which todos linux
    cargo build --release --features python; or exit 1
    empaquetar linux-x64 target/release/libmiauyogurt_core.so miauyogurt_core.so
end
if contains $which todos windows
    cargo build --release --features python --target x86_64-pc-windows-gnu; or exit 1
    empaquetar windows-x64 target/x86_64-pc-windows-gnu/release/miauyogurt_core.dll miauyogurt_core.pyd
end
popd
