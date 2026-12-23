#!/usr/bin/env fish
# Compila MiauYogurt y arma los zip instalables para Blender (Linux y Windows).
# Requisitos (CachyOS):  sudo pacman -S --needed rustup mingw-w64-gcc python
#                        rustup target add x86_64-pc-windows-gnu
# Uso:  ./build.fish                  los dos zip, en dist/
#       ./build.fish linux            solo uno (o: windows)
#       ./build.fish publicar         los dos, y deja release/ listo para subir a GitHub

set -l root (path resolve (status dirname))
set -l que todos
if set -q argv[1]
    set que $argv[1]
end
if not contains -- $que todos linux windows publicar
    echo "Uso: ./build.fish [todos|linux|windows|publicar]" >&2
    exit 1
end

cd $root/core; or exit 1
if contains -- $que todos publicar linux
    cargo build --release --features python; or exit 1
    python3 $root/empaquetar.py linux-x64 target/release/libmiauyogurt_core.so; or exit 1
end
if contains -- $que todos publicar windows
    cargo build --release --features python --target x86_64-pc-windows-gnu; or exit 1
    python3 $root/empaquetar.py windows-x64 target/x86_64-pc-windows-gnu/release/miauyogurt_core.dll; or exit 1
end
if test $que = publicar
    python3 $root/empaquetar.py --publicar; or exit 1
end
